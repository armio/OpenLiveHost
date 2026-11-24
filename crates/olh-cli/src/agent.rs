//! `olh do`, `olh edit` and `olh commands`: the show's commands from the
//! command line, against a running show or a show file; and the host
//! `olh run` serves them with.

use std::io::BufRead;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use olh_audio::midi::{MidiInputs, MidiOutputs};
use olh_audio::{AudioManager, StreamRequest};
use olh_core::control::{self, AudioRequest, BareHost, Host, Ui};
use olh_core::{Engine, PluginDescriptor};
use olh_plugins::HostLoader;
use serde_json::{json, Map, Value};

/// A command from `name key=value …`, or from JSON. Values are read as JSON
/// where they can be (`3`, `true`, `{"type": "midi"}`), as text otherwise;
/// an argument that takes text is always text.
pub fn command_from_args(name: &str, args: &[String]) -> Result<Value> {
    if name.trim_start().starts_with('{') {
        if !args.is_empty() {
            bail!("give either a JSON command or a name with key=value arguments");
        }
        return serde_json::from_str(name).context("the command is not valid JSON");
    }
    let catalogue = control::catalogue();
    let info = catalogue.iter().find(|c| c.name == name);
    let mut object = Map::new();
    object.insert("command".into(), json!(name));
    for arg in args {
        let (key, raw) = arg
            .split_once('=')
            .ok_or_else(|| anyhow!("“{arg}” is not key=value"))?;
        let schema = info
            .and_then(|i| i.args.iter().find(|a| a.name == key))
            .map(|a| a.schema.clone());
        object.insert(key.to_string(), value_for(raw, schema.as_ref()));
    }
    Ok(Value::Object(object))
}

fn value_for(raw: &str, schema: Option<&Value>) -> Value {
    let kind = schema.and_then(|s| s.get("type"));
    if kind == Some(&json!("string")) {
        return json!(raw);
    }
    // A name or an id: a number is an id.
    if kind == Some(&json!(["integer", "string"])) {
        return raw
            .parse::<u64>()
            .map_or_else(|_| json!(raw), |id| json!(id));
    }
    serde_json::from_str(raw).unwrap_or_else(|_| json!(raw))
}

/// Commands from a file: one JSON command per line, or a JSON list.
pub fn script(path: &Path) -> Result<Vec<Value>> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("could not read {}", path.display()))?;
    if text.trim_start().starts_with('[') {
        return serde_json::from_str(&text).context("the script is not a JSON list of commands");
    }
    text.lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .map(|(n, l)| {
            serde_json::from_str(l).with_context(|| format!("line {} is not JSON", n + 1))
        })
        .collect()
}

fn print(value: &Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
    );
}

/// Run commands one after another, printing each answer; stop at the
/// first failure unless told to go on.
fn run_all(
    commands: Vec<Value>,
    keep_going: bool,
    mut call: impl FnMut(Value) -> Result<Value, String>,
) -> Result<()> {
    let mut failed = 0;
    for command in commands {
        match call(command) {
            Ok(reply) => print(&reply),
            Err(err) => {
                eprintln!("error: {err}");
                failed += 1;
                if !keep_going {
                    break;
                }
            }
        }
    }
    if failed > 0 {
        bail!("{failed} command(s) failed");
    }
    Ok(())
}

/// `olh do`: commands to the running app or `olh run`.
#[cfg(unix)]
pub fn send(commands: Vec<Value>, socket: Option<PathBuf>, keep_going: bool) -> Result<()> {
    let path = socket.unwrap_or_else(control::server::default_socket_path);
    let mut client = control::server::Client::connect(&path).map_err(|e| anyhow!(e))?;
    run_all(commands, keep_going, |command| client.call(&command))
}

#[cfg(not(unix))]
pub fn send(_commands: Vec<Value>, _socket: Option<PathBuf>, _keep_going: bool) -> Result<()> {
    bail!("sending commands to a running show needs macOS or Linux for now")
}

/// A show file opened for editing without audio, as `olh edit` and
/// `olh mcp --session` use it.
pub struct OfflineShow {
    pub engine: Engine,
    pub host: BareHost,
}

impl OfflineShow {
    /// Open `path`, or start a new show that will be saved there.
    pub fn open(path: &Path) -> Result<(OfflineShow, Vec<String>)> {
        let mut show = OfflineShow {
            engine: Engine::new(Box::new(HostLoader::new())),
            host: BareHost {
                path: Some(path.to_path_buf()),
                plugins: olh_plugins::scan(),
            },
        };
        let warnings = if path.exists() {
            show.host
                .open_session(&mut show.engine, path)
                .map_err(|e| anyhow!(e))?
        } else {
            Vec::new()
        };
        Ok((show, warnings))
    }

    pub fn run(&mut self, command: Value) -> Result<Value, String> {
        control::run_json(&mut self.engine, &mut self.host, command)
    }
}

/// `olh edit`: commands to a show file, saved after them when they changed
/// it.
pub fn edit(path: &Path, commands: Vec<Value>, keep_going: bool) -> Result<()> {
    let (mut show, warnings) = OfflineShow::open(path)?;
    for warning in warnings {
        eprintln!("warning: {warning}");
    }
    let result = run_all(commands, keep_going, |command| show.run(command));
    if show.engine.is_modified() {
        let saved = show
            .host
            .save_session(&mut show.engine, None)
            .map_err(|e| anyhow!(e))?;
        eprintln!("saved {}", saved.display());
    }
    result
}

/// `olh commands`: what there is to send.
pub fn list(name: Option<&str>) -> Result<()> {
    let catalogue = control::catalogue();
    if let Some(name) = name {
        let info = catalogue
            .iter()
            .find(|c| c.name == name)
            .ok_or_else(|| anyhow!("there is no command “{name}”"))?;
        println!("{} — {}\n", info.name, info.doc);
        if info.args.is_empty() {
            println!("It takes no arguments.");
        }
        for arg in &info.args {
            println!(
                "  {}{}: {}\n      {}",
                arg.name,
                if arg.required { "" } else { " (optional)" },
                arg.doc,
                arg.schema
            );
        }
        return Ok(());
    }
    let mut group = "";
    for info in &catalogue {
        if info.group != group {
            group = info.group;
            println!("\n{}", group.replace('_', " ").to_uppercase());
        }
        let args: Vec<String> = info
            .args
            .iter()
            .map(|a| {
                if a.required {
                    format!("{}=…", a.name)
                } else {
                    format!("[{}=…]", a.name)
                }
            })
            .collect();
        println!("  {} {}", info.name, args.join(" "));
    }
    println!(
        "\n`olh commands <name>` says what one does. Send one with \
         `olh do <name> key=value …` to the running show, or `olh edit <file> <name> …`."
    );
    Ok(())
}

/// Read commands from standard input, one JSON command per line.
pub fn stdin_commands() -> Result<Vec<Value>> {
    let mut commands = Vec::new();
    for (n, line) in std::io::stdin().lock().lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        commands.push(
            serde_json::from_str(&line).with_context(|| format!("line {} is not JSON", n + 1))?,
        );
    }
    Ok(commands)
}

/// What `olh run` does for commands outside the engine.
pub struct RunHost<'a> {
    pub audio: &'a mut AudioManager,
    pub plugins: &'a [PluginDescriptor],
    pub session_path: &'a mut Option<PathBuf>,
    pub midi: &'a MidiInputs,
    pub midi_out: &'a MidiOutputs,
    pub quit: &'a mut bool,
    /// The device's dropout count when the count was last reset.
    pub dropouts_from: &'a mut u64,
}

impl RunHost<'_> {
    fn audio_status(&self) -> Value {
        match self.audio.info() {
            Some(info) => json!({
                "device": info.device_name,
                "device_id": info.device_id,
                "sample_rate": info.sample_rate,
                "buffer_size": info.buffer_size,
                "inputs": info.inputs,
                "outputs": info.outputs,
                "round_trip_ms": info.round_trip_ms(),
                "threads": info.threads,
            }),
            None => Value::Null,
        }
    }
}

impl Host for RunHost<'_> {
    fn name(&self) -> &str {
        "olh run"
    }

    fn plugins(&mut self) -> Vec<PluginDescriptor> {
        self.plugins.to_vec()
    }

    fn session_path(&self) -> Option<PathBuf> {
        self.session_path.clone()
    }

    fn new_session(&mut self, engine: &mut Engine) {
        engine.new_session();
        *self.session_path = None;
    }

    fn open_session(&mut self, engine: &mut Engine, path: &Path) -> Result<Vec<String>, String> {
        let session = olh_core::Session::load(path)
            .map_err(|e| format!("Could not open {}: {e}", path.display()))?;
        *self.session_path = Some(path.to_path_buf());
        Ok(engine.load_session(session))
    }

    fn save_session(
        &mut self,
        engine: &mut Engine,
        path: Option<&Path>,
    ) -> Result<PathBuf, String> {
        let path = path
            .map(Path::to_path_buf)
            .or_else(|| self.session_path.clone())
            .ok_or("The show has no file yet: give save_session a path")?;
        engine
            .to_session()
            .save(&path)
            .map_err(|e| format!("Could not save {}: {e}", path.display()))?;
        engine.clear_modified();
        *self.session_path = Some(path.clone());
        Ok(path)
    }

    fn preset_files(&mut self, plugin: &PluginDescriptor) -> Vec<PathBuf> {
        olh_plugins::presets::find(plugin)
            .into_iter()
            .map(|p| p.path)
            .collect()
    }

    fn preset_path(&mut self, plugin: &PluginDescriptor, name: &str) -> Result<PathBuf, String> {
        olh_plugins::presets::path_for(plugin, name)
            .map_err(|e| format!("Could not save the preset: {e}"))
    }

    fn status(&mut self, _engine: &mut Engine) -> Value {
        json!({
            "audio_device": self.audio_status(),
            "dropouts": self.audio.xruns().saturating_sub(*self.dropouts_from),
            "audio_failure": self.audio.failure(),
        })
    }

    fn audio_devices(&mut self) -> Result<Value, String> {
        self.audio.refresh_devices();
        Ok(json!({
            "devices": self.audio.devices().iter().map(|d| json!({
                "id": d.id,
                "name": d.name,
                "inputs": d.inputs,
                "outputs": d.outputs,
                "sample_rates": d.sample_rates,
                "buffer_sizes": [d.buffer_size_range.0, d.buffer_size_range.1],
                "sample_rate": d.sample_rate,
                "buffer_size": d.buffer_size,
                "default_input": d.is_default_input,
                "default_output": d.is_default_output,
            })).collect::<Vec<_>>(),
            "running": self.audio_status(),
        }))
    }

    fn set_audio(&mut self, engine: &mut Engine, asked: AudioRequest) -> Result<Value, String> {
        let current = self.audio.request().clone();
        let request = StreamRequest {
            input: asked.input.or(current.input),
            output: asked.output.or(current.output),
            sample_rate: asked.sample_rate.or(current.sample_rate),
            buffer_size: asked.buffer_size.or(current.buffer_size),
            threads: asked.threads.or(current.threads),
        };
        self.audio
            .start(engine, request)
            .map_err(|e| format!("Audio device: {e} — running without a device"))?;
        *self.dropouts_from = 0;
        Ok(json!({ "running": self.audio_status() }))
    }

    fn midi_ports(&mut self) -> Result<Value, String> {
        Ok(json!({
            "inputs": self.midi.port_names(),
            "outputs": self.midi_out.port_names(),
        }))
    }

    fn rescan_plugins(&mut self) -> Result<String, String> {
        Err(
            "olh run does not rescan while a show runs: run `olh plugins --rescan` \
             beside it; plugins found then can be added after olh run is started again"
                .into(),
        )
    }

    fn reset_dropouts(&mut self) -> Result<(), String> {
        *self.dropouts_from = self.audio.xruns();
        Ok(())
    }

    fn ui(&mut self, _engine: &mut Engine, request: Ui) -> Result<Value, String> {
        match request {
            Ui::Quit => {
                *self.quit = true;
                Ok(json!({ "message": "Stopping" }))
            }
            Ui::Screenshot(_) => {
                Err("olh run has no window to take a picture of: get_show reads the show".into())
            }
            _ => Err("olh run has no windows: that needs the app".into()),
        }
    }
}
