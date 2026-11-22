//! `olh` — OpenLiveHost from the command line.
//!
//! Useful for checking what a machine has installed before a show, for
//! running a session on a headless rack computer, and for scripting: every
//! command a person can give the app, `olh do` gives the running show, `olh
//! edit` a show file, and `olh mcp` an AI agent.

mod agent;
mod mcp;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use clap::{Parser, Subcommand};
use olh_audio::midi::{MidiInputs, MidiOutputs};
use olh_audio::osc_control::OscEvent;
use olh_audio::{AudioManager, StreamRequest, NULL_DEVICE_ID};
use olh_core::session::Session;
use olh_core::{Engine, PluginDescriptor, PluginFormat, PluginLoader};
use olh_plugins::scanner::{Rescan, RescanOptions, Worker};
use olh_plugins::HostLoader;

#[derive(Parser)]
#[command(name = "olh", version, about = "OpenLiveHost command line")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List the plugins installed on this machine
    Plugins {
        /// Only show plugins whose name or vendor contains this text
        filter: Option<String>,
        /// Look for new plugins (each new one is loaded once, in a separate
        /// process)
        #[arg(long)]
        rescan: bool,
    },
    /// List audio devices
    Devices,
    /// Show a plugin's parameters, e.g. `olh describe au aufx:dely:appl`
    Describe {
        /// Plugin format: au, vst3 or builtin
        format: String,
        /// Plugin id as shown by `olh plugins`
        id: String,
    },
    /// Check that a session file loads on this machine
    Check { session: PathBuf },
    /// Run a session without the graphical interface
    Run {
        session: PathBuf,
        /// Audio device id from `olh devices`, for both inputs and outputs
        #[arg(long, conflicts_with_all = ["input", "output"])]
        device: Option<String>,
        /// Device for the inputs (default: the system's input; `null` for none)
        #[arg(long)]
        input: Option<String>,
        /// Device for the outputs (default: the system's output; `null` for none)
        #[arg(long)]
        output: Option<String>,
        /// Run on the clock without an audio device
        #[arg(long, conflicts_with_all = ["device", "input", "output"])]
        null_audio: bool,
        /// Sample rate in Hz (default: the device's current rate)
        #[arg(long)]
        rate: Option<f64>,
        /// Buffer size in frames (default: the device's current size)
        #[arg(long)]
        buffer: Option<u32>,
        /// Cores to process audio on: chains that do not feed each other run
        /// at the same time (default: one per performance core)
        #[arg(long)]
        cores: Option<usize>,
        /// Stop after this many seconds (default: run until interrupted)
        #[arg(long)]
        seconds: Option<f64>,
        /// Take no commands from agents and scripts (`olh do`, `olh mcp`)
        #[arg(long)]
        no_agents: bool,
    },
    /// Send commands to the running app or `olh run`, e.g.
    /// `olh do set_chain chain=Vox mute=true` (see `olh commands`)
    Do {
        /// The command's name, or a whole command as JSON
        command: Option<String>,
        /// Its arguments, as key=value
        args: Vec<String>,
        /// Run the commands in this file instead: one JSON command per line,
        /// or a JSON list (`-` reads them from standard input)
        #[arg(long)]
        script: Option<PathBuf>,
        /// Carry on past commands that fail
        #[arg(long)]
        keep_going: bool,
        /// The running show's socket (default: where the app listens)
        #[arg(long)]
        socket: Option<PathBuf>,
    },
    /// Change a show file without audio, e.g.
    /// `olh edit show.olh add_chain name=Vox`; saved afterwards if changed. A
    /// file that does not exist yet is a new show.
    Edit {
        session: PathBuf,
        /// The command's name, or a whole command as JSON
        command: Option<String>,
        /// Its arguments, as key=value
        args: Vec<String>,
        /// Run the commands in this file instead (`-` for standard input)
        #[arg(long)]
        script: Option<PathBuf>,
        /// Carry on past commands that fail
        #[arg(long)]
        keep_going: bool,
    },
    /// List the commands `olh do`, `olh edit` and `olh mcp` take, or say what
    /// one does
    Commands {
        /// One command to describe in full
        name: Option<String>,
    },
    /// Serve the commands to an AI agent as the tools of an MCP server, over
    /// standard input and output: `claude mcp add openlivehost -- olh mcp`
    Mcp {
        /// Edit this show file without audio, instead of controlling the
        /// running app or `olh run`
        #[arg(long)]
        session: Option<PathBuf>,
        /// The running show's socket (default: where the app listens)
        #[arg(long)]
        socket: Option<PathBuf>,
    },
}

/// Commands from the command line, a file, or standard input.
fn commands(
    command: Option<String>,
    args: &[String],
    script: Option<&Path>,
) -> Result<Vec<serde_json::Value>> {
    match (command, script) {
        (Some(command), None) => Ok(vec![agent::command_from_args(&command, args)?]),
        (None, Some(path)) if path == Path::new("-") => agent::stdin_commands(),
        (None, Some(path)) => agent::script(path),
        (None, None) => bail!("give a command, or --script with a file of them"),
        (Some(_), Some(_)) => bail!("give a command or --script, not both"),
    }
}

fn main() {
    // A rescan starts this program again to look at plugins out of harm's way.
    olh_plugins::scanner::serve_if_worker();
    olh_plugins::raise_open_file_limit();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    if let Err(err) = dispatch(Cli::parse().command) {
        // `{:#}` prints the whole cause chain on one line, without a
        // backtrace: this is a message for an operator, not a crash report.
        eprintln!("error: {err:#}");
        std::process::exit(1);
    }
}

fn dispatch(command: Command) -> Result<()> {
    match command {
        Command::Plugins { filter, rescan } => plugins(filter.as_deref(), rescan),
        Command::Devices => devices(),
        Command::Describe { format, id } => describe(&format, &id),
        Command::Check { session } => check(&session),
        Command::Run {
            session,
            device,
            input,
            output,
            null_audio,
            rate,
            buffer,
            cores,
            seconds,
            no_agents,
        } => {
            let (input, output) = match (null_audio, device) {
                (true, _) => (
                    Some(NULL_DEVICE_ID.to_string()),
                    Some(NULL_DEVICE_ID.to_string()),
                ),
                (false, Some(device)) => (Some(device.clone()), Some(device)),
                (false, None) => (input, output),
            };
            run(
                &session,
                StreamRequest {
                    input,
                    output,
                    sample_rate: rate,
                    buffer_size: buffer,
                    threads: cores,
                },
                seconds,
                !no_agents,
            )
        }
        Command::Do {
            command,
            args,
            script,
            keep_going,
            socket,
        } => agent::send(
            commands(command, &args, script.as_deref())?,
            socket,
            keep_going,
        ),
        Command::Edit {
            session,
            command,
            args,
            script,
            keep_going,
        } => agent::edit(
            &session,
            commands(command, &args, script.as_deref())?,
            keep_going,
        ),
        Command::Commands { name } => agent::list(name.as_deref()),
        Command::Mcp { session, socket } => {
            let target = match session {
                Some(file) => {
                    let (show, warnings) = agent::OfflineShow::open(&file)?;
                    for warning in warnings {
                        eprintln!("warning: {warning}");
                    }
                    mcp::Target::Offline {
                        show: Box::new(show),
                        file,
                    }
                }
                None => mcp::Target::live(socket.unwrap_or_else(olh_core_socket_path)),
            };
            mcp::serve(target)
        }
    }
}

/// Where the running show takes commands.
fn olh_core_socket_path() -> PathBuf {
    #[cfg(unix)]
    {
        olh_core::control::server::default_socket_path()
    }
    #[cfg(not(unix))]
    {
        PathBuf::new()
    }
}

fn format_code(format: PluginFormat) -> &'static str {
    match format {
        PluginFormat::Builtin => "builtin",
        PluginFormat::AudioUnit => "au",
        PluginFormat::Vst3 => "vst3",
        PluginFormat::Clap => "clap",
    }
}

fn plugins(filter: Option<&str>, rescan: bool) -> Result<()> {
    let needle = filter.map(str::to_lowercase);
    let all = if rescan {
        let worker = Worker::this_program().context("finding this program to scan with")?;
        let mut shown = None;
        let report = Rescan::start(RescanOptions::new(worker)).wait_with(|progress| {
            if progress.current.is_some() && progress.current != shown {
                shown.clone_from(&progress.current);
                eprintln!(
                    "[{}/{}] {}",
                    progress.done + 1,
                    progress.total.max(progress.done + 1),
                    progress.current.as_deref().unwrap_or_default()
                );
            }
        });
        for (name, reason) in &report.failed {
            eprintln!("warning: {name}: {reason}");
        }
        report.plugins
    } else {
        olh_plugins::scan()
    };
    let list: Vec<PluginDescriptor> = all
        .into_iter()
        .filter(|p| {
            needle.as_ref().is_none_or(|n| {
                p.name.to_lowercase().contains(n) || p.vendor.to_lowercase().contains(n)
            })
        })
        .collect();
    println!(
        "{:<8} {:<34} {:<20} {:<14} {:<16} NAME",
        "FORMAT", "ID", "VENDOR", "CATEGORY", "WIDTHS"
    );
    for p in &list {
        // Not known until a rescan, or until the plugin has been loaded.
        let widths = p
            .widths
            .map_or_else(|| "not checked".to_string(), |w| w.describe());
        println!(
            "{:<8} {:<34} {:<20} {:<14} {:<16} {}",
            format_code(p.format),
            p.id,
            p.vendor,
            p.category,
            widths,
            p.name
        );
    }
    println!("\n{} plugins", list.len());
    Ok(())
}

fn devices() -> Result<()> {
    for d in olh_audio::devices() {
        let mut flags = Vec::new();
        if d.is_default_input {
            flags.push("default input");
        }
        if d.is_default_output {
            flags.push("default output");
        }
        println!("{}", d.name);
        println!("    id:           {}", d.id);
        println!("    channels:     {} in / {} out", d.inputs, d.outputs);
        println!(
            "    now:          {:.0} Hz, {} frames",
            d.sample_rate, d.buffer_size
        );
        println!(
            "    sample rates: {}",
            d.sample_rates
                .iter()
                .map(|r| format!("{r:.0}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        println!(
            "    buffer sizes: {}..{} frames",
            d.buffer_size_range.0, d.buffer_size_range.1
        );
        for (direction, latency, channels) in [
            ("in ", d.input_latency, d.inputs),
            ("out", d.output_latency, d.outputs),
        ] {
            if channels > 0 {
                println!(
                    "    latency {direction}:  {:.2} ms = {} frames (converters {}, device {}, \
                     safety offset {}, buffer {})",
                    latency.ms(d.sample_rate),
                    latency.total(),
                    latency.converter,
                    latency.device,
                    latency.safety_offset,
                    latency.buffer
                );
            }
        }
        if !flags.is_empty() {
            println!("    {}", flags.join(", "));
        }
    }
    Ok(())
}

fn describe(format: &str, id: &str) -> Result<()> {
    let format = match format.to_lowercase().as_str() {
        "au" | "audiounit" => PluginFormat::AudioUnit,
        "vst3" => PluginFormat::Vst3,
        "builtin" | "built-in" => PluginFormat::Builtin,
        other => bail!("unknown plugin format {other:?} (expected au, vst3 or builtin)"),
    };
    let descriptor = olh_plugins::scan()
        .into_iter()
        .find(|p| p.format == format && p.id == id)
        .ok_or_else(|| {
            anyhow!(
                "no {} plugin with id {id:?}; see `olh plugins`",
                format.label()
            )
        })?;
    let mut instance = HostLoader::new().instantiate(&descriptor)?;

    println!("{} — {}", descriptor.name, descriptor.vendor);
    println!(
        "{} {} · version {} · {}",
        format.label(),
        descriptor.id,
        descriptor.version,
        descriptor.category
    );
    let params = instance.params();
    println!("\n{} parameters:", params.len());
    println!("{:>6}  {:<32} {:>14}  NOTES", "ID", "NAME", "VALUE");
    for p in &params {
        let value = instance.param_value(p.id).unwrap_or(0.0);
        let text = instance.param_text(p.id, value);
        let mut notes = Vec::new();
        if p.read_only {
            notes.push("read-only".to_string());
        }
        if p.steps > 0 {
            notes.push(format!("{} steps", p.steps + 1));
        }
        if p.hidden {
            notes.push("expert".to_string());
        }
        println!(
            "{:>6}  {:<32} {:>14}  {}",
            p.id,
            p.name,
            format!("{text} {}", p.unit).trim(),
            notes.join(", ")
        );
    }
    Ok(())
}

fn load(path: &Path, engine: &mut Engine) -> Result<Vec<String>> {
    let session =
        Session::load(path).with_context(|| format!("could not open {}", path.display()))?;
    Ok(engine.load_session(session))
}

fn print_session(engine: &Engine) {
    for chain in engine.chains() {
        println!(
            "{} ({} ch, in {:+.1} dB, out {:+.1} dB{}{})",
            chain.name(),
            chain.channels(),
            chain.input_gain_db(),
            chain.output_gain_db(),
            if chain.bypass() { ", bypassed" } else { "" },
            if chain.mute() { ", muted" } else { "" }
        );
        for slot in chain.slots() {
            let d = slot.descriptor();
            let state = match (slot.is_loaded(), slot.error()) {
                (false, Some(error)) => format!("MISSING — {error}"),
                (true, Some(error)) => format!("ERROR — {error}"),
                _ if slot.bypass() => "bypassed".to_string(),
                _ => "ok".to_string(),
            };
            println!("    {:<28} {:<8} {}", d.name, d.format.label(), state);
        }
    }
    for route in engine.midi_routes() {
        let to = match &route.to {
            olh_core::MidiDest::Plugin { slot } => engine
                .slot(*slot)
                .map_or("?", |slot| slot.descriptor().name.as_str()),
            olh_core::MidiDest::Port { name } => name.as_str(),
        };
        let mut words = route.filter.describe();
        words.extend(route.transform.describe());
        if !route.enabled {
            words.insert(0, "off".to_string());
        }
        let words = if words.is_empty() {
            String::new()
        } else {
            format!(" ({})", words.join(", "))
        };
        let from = match &route.from {
            olh_core::MidiSource::Plugin { slot } => engine
                .slot(*slot)
                .map_or("?", |slot| slot.descriptor().name.as_str()),
            other => other.label(),
        };
        println!("MIDI {from} → {to}{words}");
    }
    println!(
        "{} snapshots, {} cues, {} MIDI controls, {} MIDI routes",
        engine.snapshots().len(),
        engine
            .cue_lists()
            .iter()
            .map(|l| l.cues.len())
            .sum::<usize>(),
        engine.mappings().len(),
        engine.midi_routes().len()
    );
}

fn check(path: &Path) -> Result<()> {
    let mut engine = Engine::new(Box::new(HostLoader::new()));
    let warnings = load(path, &mut engine)?;
    print_session(&engine);
    if warnings.is_empty() {
        println!("\nThe session loads cleanly on this machine.");
        Ok(())
    } else {
        println!();
        for warning in &warnings {
            println!("warning: {warning}");
        }
        bail!("{} problem(s) found", warnings.len())
    }
}

fn run(path: &Path, request: StreamRequest, seconds: Option<f64>, agents: bool) -> Result<()> {
    // No napping and no idle sleep while the show runs.
    let _show = olh_audio::cores::ShowActivity::begin();
    let mut engine = Engine::new(Box::new(HostLoader::new()));

    let mut audio = AudioManager::new(request.clone());
    audio
        .start(&mut engine, request)
        .map_err(|e| anyhow!("audio device: {e}"))?;
    if let Some(info) = audio.info() {
        println!(
            "Audio: {} · {:.0} Hz · {} frames · {} in / {} out · round trip {:.2} ms \
             (in {:.2}, out {:.2}) · {} {}",
            info.device_name,
            info.sample_rate,
            info.buffer_size,
            info.inputs,
            info.outputs,
            info.round_trip_ms(),
            info.input_latency.ms(info.sample_rate),
            info.output_latency.ms(info.sample_rate),
            info.threads,
            if info.threads == 1 { "core" } else { "cores" }
        );
    }

    for warning in load(path, &mut engine)? {
        eprintln!("warning: {warning}");
    }
    print_session(&engine);

    // MIDI plays the plugins the routes lead to, and drives the controls
    // assigned with MIDI learn.
    let mut midi = MidiInputs::open(None, Some(engine.midi_input()));
    let mut midi_out = MidiOutputs::open(engine.midi_output());
    let list = |ports: Vec<String>| match ports.is_empty() {
        true => "none".to_string(),
        false => ports.join(", "),
    };
    println!("MIDI in: {}", list(midi.port_names()));
    println!("MIDI out: {}", list(midi_out.port_names()));
    // OSC control, when the session has it on.
    let mut osc = olh_audio::osc_control::OscControl::default();
    osc.sync(&engine, None);
    match osc.status() {
        Ok(Some(port)) => println!("OSC: listening on UDP port {port}"),
        Ok(None) => println!("OSC: off"),
        Err(problem) => eprintln!("warning: OSC {problem}"),
    }
    // Agents and scripts on this computer.
    #[cfg(unix)]
    let server = if agents {
        let socket = olh_core::control::server::default_socket_path();
        match olh_core::control::server::Server::start(&socket, None) {
            Ok(server) => {
                println!("Agents: taking commands at {}", socket.display());
                Some(server)
            }
            Err(problem) => {
                eprintln!("warning: agent control: {problem}");
                None
            }
        }
    } else {
        println!("Agents: off");
        None
    };
    #[cfg(not(unix))]
    let _ = agents;
    let plugins = if agents {
        olh_plugins::scan()
    } else {
        Vec::new()
    };
    let mut session_path = Some(path.to_path_buf());
    let mut quit = false;
    let mut dropouts_from = 0;
    println!("\nRunning. Press Ctrl-C to stop.");

    let started = Instant::now();
    let mut last_report = Instant::now();
    let mut last_midi_check = Instant::now();
    loop {
        // Plugin housekeeping and, on macOS, the main run loop that Audio
        // Units rely on.
        olh_plugins::run_main_loop(0.02);
        while let Some(message) = midi.try_recv() {
            if olh_core::midi::is_transport_message(&message.data) {
                engine.handle_midi_realtime(&message.port, &message.data, message.stamp);
                continue;
            }
            engine.handle_midi_from(&message.port, &message.data);
        }
        for event in osc.poll(&mut engine) {
            match event {
                OscEvent::Status(text) => println!("{text}"),
                OscEvent::Error(text) => eprintln!("error: {text}"),
                // The interface's commands have no interface here.
                OscEvent::App(command) => eprintln!("OSC: /Command/{command} needs the app"),
            }
        }
        for failure in osc.send(&mut engine) {
            eprintln!("error: {failure}");
        }
        #[cfg(unix)]
        if let Some(server) = &server {
            server.serve(|value| {
                let mut host = agent::RunHost {
                    audio: &mut audio,
                    plugins: &plugins,
                    session_path: &mut session_path,
                    midi: &midi,
                    midi_out: &midi_out,
                    quit: &mut quit,
                    dropouts_from: &mut dropouts_from,
                };
                let command = olh_core::control::parse(value)?;
                let (name, reads) = (command.name(), command.reads());
                let result = olh_core::control::execute(&mut engine, &mut host, command);
                match &result {
                    Ok(_) if !reads => println!("agent: {name}"),
                    Err(err) if !reads => eprintln!("agent: {name}: {err}"),
                    _ => {}
                }
                result
            });
        }
        if quit {
            break;
        }
        if last_midi_check.elapsed() >= Duration::from_secs(2) {
            last_midi_check = Instant::now();
            midi.refresh();
            midi_out.refresh();
        }
        for event in engine.idle() {
            if let olh_core::EngineEvent::Error(message) = event {
                eprintln!("error: {message}");
            }
        }
        if let Some(reason) = audio.failure() {
            bail!("audio stopped: {reason}");
        }
        if last_report.elapsed() >= Duration::from_secs(5) {
            last_report = Instant::now();
            let stats = engine.stats();
            println!(
                "load {:>3.0} %  peak {:>3.0} %  processing {:.2} ms  slowest {:.2} ms  of {:.2} ms  dropouts {}",
                stats.load * 100.0,
                stats.load_peak * 100.0,
                stats.processing_time * 1000.0,
                stats.processing_peak * 1000.0,
                stats.buffer_time * 1000.0,
                audio.xruns().saturating_sub(dropouts_from)
            );
        }
        if seconds.is_some_and(|s| started.elapsed().as_secs_f64() >= s) {
            break;
        }
    }

    audio.stop(&mut engine);
    println!("Stopped.");
    Ok(())
}
