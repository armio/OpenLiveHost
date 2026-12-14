//! Control of the whole show by an agent or a script: everything a person
//! does in the app, as [`Command`]s written in JSON, each answered with
//! JSON.
//!
//! The same commands run three ways: against a show file with no audio
//! (`olh edit`), against the running app or `olh run` over a local socket
//! ([`server`]), and as the tools of an MCP server (`olh mcp`). What lies
//! outside the engine (files, audio devices, the installed plugins, the
//! app's windows) is asked of a [`Host`]; each program does what it can and
//! says plainly what it cannot.
//!
//! Chains, plugins, snapshots and the rest are named by their id or by
//! their name ([`Ref`]), so an agent can write `{"command": "set_chain",
//! "chain": "Vox", "mute": true}`.

mod commands;
mod resolve;
pub mod schema;
#[cfg(unix)]
pub mod server;
mod view;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub use commands::{catalogue, ArgInfo, Command, CommandInfo};

use crate::controllers::{Assignment, Controller};
use crate::cues::{Cue, CueAction, GroupMode};
use crate::engine::{ChainMeters, Engine, EngineError, SidechainSource};
use crate::layout::Shape;
use crate::midi_route::{MidiDest, MidiRoute, MidiSource};
use crate::plugin::{PluginDescriptor, PluginFormat};
use crate::remote::OscDestination;
use crate::session::{
    ChainId, CueId, CueListId, MidiRouteId, PluginSettings, Route, Session, SlotId,
};

/// Something named by its id or by its name: `3` or `"Vox"`. A plugin can
/// also be named `"Chain/Plugin"`, a control `"Controller/Control"`, a cue
/// by its number.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Ref {
    Id(u64),
    Name(String),
}

impl std::fmt::Display for Ref {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Ref::Id(id) => write!(f, "{id}"),
            Ref::Name(name) => write!(f, "“{name}”"),
        }
    }
}

/// What feeds a plugin's sidechain.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SidechainFrom {
    /// Hardware inputs from this one on (0-based).
    Hardware { channel: u32 },
    /// Another chain's output.
    Chain { chain: Ref },
}

/// An end of a MIDI route's key zone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyEnd {
    Lowest,
    Highest,
}

/// A window or panel of the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Window {
    AudioSettings,
    Routing,
    Mappings,
    MidiRouting,
    CueLists,
    Osc,
    Controllers,
    Transport,
    Timeline,
    PluginList,
    PluginSnapshots,
    /// The pictures of plugin editors in the chains.
    Thumbnails,
    /// What is wrong now: plugins missing or not running, and the rest.
    Issues,
}

impl Window {
    pub const ALL: [Window; 13] = [
        Window::AudioSettings,
        Window::Routing,
        Window::Mappings,
        Window::MidiRouting,
        Window::CueLists,
        Window::Osc,
        Window::Controllers,
        Window::Transport,
        Window::Timeline,
        Window::PluginList,
        Window::PluginSnapshots,
        Window::Thumbnails,
        Window::Issues,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Window::AudioSettings => "audio_settings",
            Window::Routing => "routing",
            Window::Mappings => "mappings",
            Window::MidiRouting => "midi_routing",
            Window::CueLists => "cue_lists",
            Window::Osc => "osc",
            Window::Controllers => "controllers",
            Window::Transport => "transport",
            Window::Timeline => "timeline",
            Window::PluginList => "plugin_list",
            Window::PluginSnapshots => "plugin_snapshots",
            Window::Thumbnails => "thumbnails",
            Window::Issues => "issues",
        }
    }
}

/// Audio settings asked for; what is left out stays as it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioRequest {
    pub input: Option<String>,
    pub output: Option<String>,
    pub sample_rate: Option<f64>,
    pub buffer_size: Option<u32>,
    pub threads: Option<usize>,
}

/// Something only an interface does.
#[derive(Clone, Debug, PartialEq)]
pub enum Ui {
    OpenEditor(SlotId),
    CloseEditor(SlotId),
    OpenParams(SlotId),
    TakeThumbnail(SlotId),
    RemoveThumbnail(SlotId),
    ShowWindow {
        window: Window,
        show: bool,
        slot: Option<SlotId>,
        cue: Option<CueId>,
    },
    Select {
        chain: Option<ChainId>,
        slot: Option<SlotId>,
    },
    LearnKey {
        route: MidiRouteId,
        end: Option<KeyEnd>,
    },
    Screenshot(Option<PathBuf>),
    RevealLog,
    Quit,
}

/// The program the engine runs in: what lies outside the engine. Each
/// method does by default what can be done without one (or says it cannot);
/// the app and `olh run` do more.
pub trait Host {
    /// What it is called in a message: "the app", "olh run".
    fn name(&self) -> &str {
        "this program"
    }

    /// The plugins installed on this computer.
    fn plugins(&mut self) -> Vec<PluginDescriptor> {
        crate::builtin::descriptors()
    }

    /// The file the show was opened from or saved to.
    fn session_path(&self) -> Option<PathBuf> {
        None
    }

    /// Start a new, empty show.
    fn new_session(&mut self, engine: &mut Engine) {
        engine.new_session();
    }

    /// Open a show file; the warnings it opened with.
    fn open_session(&mut self, engine: &mut Engine, path: &Path) -> Result<Vec<String>, String> {
        let session =
            Session::load(path).map_err(|e| format!("Could not open {}: {e}", path.display()))?;
        Ok(engine.load_session(session))
    }

    /// Save the show to `path`, or to its own file.
    fn save_session(
        &mut self,
        engine: &mut Engine,
        path: Option<&Path>,
    ) -> Result<PathBuf, String> {
        let path = path
            .map(Path::to_path_buf)
            .or_else(|| self.session_path())
            .ok_or("The show has no file yet: give save_session a path")?;
        engine
            .to_session()
            .save(&path)
            .map_err(|e| format!("Could not save {}: {e}", path.display()))?;
        engine.clear_modified();
        Ok(path)
    }

    /// A plugin was added (or replaced): the host may learn about it.
    fn plugin_added(&mut self, _engine: &mut Engine, _slot: SlotId) {}

    /// Called after every command that succeeded, for the host to follow:
    /// close the editor of a plugin that is gone, say what was done.
    fn changed(&mut self, _engine: &mut Engine, _command: &Command, _reply: &Value) {}

    /// Preset files of a plugin found on disk.
    fn preset_files(&mut self, _plugin: &PluginDescriptor) -> Vec<PathBuf> {
        Vec::new()
    }

    /// Where a preset of this name is saved.
    fn preset_path(&mut self, _plugin: &PluginDescriptor, _name: &str) -> Result<PathBuf, String> {
        Err(format!("{} cannot save presets", self.name()))
    }

    /// The engine's load and processing time. Reading them resets their
    /// peaks: a host that shows them hands back what it read last instead,
    /// so an agent asking does not take a spike away from the person
    /// watching.
    fn stats(&mut self, engine: &mut Engine) -> crate::engine::EngineStats {
        engine.stats()
    }

    /// A chain's peak meters since they were last read.
    fn meters(&mut self, engine: &mut Engine, chain: ChainId) -> Option<ChainMeters> {
        engine.take_meters(chain)
    }

    /// What the host adds to get_status: the audio device, dropouts.
    fn status(&mut self, _engine: &mut Engine) -> Value {
        json!({})
    }

    /// The audio devices.
    fn audio_devices(&mut self) -> Result<Value, String> {
        Err(format!("{} has no audio devices", self.name()))
    }

    /// Restart audio with other settings.
    fn set_audio(&mut self, _engine: &mut Engine, _request: AudioRequest) -> Result<Value, String> {
        Err(format!("{} has no audio device to set", self.name()))
    }

    /// The MIDI ports connected.
    fn midi_ports(&mut self) -> Result<Value, String> {
        Err(format!("{} has no MIDI ports", self.name()))
    }

    /// Look for newly installed plugins.
    fn rescan_plugins(&mut self) -> Result<String, String> {
        Err(format!("{} cannot rescan plugins", self.name()))
    }

    /// Write the CPU timeline to a CSV file.
    fn export_load_history(
        &mut self,
        _engine: &mut Engine,
        _path: &Path,
    ) -> Result<String, String> {
        Err(format!("{} cannot export the CPU timeline", self.name()))
    }

    /// Count dropouts from zero again.
    fn reset_dropouts(&mut self) -> Result<(), String> {
        Err(format!("{} does not count dropouts", self.name()))
    }

    /// The log file.
    fn log_file(&mut self) -> Option<PathBuf> {
        None
    }

    /// The setting was changed: the host may remember it.
    fn settings_across_kinds_changed(&mut self, _allow: bool) {}

    /// Something only an interface does.
    fn ui(&mut self, _engine: &mut Engine, request: Ui) -> Result<Value, String> {
        let what = match request {
            Ui::Quit => return Err(format!("{} cannot be quit from here", self.name())),
            Ui::Screenshot(_) => "take a picture of the app",
            _ => "do that",
        };
        Err(format!(
            "Only the app can {what}: {} has no windows",
            self.name()
        ))
    }
}

/// A host with nothing but the engine: for a show file edited without
/// audio, and for tests.
#[derive(Default)]
pub struct BareHost {
    /// The show's file.
    pub path: Option<PathBuf>,
    /// The plugins it knows; the built-ins if empty.
    pub plugins: Vec<PluginDescriptor>,
}

impl Host for BareHost {
    fn name(&self) -> &str {
        "editing a show file"
    }

    fn plugins(&mut self) -> Vec<PluginDescriptor> {
        if self.plugins.is_empty() {
            crate::builtin::descriptors()
        } else {
            self.plugins.clone()
        }
    }

    fn session_path(&self) -> Option<PathBuf> {
        self.path.clone()
    }

    fn open_session(&mut self, engine: &mut Engine, path: &Path) -> Result<Vec<String>, String> {
        let session =
            Session::load(path).map_err(|e| format!("Could not open {}: {e}", path.display()))?;
        self.path = Some(path.to_path_buf());
        Ok(engine.load_session(session))
    }

    fn new_session(&mut self, engine: &mut Engine) {
        engine.new_session();
        self.path = None;
    }

    fn save_session(
        &mut self,
        engine: &mut Engine,
        path: Option<&Path>,
    ) -> Result<PathBuf, String> {
        let path = path
            .map(Path::to_path_buf)
            .or_else(|| self.path.clone())
            .ok_or("The show has no file yet: give save_session a path")?;
        engine
            .to_session()
            .save(&path)
            .map_err(|e| format!("Could not save {}: {e}", path.display()))?;
        engine.clear_modified();
        self.path = Some(path.clone());
        Ok(path)
    }

    fn preset_files(&mut self, _plugin: &PluginDescriptor) -> Vec<PathBuf> {
        Vec::new()
    }
}

/// A command from JSON, with a helpful word when its name is misspelt.
pub fn parse(value: Value) -> Result<Command, String> {
    let Some(object) = value.as_object() else {
        return Err("A command is a JSON object: {\"command\": \"get_show\"}".into());
    };
    let Some(name) = object
        .get("command")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return Err(
            "A command needs its name under \"command\": {\"command\": \"get_show\"}".into(),
        );
    };
    let commands = catalogue();
    if !commands.iter().any(|c| c.name == name) {
        let mut close: Vec<&str> = commands
            .iter()
            .map(|c| c.name)
            .filter(|c| similar(c, &name))
            .collect();
        close.truncate(5);
        return Err(if close.is_empty() {
            format!("There is no command “{name}”; list_commands lists them")
        } else {
            format!(
                "There is no command “{name}”; did you mean {}?",
                close.join(", ")
            )
        });
    }
    serde_json::from_value(value).map_err(|e| format!("{name}: {e}"))
}

/// Names alike enough to suggest one for the other.
fn similar(a: &str, b: &str) -> bool {
    let words = |s: &str| -> Vec<String> { s.split('_').map(str::to_string).collect() };
    let (wa, wb) = (words(a), words(b));
    a.contains(b) || b.contains(a) || wb.iter().any(|w| w.len() > 2 && wa.contains(w)) || {
        // One letter wrong, missing or extra.
        let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
        edit_distance(&a, &b) <= 2
    }
}

fn edit_distance(a: &[char], b: &[char]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut previous = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let substitution = previous + usize::from(ca != cb);
            previous = row[j + 1];
            row[j + 1] = substitution.min(row[j] + 1).min(row[j + 1] + 1);
        }
    }
    row[b.len()]
}

/// Run a command written in JSON.
pub fn run_json(engine: &mut Engine, host: &mut dyn Host, value: Value) -> Result<Value, String> {
    let command = parse(value)?;
    execute(engine, host, command)
}

/// Carry out a command, and say what came of it.
pub fn execute(
    engine: &mut Engine,
    host: &mut dyn Host,
    command: Command,
) -> Result<Value, String> {
    let reply = carry_out(engine, host, &command)?;
    if !command.reads() {
        host.changed(engine, &command, &reply);
    }
    Ok(reply)
}

fn engine_err(e: EngineError) -> String {
    e.to_string()
}

fn message(text: impl Into<String>) -> Value {
    json!({ "message": text.into() })
}

fn done() -> Value {
    json!({})
}

/// Refuse to drop unsaved changes unless told to.
fn check_unsaved(engine: &Engine, discard: Option<bool>) -> Result<(), String> {
    if engine.is_modified() && discard != Some(true) {
        return Err("The show has unsaved changes: save_session first, or pass \
                    discard_changes: true to throw them away"
            .into());
    }
    Ok(())
}

/// Set fields of a value from `changes`: objects are merged field by field,
/// anything else replaced.
pub fn merge(base: &mut Value, changes: &Value) {
    match (base, changes) {
        (Value::Object(base), Value::Object(changes)) => {
            for (key, change) in changes {
                match base.get_mut(key) {
                    Some(existing) if existing.is_object() && change.is_object() => {
                        merge(existing, change)
                    }
                    _ => {
                        base.insert(key.clone(), change.clone());
                    }
                }
            }
        }
        (base, changes) => *base = changes.clone(),
    }
}

/// The fields of `changes` that did not end up in `result` as given: not
/// fields of the thing, or put right (clamped) on the way in.
fn unapplied(changes: &Value, result: &Value, path: &str, out: &mut Vec<String>) {
    let Value::Object(changes) = changes else {
        return;
    };
    for (key, change) in changes {
        let here = if path.is_empty() {
            key.clone()
        } else {
            format!("{path}.{key}")
        };
        match result.get(key) {
            Some(actual) if change.is_object() && actual.is_object() => {
                unapplied(change, actual, &here, out)
            }
            Some(actual) if same(actual, change) => {}
            Some(actual) => out.push(format!("{here} is {actual}")),
            // A default value is not written out.
            None if is_default_like(change) => {}
            None => out.push(format!(
                "{here} did not take: it is not a field of it, or that is its default"
            )),
        }
    }
}

fn same(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => (x - y).abs() <= 1e-6 * x.abs().max(1.0),
        _ => a == b,
    }
}

fn is_default_like(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Bool(b) => !b,
        Value::Number(n) => n.as_f64() == Some(0.0),
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.values().all(is_default_like),
    }
}

/// Change a thing by merging `changes` into it as JSON.
fn changed<T: Serialize + serde::de::DeserializeOwned>(
    current: &T,
    changes: &Value,
    what: &str,
) -> Result<(T, Vec<String>), String> {
    if !changes.is_object() {
        return Err(format!(
            "changes is an object of the {what}'s fields to set"
        ));
    }
    let before = serde_json::to_value(current).map_err(|e| e.to_string())?;
    if let (Some(old), Some(new)) = (before.get("id"), changes.get("id")) {
        if !same(old, new) {
            return Err(format!("A {what}'s id cannot be changed"));
        }
    }
    let mut value = before;
    merge(&mut value, changes);
    let new: T = serde_json::from_value(value).map_err(|e| format!("{what}: {e}"))?;
    let after = serde_json::to_value(&new).map_err(|e| e.to_string())?;
    let mut notes = Vec::new();
    unapplied(changes, &after, "", &mut notes);
    Ok((new, notes))
}

/// A reply that carries the thing as it is now, and any changes that did
/// not take.
fn with_notes(mut reply: Value, notes: Vec<String>) -> Value {
    if !notes.is_empty() {
        reply["not_applied"] = json!(notes);
    }
    reply
}

fn parse_format(text: &str) -> Result<PluginFormat, String> {
    match text.trim().to_ascii_lowercase().as_str() {
        "au" | "audiounit" | "audio unit" | "audio_unit" => Ok(PluginFormat::AudioUnit),
        "vst3" | "vst" => Ok(PluginFormat::Vst3),
        "clap" => Ok(PluginFormat::Clap),
        "builtin" | "built-in" | "built_in" => Ok(PluginFormat::Builtin),
        other => Err(format!(
            "“{other}” is not a plugin format: au, vst3, clap or builtin"
        )),
    }
}

/// A chain colour by its name; `none` for no colour.
fn parse_color(name: &str) -> Result<Option<crate::session::ChainColor>, String> {
    use crate::session::ChainColor;
    if name.trim().eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    ChainColor::from_name(name).map(Some).ok_or_else(|| {
        format!(
            "“{name}” is not a chain colour: {}, or none",
            ChainColor::ALL.map(ChainColor::name).join(", ")
        )
    })
}

pub(crate) fn format_code(format: PluginFormat) -> &'static str {
    match format {
        PluginFormat::Builtin => "builtin",
        PluginFormat::AudioUnit => "au",
        PluginFormat::Vst3 => "vst3",
        PluginFormat::Clap => "clap",
    }
}

/// Find an installed plugin by its name or id.
pub fn find_plugin(
    plugins: &[PluginDescriptor],
    wanted: &str,
    format: Option<&str>,
) -> Result<PluginDescriptor, String> {
    let format = format.map(parse_format).transpose()?;
    let candidates: Vec<&PluginDescriptor> = plugins
        .iter()
        .filter(|p| format.is_none_or(|f| p.format == f))
        .collect();
    let wanted_lower = wanted.trim().to_lowercase();
    // Audio Units first: this is an AU-first host.
    let rank = |p: &&PluginDescriptor| match p.format {
        PluginFormat::AudioUnit => 0,
        PluginFormat::Vst3 => 1,
        PluginFormat::Clap => 2,
        PluginFormat::Builtin => 3,
    };
    let choose = |mut found: Vec<&PluginDescriptor>| -> Option<Result<PluginDescriptor, String>> {
        if found.is_empty() {
            return None;
        }
        found.sort_by_key(rank);
        let best = rank(&found[0]);
        let tied: Vec<&&PluginDescriptor> = found.iter().filter(|p| rank(p) == best).collect();
        if tied.len() == 1 {
            return Some(Ok(found[0].clone()));
        }
        Some(Err(format!(
            "Several plugins are called “{wanted}”: {}. Name one by its id",
            tied.iter()
                .map(|p| format!(
                    "{} by {} ({}: {})",
                    p.name,
                    p.vendor,
                    format_code(p.format),
                    p.id
                ))
                .collect::<Vec<_>>()
                .join("; ")
        )))
    };
    let by_id: Vec<&PluginDescriptor> = candidates
        .iter()
        .copied()
        .filter(|p| p.id == wanted.trim())
        .collect();
    if let Some(found) = choose(by_id) {
        return found;
    }
    let by_name: Vec<&PluginDescriptor> = candidates
        .iter()
        .copied()
        .filter(|p| p.name.to_lowercase() == wanted_lower)
        .collect();
    if let Some(found) = choose(by_name) {
        return found;
    }
    let containing: Vec<&PluginDescriptor> = candidates
        .iter()
        .copied()
        .filter(|p| {
            p.name.to_lowercase().contains(&wanted_lower)
                || format!("{} {}", p.vendor, p.name)
                    .to_lowercase()
                    .contains(&wanted_lower)
        })
        .collect();
    let mut names: Vec<&str> = containing.iter().map(|p| p.name.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    match names.len() {
        0 => Err(format!(
            "No installed plugin is called “{wanted}”{}; list_plugins lists them",
            format.map_or(String::new(), |f| format!(" in {}", f.label()))
        )),
        1 => choose(containing).expect("not empty"),
        n => Err(format!(
            "{n} plugins match “{wanted}”: {}",
            names
                .iter()
                .take(15)
                .copied()
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// MIDI messages written in hexadecimal: `90 3C 64; 80 3C 00`.
pub fn parse_midi(text: &str) -> Result<Vec<Vec<u8>>, String> {
    let mut messages = Vec::new();
    for part in text.split([';', ',', '\n']) {
        let mut bytes = Vec::new();
        for token in part.split_whitespace() {
            let token = token.trim_start_matches("0x");
            if token.len() % 2 != 0 {
                return Err(format!("“{token}” is not hexadecimal bytes"));
            }
            for i in (0..token.len()).step_by(2) {
                let byte = u8::from_str_radix(&token[i..i + 2], 16)
                    .map_err(|_| format!("“{token}” is not hexadecimal bytes"))?;
                bytes.push(byte);
            }
        }
        if bytes.is_empty() {
            continue;
        }
        if bytes[0] < 0x80 {
            return Err(format!(
                "A MIDI message starts with a status byte (80–FF), not {:02X}",
                bytes[0]
            ));
        }
        messages.push(bytes);
    }
    if messages.is_empty() {
        return Err("No MIDI messages given".into());
    }
    Ok(messages)
}

/// A cue from an agent's JSON: ids are given out as it is added.
fn cue_from_json(value: &Value) -> Result<Cue, String> {
    fn with_ids(value: &mut Value) {
        if let Value::Object(map) = value {
            map.entry("id").or_insert(json!(0));
            if let Some(Value::Array(children)) = map.get_mut("cues") {
                children.iter_mut().for_each(with_ids);
            }
        }
    }
    if !value.is_object() {
        return Err(
            "cue is an object: {\"type\": \"gain\", \"chain\": 3, \"output_gain_db\": -6}".into(),
        );
    }
    let mut value = value.clone();
    with_ids(&mut value);
    serde_json::from_value(value).map_err(|e| format!("cue: {e}"))
}

/// The list a cue goes to when none is named: the armed one, the first, or
/// a new one.
fn list_for_new_cue(engine: &mut Engine) -> CueListId {
    engine
        .armed_cue_list()
        .or_else(|| engine.cue_lists().first().map(|l| l.id))
        .unwrap_or_else(|| engine.add_cue_list("Cues"))
}

fn ms_now() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_micros() as u64
}

fn carry_out(engine: &mut Engine, host: &mut dyn Host, command: &Command) -> Result<Value, String> {
    use resolve as r;
    use Command as C;

    Ok(match command {
        // --- the show ----------------------------------------------------
        C::GetShow {} => view::show(engine, host),
        C::GetStatus {} => view::status(engine, host),
        C::GetMeters { chain } => {
            let chains = match chain {
                Some(chain) => vec![r::chain(engine, chain)?],
                None => engine.chains().iter().map(|c| c.id()).collect(),
            };
            let mut out = Vec::new();
            for id in chains {
                let meters = host.meters(engine, id);
                out.push(view::meters(engine, id, meters));
            }
            json!({ "chains": out })
        }
        C::GetSession { include_state } => {
            let mut value = serde_json::to_value(engine.to_session()).map_err(|e| e.to_string())?;
            if *include_state != Some(true) {
                view::strip_state(&mut value);
            }
            value
        }
        C::NewSession { discard_changes } => {
            check_unsaved(engine, *discard_changes)?;
            host.new_session(engine);
            message("New, empty show")
        }
        C::OpenSession {
            path,
            discard_changes,
        } => {
            check_unsaved(engine, *discard_changes)?;
            let warnings = host.open_session(engine, Path::new(path))?;
            let mut reply = view::show(engine, host);
            reply["warnings"] = json!(warnings);
            reply
        }
        C::SaveSession { path } => {
            let path = host.save_session(engine, path.as_deref().map(Path::new))?;
            json!({ "path": path, "message": format!("Saved to {}", path.display()) })
        }
        C::RenameSession { name } => {
            engine.set_name(name.clone());
            done()
        }

        // --- chains ------------------------------------------------------
        C::GetChain { chain } => view::chain(engine, r::chain(engine, chain)?),
        C::AddChain {
            name,
            color,
            outputs,
            inputs,
            index,
        } => {
            let color = color.as_deref().map(parse_color).transpose()?;
            let outputs = outputs.unwrap_or(2);
            let inputs = inputs.unwrap_or(outputs);
            if outputs == 0 || inputs == 0 {
                return Err("A chain has at least one channel".into());
            }
            let name = name
                .clone()
                .unwrap_or_else(|| format!("Chain {}", engine.chains().len() + 1));
            let id = engine.add_chain(name.clone(), outputs);
            if inputs != outputs {
                if let Err(err) = engine.set_chain_shape(
                    id,
                    Shape {
                        input: inputs,
                        output: outputs,
                    },
                ) {
                    let _ = engine.remove_chain(id);
                    return Err(err.to_string());
                }
            }
            if let Some(index) = index {
                engine.move_chain(id, *index).map_err(engine_err)?;
            }
            if let Some(color) = color {
                engine.set_chain_color(id, color).map_err(engine_err)?;
            }
            json!({ "chain": id, "name": name, "message": format!("Added chain {name}") })
        }
        C::RemoveChain { chain } => {
            let id = r::chain(engine, chain)?;
            engine.remove_chain(id).map_err(engine_err)?;
            done()
        }
        C::RenameChain { chain, name } => {
            let id = r::chain(engine, chain)?;
            engine.rename_chain(id, name.clone()).map_err(engine_err)?;
            done()
        }
        C::DuplicateChain { chain } => {
            let id = r::chain(engine, chain)?;
            let (copy, warnings) = engine.duplicate_chain(id).map_err(engine_err)?;
            json!({
                "chain": copy,
                "warnings": warnings,
                "message": "Duplicated; the copy is muted until it is unmuted",
            })
        }
        C::MoveChain { chain, index, by } => {
            let id = r::chain(engine, chain)?;
            let here = engine
                .chains()
                .iter()
                .position(|c| c.id() == id)
                .unwrap_or(0);
            let to = match (index, by) {
                (Some(index), None) => *index,
                (None, Some(by)) => here.saturating_add_signed(*by),
                _ => return Err("Give move_chain an index or a by, not both".into()),
            };
            engine.move_chain(id, to).map_err(engine_err)?;
            done()
        }
        C::SetChain {
            chain,
            input_gain_db,
            output_gain_db,
            mute,
            bypass,
            midi_mute,
            snapshot_safe,
            color,
            pinned,
        } => {
            let id = r::chain(engine, chain)?;
            let color = color.as_deref().map(parse_color).transpose()?;
            match pinned {
                Some(true) => engine.set_pinned_chain(Some(id)).map_err(engine_err)?,
                Some(false) if engine.pinned_chain() == Some(id) => {
                    engine.set_pinned_chain(None).map_err(engine_err)?
                }
                _ => {}
            }
            if let Some(color) = color {
                engine.set_chain_color(id, color).map_err(engine_err)?;
            }
            if let Some(db) = input_gain_db {
                engine
                    .set_chain_input_gain_db(id, *db)
                    .map_err(engine_err)?;
            }
            if let Some(db) = output_gain_db {
                engine
                    .set_chain_output_gain_db(id, *db)
                    .map_err(engine_err)?;
            }
            if let Some(mute) = mute {
                engine.set_chain_mute(id, *mute).map_err(engine_err)?;
            }
            if let Some(bypass) = bypass {
                engine.set_chain_bypass(id, *bypass).map_err(engine_err)?;
            }
            if let Some(mute) = midi_mute {
                engine.set_chain_midi_mute(id, *mute).map_err(engine_err)?;
            }
            if let Some(safe) = snapshot_safe {
                engine
                    .set_chain_snapshot_safe(id, *safe)
                    .map_err(engine_err)?;
            }
            view::chain_summary(engine, id)
        }
        C::SetChainShape {
            chain,
            outputs,
            inputs,
        } => {
            let id = r::chain(engine, chain)?;
            let shape = Shape {
                input: inputs.unwrap_or(*outputs),
                output: *outputs,
            };
            engine.set_chain_shape(id, shape).map_err(engine_err)?;
            view::chain_summary(engine, id)
        }
        C::SetStereoFrom { chain, slot } => {
            let id = r::chain(engine, chain)?;
            let slot = slot.as_ref().map(|s| r::slot(engine, s)).transpose()?;
            engine.set_stereo_from(id, slot).map_err(engine_err)?;
            done()
        }
        C::SetChainInput { chain, first } => {
            let id = r::chain(engine, chain)?;
            engine.set_chain_input(id, *first).map_err(engine_err)?;
            done()
        }
        C::SetChainOutput { chain, first } => {
            let id = r::chain(engine, chain)?;
            engine.set_chain_output(id, *first).map_err(engine_err)?;
            done()
        }
        C::SetChainFeed { into, from, on } => {
            let into = r::chain(engine, into)?;
            let from = r::chain(engine, from)?;
            engine.set_chain_feed(into, from, *on).map_err(engine_err)?;
            done()
        }
        C::SetLatencyCompensation { on } => {
            engine.set_latency_compensation(*on);
            done()
        }

        // --- routing -----------------------------------------------------
        C::GetRoutes {} => view::routes(engine),
        C::AddRoute { from, to, gain_db } => {
            let mut route = Route::new(*from, *to);
            route.gain_db = gain_db.unwrap_or(0.0);
            engine.add_route(route).map_err(engine_err)?;
            done()
        }
        C::RemoveRoute { from, to } => {
            if !engine.remove_route(*from, *to) {
                return Err("There is no such route".into());
            }
            done()
        }

        // --- plugins -----------------------------------------------------
        C::ListPlugins {
            filter,
            format,
            instruments,
        } => {
            let format = format.as_deref().map(parse_format).transpose()?;
            let filter = filter.as_deref().map(str::to_lowercase);
            let plugins: Vec<Value> = host
                .plugins()
                .into_iter()
                .filter(|p| format.is_none_or(|f| p.format == f))
                .filter(|p| instruments.is_none_or(|i| p.is_instrument == i))
                .filter(|p| {
                    filter.as_ref().is_none_or(|f| {
                        p.name.to_lowercase().contains(f)
                            || p.vendor.to_lowercase().contains(f)
                            || p.category.to_lowercase().contains(f)
                    })
                })
                .map(|p| view::descriptor(&p))
                .collect();
            json!({ "count": plugins.len(), "plugins": plugins })
        }
        C::GetPlugin { slot, params } => {
            let id = r::slot(engine, slot)?;
            let mut value = view::plugin(engine, id);
            if *params == Some(true) {
                value["params"] = view::params(engine, id, None, false)?;
            }
            value
        }
        C::AddPlugin {
            chain,
            plugin,
            format,
            index,
        } => {
            let chain = r::chain(engine, chain)?;
            let descriptor = find_plugin(&host.plugins(), plugin, format.as_deref())?;
            let slot = engine
                .add_plugin(chain, *index, &descriptor)
                .map_err(|e| match e {
                    EngineError::Width(_) => e.to_string(),
                    e => format!("{}: {e}", descriptor.name),
                })?;
            host.plugin_added(engine, slot);
            let mut text = format!("Added {}", descriptor.name);
            let mut midi_route = None;
            if descriptor.is_instrument && engine.takes_midi(slot) {
                let to = MidiDest::Plugin { slot };
                if let Ok(route) = engine.add_midi_route(MidiSource::AllInputs, to) {
                    midi_route = Some(route);
                    text.push_str("; it plays from every MIDI input");
                }
            }
            let mut reply = view::plugin_summary(engine, slot);
            reply["message"] = json!(text);
            if let Some(route) = midi_route {
                reply["midi_route"] = json!(route);
            }
            reply
        }
        C::RemovePlugin { slot } => {
            let id = r::slot(engine, slot)?;
            engine.remove_plugin(id).map_err(engine_err)?;
            done()
        }
        C::MovePlugin { slot, chain, index } => {
            let id = r::slot(engine, slot)?;
            let chain = r::chain(engine, chain)?;
            engine.move_plugin(id, chain, *index).map_err(engine_err)?;
            done()
        }
        C::CopyPlugin { slot, chain, index } => {
            let id = r::slot(engine, slot)?;
            let chain = r::chain(engine, chain)?;
            let index = index.unwrap_or_else(|| engine.chain(chain).map_or(0, |c| c.slots().len()));
            let copy = engine.copy_plugin(id, chain, index).map_err(engine_err)?;
            view::plugin_summary(engine, copy)
        }
        C::SetPlugin {
            slot,
            bypass,
            off,
            mute,
            midi_mute,
            snapshot_safe,
        } => {
            let id = r::slot(engine, slot)?;
            if let Some(bypass) = bypass {
                engine.set_bypass(id, *bypass).map_err(engine_err)?;
            }
            if let Some(off) = off {
                engine.set_plugin_off(id, *off).map_err(engine_err)?;
            }
            if let Some(mute) = mute {
                engine.set_plugin_mute(id, *mute).map_err(engine_err)?;
            }
            if let Some(mute) = midi_mute {
                engine.set_slot_midi_mute(id, *mute).map_err(engine_err)?;
            }
            if let Some(safe) = snapshot_safe {
                engine
                    .set_slot_snapshot_safe(id, *safe)
                    .map_err(engine_err)?;
            }
            view::plugin_summary(engine, id)
        }
        C::RenamePlugin { slot, name } => {
            let id = r::slot(engine, slot)?;
            let name = name.clone().filter(|n| !n.trim().is_empty());
            engine.rename_plugin(id, name).map_err(engine_err)?;
            done()
        }
        C::ReplacePlugin {
            slot,
            plugin,
            format,
        } => {
            let id = r::slot(engine, slot)?;
            let descriptor = find_plugin(&host.plugins(), plugin, format.as_deref())?;
            let warnings = engine.replace_plugin(id, &descriptor).map_err(engine_err)?;
            host.plugin_added(engine, id);
            let mut reply = view::plugin_summary(engine, id);
            reply["warnings"] = json!(warnings);
            reply
        }
        C::RestartPlugin { slot } => {
            let id = r::slot(engine, slot)?;
            engine.restart_plugin(id).map_err(engine_err)?;
            done()
        }
        C::SetSidechain { slot, source } => {
            let id = r::slot(engine, slot)?;
            let source = match source {
                None => None,
                Some(SidechainFrom::Hardware { channel }) => {
                    Some(SidechainSource::Hardware(*channel))
                }
                Some(SidechainFrom::Chain { chain }) => {
                    Some(SidechainSource::Chain(r::chain(engine, chain)?))
                }
            };
            engine.set_sidechain(id, source).map_err(engine_err)?;
            done()
        }
        C::CopyPluginSettings { from, to } => {
            let from = r::slot(engine, from)?;
            let to = r::slot(engine, to)?;
            engine.copy_plugin_settings(from, to).map_err(engine_err)?;
            done()
        }
        C::SavePluginSettings { slot, path } => {
            let id = r::slot(engine, slot)?;
            let settings = engine.plugin_settings(id).map_err(engine_err)?;
            settings
                .save(Path::new(path))
                .map_err(|e| format!("Could not save the settings: {e}"))?;
            json!({ "path": path })
        }
        C::LoadPluginSettings { slot, path } => {
            let id = r::slot(engine, slot)?;
            let settings = PluginSettings::load(Path::new(path))
                .map_err(|e| format!("Could not read {path}: {e}"))?;
            engine
                .apply_plugin_settings(id, &settings)
                .map_err(engine_err)?;
            message(format!("Loaded “{}”", settings.name))
        }
        C::SetSettingsAcrossKinds { allow } => {
            engine.set_allow_settings_across_kinds(*allow);
            host.settings_across_kinds_changed(*allow);
            done()
        }
        C::OpenEditor { slot } => {
            let id = r::slot(engine, slot)?;
            host.ui(engine, Ui::OpenEditor(id))?
        }
        C::CloseEditor { slot } => {
            let id = r::slot(engine, slot)?;
            host.ui(engine, Ui::CloseEditor(id))?
        }
        C::OpenParams { slot } => {
            let id = r::slot(engine, slot)?;
            host.ui(engine, Ui::OpenParams(id))?
        }
        C::TakeThumbnail { slot } => {
            let id = r::slot(engine, slot)?;
            host.ui(engine, Ui::TakeThumbnail(id))?
        }
        C::RemoveThumbnail { slot } => {
            let id = r::slot(engine, slot)?;
            host.ui(engine, Ui::RemoveThumbnail(id))?
        }

        // --- parameters --------------------------------------------------
        C::GetParams {
            slot,
            filter,
            include_hidden,
        } => {
            let id = r::slot(engine, slot)?;
            json!({
                "slot": id,
                "params": view::params(engine, id, filter.as_deref(), *include_hidden == Some(true))?,
            })
        }
        C::GetParam { slot, param } => {
            let id = r::slot(engine, slot)?;
            let info = r::param(engine, id, param)?;
            view::param(engine, id, &info)
        }
        C::ParamText { slot, param, value } => {
            let id = r::slot(engine, slot)?;
            let info = r::param(engine, id, param)?;
            let value = value.clamp(0.0, 1.0);
            json!({ "value": value, "text": engine.param_text(id, info.id, value) })
        }
        C::SetParam {
            slot,
            param,
            value,
            text,
        } => {
            let id = r::slot(engine, slot)?;
            let info = r::param(engine, id, param)?;
            if info.read_only {
                return Err(format!("{} is read-only", info.name));
            }
            let value = match (value, text) {
                (Some(value), None) => {
                    if !value.is_finite() {
                        return Err("value is a number from 0 to 1".into());
                    }
                    value.clamp(0.0, 1.0)
                }
                (None, Some(text)) => resolve::value_for_text(engine, id, &info, text)?,
                _ => return Err("Give set_param a value (0–1) or a text, not both".into()),
            };
            engine.set_param(id, info.id, value).map_err(engine_err)?;
            engine.param_touched(id, info.id);
            view::param(engine, id, &info)
        }

        // --- presets -----------------------------------------------------
        C::ListPresets { slot } => {
            let id = r::slot(engine, slot)?;
            let descriptor = engine.slot(id).map(|s| s.descriptor().clone());
            let factory = engine.factory_presets(id);
            let files = descriptor
                .map(|d| host.preset_files(&d))
                .unwrap_or_default();
            json!({
                "factory": factory,
                "files": files.iter().map(|p| json!({
                    "name": p.file_stem().map(|s| s.to_string_lossy().into_owned()),
                    "path": p,
                })).collect::<Vec<_>>(),
            })
        }
        C::LoadPreset {
            slot,
            name,
            index,
            path,
        } => {
            let id = r::slot(engine, slot)?;
            match (name, index, path) {
                (None, Some(index), None) => {
                    engine.load_factory_preset(id, *index).map_err(engine_err)?;
                    let name = engine.factory_presets(id).get(*index).cloned();
                    json!({ "loaded": name })
                }
                (None, None, Some(path)) => {
                    let data =
                        std::fs::read(path).map_err(|e| format!("Could not read {path}: {e}"))?;
                    engine.load_preset_file(id, &data).map_err(engine_err)?;
                    json!({ "loaded": path })
                }
                (Some(name), None, None) => {
                    let wanted = name.trim().to_lowercase();
                    let factory = engine.factory_presets(id);
                    if let Some(index) = factory.iter().position(|p| p.to_lowercase() == wanted) {
                        engine.load_factory_preset(id, index).map_err(engine_err)?;
                        return Ok(json!({ "loaded": factory[index] }));
                    }
                    let descriptor = engine
                        .slot(id)
                        .map(|s| s.descriptor().clone())
                        .ok_or("That plugin is gone")?;
                    let files = host.preset_files(&descriptor);
                    let file = files
                        .iter()
                        .find(|p| {
                            p.file_stem()
                                .is_some_and(|s| s.to_string_lossy().to_lowercase() == wanted)
                        })
                        .ok_or_else(|| {
                            format!(
                                "{} has no preset called “{name}”; list_presets lists them",
                                descriptor.name
                            )
                        })?;
                    let data = std::fs::read(file)
                        .map_err(|e| format!("Could not read {}: {e}", file.display()))?;
                    engine.load_preset_file(id, &data).map_err(engine_err)?;
                    json!({ "loaded": file })
                }
                _ => return Err("Give load_preset one of name, index or path".into()),
            }
        }
        C::SavePreset { slot, name } => {
            let id = r::slot(engine, slot)?;
            let descriptor = engine
                .slot(id)
                .map(|s| s.descriptor().clone())
                .ok_or("That plugin is gone")?;
            let data = engine.save_preset_file(id).map_err(engine_err)?;
            let path = host.preset_path(&descriptor, name)?;
            std::fs::write(&path, data).map_err(|e| format!("Could not save the preset: {e}"))?;
            json!({ "path": path })
        }

        // --- plugin snapshots --------------------------------------------
        C::AddPluginSnapshot { slot, name } => {
            let id = r::slot(engine, slot)?;
            let name = name
                .clone()
                .unwrap_or_else(|| format!("Snapshot {}", engine.plugin_snapshots(id).len() + 1));
            let snapshot = engine
                .add_plugin_snapshot(id, name.clone())
                .map_err(engine_err)?;
            json!({ "snapshot": snapshot, "name": name })
        }
        C::UpdatePluginSnapshot { slot, snapshot } => {
            let id = r::slot(engine, slot)?;
            let snapshot = r::plugin_snapshot(engine, id, snapshot)?;
            engine
                .update_plugin_snapshot(id, snapshot)
                .map_err(engine_err)?;
            done()
        }
        C::RecallPluginSnapshot { slot, snapshot } => {
            let id = r::slot(engine, slot)?;
            let snapshot = r::plugin_snapshot(engine, id, snapshot)?;
            engine
                .recall_plugin_snapshot(id, snapshot)
                .map_err(engine_err)?;
            done()
        }
        C::RenamePluginSnapshot {
            slot,
            snapshot,
            name,
        } => {
            let id = r::slot(engine, slot)?;
            let snapshot = r::plugin_snapshot(engine, id, snapshot)?;
            engine
                .rename_plugin_snapshot(id, snapshot, name.clone())
                .map_err(engine_err)?;
            done()
        }
        C::DeletePluginSnapshot { slot, snapshot } => {
            let id = r::slot(engine, slot)?;
            let snapshot = r::plugin_snapshot(engine, id, snapshot)?;
            engine
                .delete_plugin_snapshot(id, snapshot)
                .map_err(engine_err)?;
            done()
        }
        C::MovePluginSnapshot {
            slot,
            snapshot,
            index,
        } => {
            let id = r::slot(engine, slot)?;
            let snapshot = r::plugin_snapshot(engine, id, snapshot)?;
            engine
                .move_plugin_snapshot(id, snapshot, *index)
                .map_err(engine_err)?;
            done()
        }
        C::AddPluginSnapshotCue {
            slot,
            snapshot,
            name,
        } => {
            let id = r::slot(engine, slot)?;
            let snapshot = r::plugin_snapshot(engine, id, snapshot)?;
            let name = name.clone().unwrap_or_else(|| {
                let plugin = engine
                    .slot(id)
                    .map(|s| s.name().to_string())
                    .unwrap_or_default();
                let snapshot = engine
                    .plugin_snapshots(id)
                    .iter()
                    .find(|s| s.id == snapshot)
                    .map(|s| s.name.clone())
                    .unwrap_or_default();
                format!("{plugin}: {snapshot}")
            });
            let cue = engine.add_plugin_snapshot_cue(name, id, snapshot);
            json!({ "cue": cue })
        }

        // --- snapshots ---------------------------------------------------
        C::GetSnapshots {} => view::snapshots(engine),
        C::GetSnapshot {
            snapshot,
            include_state,
        } => {
            let id = r::snapshot(engine, snapshot)?;
            let snapshot = engine.snapshot(id).ok_or("That snapshot is gone")?;
            let mut value = serde_json::to_value(snapshot).map_err(|e| e.to_string())?;
            if *include_state != Some(true) {
                view::strip_state(&mut value);
            }
            value
        }
        C::CaptureSnapshot { name } => {
            let name = name
                .clone()
                .unwrap_or_else(|| format!("Snapshot {}", engine.snapshots().len() + 1));
            let id = engine.capture_snapshot(name.clone());
            json!({ "snapshot": id, "name": name })
        }
        C::UpdateSnapshot { snapshot } => {
            let id = match snapshot {
                Some(snapshot) => {
                    let id = r::snapshot(engine, snapshot)?;
                    engine.update_snapshot(id).map_err(engine_err)?;
                    id
                }
                None => engine
                    .update_last_snapshot()
                    .ok_or("No snapshot has been recalled to update: name one")?,
            };
            json!({ "snapshot": id })
        }
        C::RecallSnapshot { snapshot } => {
            let id = r::snapshot(engine, snapshot)?;
            engine.recall_snapshot(id).map_err(engine_err)?;
            json!({ "recalled": view::snapshot_brief(engine, id) })
        }
        C::RecallNextSnapshot {} | C::RecallPreviousSnapshot {} => {
            let recalled = if matches!(command, C::RecallNextSnapshot {}) {
                engine.recall_next_snapshot()
            } else {
                engine.recall_previous_snapshot()
            };
            match recalled {
                Some(id) => json!({ "recalled": view::snapshot_brief(engine, id) }),
                None => return Err("There is no snapshot there to recall".into()),
            }
        }
        C::RenameSnapshot { snapshot, name } => {
            let id = r::snapshot(engine, snapshot)?;
            engine
                .rename_snapshot(id, name.clone())
                .map_err(engine_err)?;
            done()
        }
        C::DeleteSnapshot { snapshot } => {
            let id = r::snapshot(engine, snapshot)?;
            engine.delete_snapshot(id).map_err(engine_err)?;
            done()
        }
        C::MoveSnapshot {
            snapshot,
            folder,
            index,
        } => {
            let id = r::snapshot(engine, snapshot)?;
            let folder = folder.as_ref().map(|f| r::folder(engine, f)).transpose()?;
            engine
                .move_snapshot(id, folder, *index)
                .map_err(engine_err)?;
            done()
        }
        C::SetSnapshotFilter { snapshot, filter } => {
            let id = r::snapshot(engine, snapshot)?;
            engine
                .set_snapshot_filter(id, filter.clone())
                .map_err(engine_err)?;
            done()
        }
        C::SetDefaultSnapshotFilter { filter } => {
            engine.set_default_snapshot_filter(filter.clone());
            done()
        }
        C::SetSnapshotOptions { options } => {
            engine.set_snapshot_options(*options);
            done()
        }
        C::SetRecallMode { mode } => {
            engine.set_recall_mode(*mode);
            done()
        }
        C::AddSnapshotFolder { name, snapshot } => {
            let name = name
                .clone()
                .unwrap_or_else(|| format!("Folder {}", engine.snapshot_folders().len() + 1));
            let snapshot = snapshot
                .as_ref()
                .map(|s| r::snapshot(engine, s))
                .transpose()?;
            let folder = engine.add_snapshot_folder(name.clone());
            if let Some(snapshot) = snapshot {
                engine
                    .move_snapshot(snapshot, Some(folder), 0)
                    .map_err(engine_err)?;
            }
            json!({ "folder": folder, "name": name })
        }
        C::RenameSnapshotFolder { folder, name } => {
            let id = r::folder(engine, folder)?;
            engine
                .rename_snapshot_folder(id, name.clone())
                .map_err(engine_err)?;
            done()
        }
        C::SetSnapshotFolderCollapsed { folder, collapsed } => {
            let id = r::folder(engine, folder)?;
            engine
                .set_snapshot_folder_collapsed(id, *collapsed)
                .map_err(engine_err)?;
            done()
        }
        C::RemoveSnapshotFolder { folder } => {
            let id = r::folder(engine, folder)?;
            engine.remove_snapshot_folder(id).map_err(engine_err)?;
            done()
        }
        C::MoveSnapshotFolder { folder, index } => {
            let id = r::folder(engine, folder)?;
            engine
                .move_snapshot_folder(id, *index)
                .map_err(engine_err)?;
            done()
        }

        // --- cues --------------------------------------------------------
        C::GetCueLists {} => view::cue_lists(engine),
        C::GetCueList { list } => {
            let id = match list {
                Some(list) => r::cue_list(engine, list)?,
                None => engine
                    .armed_cue_list()
                    .ok_or("No cue list is armed: name one")?,
            };
            view::cue_list(engine, id)
        }
        C::AddCueList { name } => {
            let name = name
                .clone()
                .unwrap_or_else(|| format!("List {}", engine.cue_lists().len() + 1));
            let id = engine.add_cue_list(name.clone());
            json!({ "list": id, "name": name })
        }
        C::RenameCueList { list, name } => {
            let id = r::cue_list(engine, list)?;
            engine
                .rename_cue_list(id, name.clone())
                .map_err(engine_err)?;
            done()
        }
        C::SetCueListNumber { list, number } => {
            let id = r::cue_list(engine, list)?;
            engine
                .set_cue_list_number(id, *number)
                .map_err(engine_err)?;
            done()
        }
        C::RemoveCueList { list } => {
            let id = r::cue_list(engine, list)?;
            engine.remove_cue_list(id).map_err(engine_err)?;
            done()
        }
        C::MoveCueList { list, index } => {
            let id = r::cue_list(engine, list)?;
            engine.move_cue_list(id, *index).map_err(engine_err)?;
            done()
        }
        C::ArmCueList { list } => {
            let id = r::cue_list(engine, list)?;
            engine.arm_cue_list(id).map_err(engine_err)?;
            done()
        }
        C::SetTriggersWhenArmed { list, on } => {
            let id = r::cue_list(engine, list)?;
            engine
                .set_triggers_when_armed(id, *on)
                .map_err(engine_err)?;
            done()
        }
        C::AddCue {
            list,
            parent,
            index,
            cue,
        } => {
            let mut cue = cue_from_json(cue)?;
            let list = match list {
                Some(list) => r::cue_list(engine, list)?,
                None => list_for_new_cue(engine),
            };
            let parent = parent
                .as_ref()
                .map(|p| r::cue_in(engine, Some(list), p))
                .transpose()?;
            if parent.is_none() && !cue.action.is_group() {
                // Each step of a list is a group: the cue goes in one of its
                // own, which takes its number, name and trigger.
                let mut group = Cue::new(
                    CueId(0),
                    std::mem::take(&mut cue.name),
                    CueAction::Group {
                        mode: GroupMode::FireAll,
                        cues: Vec::new(),
                    },
                );
                group.number = std::mem::take(&mut cue.number);
                group.osc_trigger = cue.osc_trigger.take();
                let group = engine
                    .add_cue(list, None, *index, group)
                    .map_err(engine_err)?;
                let id = engine
                    .add_cue(list, Some(group), None, cue)
                    .map_err(engine_err)?;
                json!({ "group": group, "cue": id, "list": list })
            } else {
                let id = engine
                    .add_cue(list, parent, *index, cue)
                    .map_err(engine_err)?;
                json!({ "cue": id, "list": list })
            }
        }
        C::AddSnapshotCue { snapshot, name } => {
            let snapshot = match snapshot {
                Some(snapshot) => Some(r::snapshot(engine, snapshot)?),
                None => engine.last_recalled_snapshot(),
            };
            let name = name.clone().unwrap_or_else(|| {
                snapshot
                    .and_then(|id| engine.snapshot(id))
                    .map_or_else(String::new, |s| s.name.clone())
            });
            let cue = engine.add_snapshot_cue(name, snapshot);
            json!({ "cue": cue })
        }
        C::UpdateCue { cue, changes } => {
            let id = r::cue_in(engine, None, cue)?;
            let current = engine
                .cue(id)
                .map(|(_, c)| c.clone())
                .ok_or("That cue is gone")?;
            let (new, notes) = changed(&current, changes, "cue")?;
            engine.update_cue(new).map_err(engine_err)?;
            let now = engine.cue(id).map(|(_, c)| c.clone());
            with_notes(json!({ "cue": now }), notes)
        }
        C::RemoveCue { cue } => {
            let id = r::cue_in(engine, None, cue)?;
            engine.remove_cue(id).map_err(engine_err)?;
            done()
        }
        C::MoveCue {
            cue,
            list,
            parent,
            index,
        } => {
            let id = r::cue_in(engine, None, cue)?;
            let list = match list {
                Some(list) => r::cue_list(engine, list)?,
                None => engine.cue(id).map(|(l, _)| l).ok_or("That cue is gone")?,
            };
            let parent = parent
                .as_ref()
                .map(|p| r::cue_in(engine, Some(list), p))
                .transpose()?;
            engine
                .move_cue(id, list, parent, *index)
                .map_err(engine_err)?;
            done()
        }
        C::CopyCue {
            cue,
            list,
            parent,
            index,
        } => {
            let id = r::cue_in(engine, None, cue)?;
            let list = match list {
                Some(list) => r::cue_list(engine, list)?,
                None => engine.cue(id).map(|(l, _)| l).ok_or("That cue is gone")?,
            };
            let parent = parent
                .as_ref()
                .map(|p| r::cue_in(engine, Some(list), p))
                .transpose()?;
            let index = match index {
                Some(index) => *index,
                None => match parent {
                    Some(parent) => engine
                        .cue(parent)
                        .and_then(|(_, c)| match &c.action {
                            CueAction::Group { cues, .. } => Some(cues.len()),
                            _ => None,
                        })
                        .ok_or("The parent is not a group")?,
                    None => engine.cue_list(list).map_or(0, |l| l.cues.len()),
                },
            };
            let copy = engine
                .copy_cue(id, list, parent, index)
                .map_err(engine_err)?;
            json!({ "cue": copy })
        }
        C::Go {} => {
            engine.go().map_err(engine_err)?;
            view::cue_position(engine)
        }
        C::GoBack {} => {
            engine.go_back().map_err(engine_err)?;
            view::cue_position(engine)
        }
        C::FireCue { cue } => {
            let id = r::cue_in(engine, None, cue)?;
            engine.fire_cue(id).map_err(engine_err)?;
            view::cue_position(engine)
        }
        C::SetNextCue { cue } => {
            let id = r::cue_in(engine, None, cue)?;
            engine.set_next_cue(id).map_err(engine_err)?;
            view::cue_position(engine)
        }
        C::StepCue { by } => {
            engine.step_cue(*by);
            view::cue_position(engine)
        }
        C::GoToTop {} => {
            engine.go_to_top();
            view::cue_position(engine)
        }
        C::StopAllCues {} => {
            engine.stop_all_cues();
            done()
        }

        // --- transport ---------------------------------------------------
        C::GetTransport {} => view::transport(engine),
        C::SetTempo { bpm } => {
            if !bpm.is_finite() || *bpm <= 0.0 {
                return Err("bpm is a tempo above 0".into());
            }
            engine.set_tempo(*bpm);
            view::transport(engine)
        }
        C::TapTempo {} => {
            engine.tap_tempo();
            view::transport(engine)
        }
        C::Play {} => {
            engine.play();
            view::transport(engine)
        }
        C::StopTransport {} => {
            engine.stop_transport();
            view::transport(engine)
        }
        C::ToggleTransport {} => {
            engine.toggle_transport();
            view::transport(engine)
        }
        C::ReturnToZero {} => {
            engine.return_to_zero();
            view::transport(engine)
        }
        C::Seek { beats } => {
            if !beats.is_finite() || *beats < 0.0 {
                return Err("beats is a position of 0 or more".into());
            }
            engine.seek(*beats);
            view::transport(engine)
        }
        C::SetTimeSignature { num, den } => {
            engine.set_time_signature(crate::transport::TimeSignature {
                num: *num,
                den: *den,
            });
            view::transport(engine)
        }
        C::SetMidiClock {
            source,
            sync,
            offset_ms,
            averaging,
            ignore_transport,
        } => {
            let mut settings = engine.midi_clock().clone();
            if let Some(source) = source {
                settings.source = Some(source.clone()).filter(|s| !s.is_empty());
            }
            if let Some(sync) = sync {
                settings.sync = *sync;
            }
            if let Some(offset) = offset_ms {
                settings.offset_ms = *offset;
            }
            if let Some(averaging) = averaging {
                settings.averaging = *averaging;
            }
            if let Some(ignore) = ignore_transport {
                settings.ignore_transport = *ignore;
            }
            engine.set_midi_clock(settings);
            view::transport(engine)
        }
        C::SetTapSettings { average, wait } => {
            let mut settings = engine.tap_settings();
            if let Some(average) = average {
                settings.average = *average;
            }
            if let Some(wait) = wait {
                settings.wait = *wait;
            }
            engine.set_tap_settings(settings);
            view::transport(engine)
        }

        // --- MIDI --------------------------------------------------------
        C::GetMidi {} => view::midi(engine),
        C::ListMidiPorts {} => host.midi_ports()?,
        C::AddMidiRoute { from, to } => {
            let id = engine
                .add_midi_route(from.clone(), to.clone())
                .map_err(engine_err)?;
            json!({ "route": id })
        }
        C::UpdateMidiRoute { route, changes } => {
            let id = MidiRouteId(*route);
            let current = engine
                .midi_route(id)
                .cloned()
                .ok_or_else(|| format!("There is no MIDI route {route}"))?;
            let (new, notes): (MidiRoute, _) = changed(&current, changes, "MIDI route")?;
            engine.update_midi_route(new).map_err(engine_err)?;
            with_notes(json!({ "route": engine.midi_route(id) }), notes)
        }
        C::SetMidiRouteEnabled { route, on } => {
            engine
                .set_midi_route_enabled(MidiRouteId(*route), *on)
                .map_err(engine_err)?;
            done()
        }
        C::RemoveMidiRoute { route } => {
            engine
                .remove_midi_route(MidiRouteId(*route))
                .map_err(engine_err)?;
            done()
        }
        C::MoveMidiRoute { route, index } => {
            engine
                .move_midi_route(MidiRouteId(*route), *index)
                .map_err(engine_err)?;
            done()
        }
        C::LearnKey { route, end } => {
            let id = MidiRouteId(*route);
            if engine.midi_route(id).is_none() {
                return Err(format!("There is no MIDI route {route}"));
            }
            host.ui(
                engine,
                Ui::LearnKey {
                    route: id,
                    end: *end,
                },
            )?
        }
        C::SendMidi { data, port } => {
            let messages = parse_midi(data)?;
            let port = port.clone().unwrap_or_else(|| "Agent".to_string());
            let input = engine.midi_input().port(&port);
            for message in &messages {
                if crate::midi::is_transport_message(message) {
                    engine.handle_midi_realtime(&port, message, ms_now());
                    continue;
                }
                // To the plugins, the way an input's own callback does; and
                // to the controls and mappings, the way the app does.
                input.send(message);
                engine.handle_midi_from(&port, message);
            }
            json!({ "sent": messages.len(), "port": port })
        }
        C::StopAllNotes {} => {
            engine.stop_all_notes();
            done()
        }
        C::SetMidiPortLabel { port, label } => {
            engine.set_midi_port_label(port, label);
            done()
        }
        C::MoveMidiPort { from, to } => {
            let moved = engine.move_midi_port(from, to);
            if moved == 0 {
                return Err(format!("No route could move from {from} to {to}"));
            }
            json!({ "moved": moved })
        }
        C::MidiLearn { target } => {
            r::target(engine, target)?;
            engine.start_midi_learn(*target);
            message("Waiting for a MIDI control message")
        }
        C::CancelMidiLearn {} => {
            engine.cancel_midi_learn();
            done()
        }
        C::SetMapping { trigger, target } => {
            r::target(engine, target)?;
            engine.set_mapping(*trigger, *target);
            done()
        }
        C::UpdateMapping { target, changes } => {
            let current = engine
                .mappings()
                .iter()
                .find(|m| m.target == *target)
                .copied()
                .ok_or_else(|| "Nothing is learned to that; set_mapping makes one".to_string())?;
            let (new, notes): (view::Mapping, _) =
                changed(&view::Mapping::from(current), changes, "mapping")?;
            let new = crate::midi::MidiMapping::from(new);
            if new.target != *target {
                r::target(engine, &new.target)?;
            }
            engine.update_mapping(*target, new).map_err(engine_err)?;
            with_notes(done(), notes)
        }
        C::RemoveMapping { target } => {
            engine.remove_mapping(*target);
            done()
        }

        // --- controllers -------------------------------------------------
        C::GetControllers {} => view::controllers(engine),
        C::AddController { kind, name } => {
            let name = name
                .clone()
                .unwrap_or_else(|| format!("{} {}", kind.label(), engine.controllers().len() + 1));
            let id = engine.add_controller(name.clone(), kind.clone());
            json!({ "controller": id, "name": name })
        }
        C::UpdateController {
            controller,
            changes,
        } => {
            let id = r::controller(engine, controller)?;
            let current = engine
                .controller(id)
                .cloned()
                .ok_or("That controller is gone")?;
            let (new, notes): (Controller, _) = changed(&current, changes, "controller")?;
            engine.update_controller(new).map_err(engine_err)?;
            with_notes(json!({ "controller": engine.controller(id) }), notes)
        }
        C::RemoveController { controller } => {
            let id = r::controller(engine, controller)?;
            engine.remove_controller(id);
            done()
        }
        C::LoadController { path } => {
            let json =
                std::fs::read_to_string(path).map_err(|e| format!("Could not read {path}: {e}"))?;
            let controller =
                Controller::from_json(&json).map_err(|e| format!("Not a controller: {e}"))?;
            let id = engine.import_controller(controller);
            json!({ "controller": id })
        }
        C::SaveController { controller, path } => {
            let id = r::controller(engine, controller)?;
            let controller = engine.controller(id).ok_or("That controller is gone")?;
            let json = controller.to_json().map_err(|e| e.to_string())?;
            std::fs::write(path, json)
                .map_err(|e| format!("Could not save the controller: {e}"))?;
            json!({ "path": path })
        }
        C::AddControl {
            controller,
            kind,
            name,
            learn,
        } => {
            let id = r::controller(engine, controller)?;
            let control = engine.add_control(id, *kind).map_err(engine_err)?;
            if let Some(name) = name {
                let mut updated = engine
                    .controller(id)
                    .cloned()
                    .ok_or("That controller is gone")?;
                if let Some(c) = updated.controls.iter_mut().find(|c| c.id == control) {
                    c.name = name.clone();
                }
                engine.update_controller(updated).map_err(engine_err)?;
            }
            if *learn == Some(true) {
                engine.learn_control(Some(control));
            }
            json!({ "control": control })
        }
        C::LearnControl { control } => {
            let control = control
                .as_ref()
                .map(|c| r::control(engine, c))
                .transpose()?;
            engine.learn_control(control);
            match control {
                Some(_) => message("Waiting for the control to be moved on the hardware"),
                None => done(),
            }
        }
        C::AddControllerMap { name } => {
            let name = name
                .clone()
                .unwrap_or_else(|| format!("Map {}", engine.controller_maps().len() + 1));
            let id = engine.add_controller_map(name.clone());
            engine.activate_controller_map(Some(id));
            json!({ "map": id, "name": name })
        }
        C::DuplicateControllerMap { map } => {
            let id = r::map(engine, map)?;
            let copy = engine.duplicate_controller_map(id).map_err(engine_err)?;
            engine.activate_controller_map(Some(copy));
            json!({ "map": copy })
        }
        C::RenameControllerMap { map, name } => {
            let id = r::map(engine, map)?;
            engine
                .rename_controller_map(id, name.clone())
                .map_err(engine_err)?;
            done()
        }
        C::RemoveControllerMap { map } => {
            let id = r::map(engine, map)?;
            engine.remove_controller_map(id);
            done()
        }
        C::ActivateControllerMap { map } => {
            let id = map.as_ref().map(|m| r::map(engine, m)).transpose()?;
            engine.activate_controller_map(id);
            done()
        }
        C::AssignControl {
            map,
            control,
            target,
        } => {
            let map = match map {
                Some(map) => r::map(engine, map)?,
                None => engine
                    .active_controller_map()
                    .ok_or("No controller map is active: add_controller_map first, or name one")?,
            };
            let control = r::control(engine, control)?;
            r::target(engine, target)?;
            engine
                .assign_control(map, control, *target)
                .map_err(engine_err)?;
            done()
        }
        C::UpdateAssignment {
            map,
            index,
            changes,
        } => {
            let id = r::map(engine, map)?;
            let current = engine
                .controller_maps()
                .iter()
                .find(|m| m.id == id)
                .and_then(|m| m.assignments.get(*index))
                .cloned()
                .ok_or_else(|| format!("The map has no assignment {index}"))?;
            let (new, notes): (Assignment, _) = changed(&current, changes, "assignment")?;
            engine
                .update_assignment(id, *index, new)
                .map_err(engine_err)?;
            with_notes(done(), notes)
        }
        C::RemoveAssignment { map, index } => {
            let id = r::map(engine, map)?;
            engine.remove_assignment(id, *index).map_err(engine_err)?;
            done()
        }
        C::CopyAssignment { map, index } => {
            let id = r::map(engine, map)?;
            let more = engine
                .copy_assignment_to_same_kind(id, *index)
                .map_err(engine_err)?;
            json!({ "added": more })
        }
        C::SetTouchTurn { control } => {
            let control = control
                .as_ref()
                .map(|c| r::control(engine, c))
                .transpose()?;
            engine.set_touch_and_turn(control);
            done()
        }
        C::SetQuickAssign { on } => {
            engine.set_quick_assign(*on);
            done()
        }

        // --- OSC ---------------------------------------------------------
        C::GetOsc {} => serde_json::to_value(engine.osc_settings()).map_err(|e| e.to_string())?,
        C::SetOsc {
            enabled,
            input_port,
            output_port,
        } => {
            let current = engine.osc_settings().clone();
            engine.set_osc_settings(
                enabled.unwrap_or(current.enabled),
                input_port.unwrap_or(current.input_port),
                output_port.unwrap_or(current.output_port),
            );
            serde_json::to_value(engine.osc_settings()).map_err(|e| e.to_string())?
        }
        C::AddOscDestination {
            name,
            host: to,
            port,
        } => {
            let name = name.clone().unwrap_or_else(|| {
                format!(
                    "Destination {}",
                    engine.osc_settings().destinations.len() + 1
                )
            });
            let id = engine.add_osc_destination(
                name.clone(),
                to.clone().unwrap_or_else(|| "127.0.0.1".to_string()),
                port.unwrap_or(53000),
            );
            json!({ "destination": id, "name": name })
        }
        C::UpdateOscDestination {
            destination,
            changes,
        } => {
            let id = r::osc_destination(engine, destination)?;
            let current = engine
                .osc_settings()
                .destinations
                .iter()
                .find(|d| d.id == id)
                .cloned()
                .ok_or("That destination is gone")?;
            let (new, notes): (OscDestination, _) = changed(&current, changes, "OSC destination")?;
            engine.update_osc_destination(new.clone());
            with_notes(json!({ "destination": new }), notes)
        }
        C::RemoveOscDestination { destination } => {
            let id = r::osc_destination(engine, destination)?;
            engine.remove_osc_destination(id);
            done()
        }

        // --- audio and the program ---------------------------------------
        C::ListAudioDevices {} => host.audio_devices()?,
        C::SetAudio {
            input,
            output,
            sample_rate,
            buffer_size,
            threads,
        } => host.set_audio(
            engine,
            AudioRequest {
                input: input.clone(),
                output: output.clone(),
                sample_rate: *sample_rate,
                buffer_size: *buffer_size,
                threads: *threads,
            },
        )?,
        C::RescanPlugins {} => message(host.rescan_plugins()?),
        C::ClearLoadHistory {} => {
            engine.clear_load_history();
            done()
        }
        C::ExportLoadHistory { path } => {
            message(host.export_load_history(engine, Path::new(path))?)
        }
        C::ResetDropouts {} => {
            host.reset_dropouts()?;
            done()
        }
        C::ShowLog { reveal } => {
            let path = host.log_file();
            if *reveal == Some(true) {
                host.ui(engine, Ui::RevealLog)?;
            }
            json!({ "path": path })
        }
        C::ShowWindow {
            window,
            show,
            slot,
            cue,
        } => {
            let slot = slot.as_ref().map(|s| r::slot(engine, s)).transpose()?;
            let cue = cue
                .as_ref()
                .map(|c| r::cue_in(engine, None, c))
                .transpose()?;
            host.ui(
                engine,
                Ui::ShowWindow {
                    window: *window,
                    show: show.unwrap_or(true),
                    slot,
                    cue,
                },
            )?
        }
        C::Select { chain, slot } => {
            let chain = chain.as_ref().map(|c| r::chain(engine, c)).transpose()?;
            let slot = slot.as_ref().map(|s| r::slot(engine, s)).transpose()?;
            host.ui(engine, Ui::Select { chain, slot })?
        }
        C::Screenshot { path } => {
            host.ui(engine, Ui::Screenshot(path.as_ref().map(PathBuf::from)))?
        }
        C::Quit { discard_changes } => {
            check_unsaved(engine, *discard_changes)?;
            host.ui(engine, Ui::Quit)?
        }

        // --- about the commands ------------------------------------------
        C::ListCommands { name, group } => {
            let commands: Vec<CommandInfo> = catalogue()
                .into_iter()
                .filter(|c| name.as_deref().is_none_or(|n| c.name == n))
                .filter(|c| group.as_deref().is_none_or(|g| c.group == g))
                .collect();
            if commands.is_empty() {
                return Err("No command matches".into());
            }
            if name.is_some() {
                serde_json::to_value(&commands[0]).map_err(|e| e.to_string())?
            } else {
                json!(commands
                    .iter()
                    .map(|c| json!({
                        "name": c.name,
                        "group": c.group,
                        "doc": c.doc,
                        "args": c.args.iter().map(|a| if a.required {
                            a.name.to_string()
                        } else {
                            format!("{}?", a.name)
                        }).collect::<Vec<_>>(),
                    }))
                    .collect::<Vec<_>>())
            }
        }
        C::Batch {
            commands,
            keep_going,
        } => {
            let mut results = Vec::new();
            let mut failed = None;
            for (index, value) in commands.iter().enumerate() {
                match run_json(engine, host, value.clone()) {
                    Ok(result) => results.push(json!({ "ok": true, "result": result })),
                    Err(error) => {
                        results.push(json!({ "ok": false, "error": error }));
                        failed.get_or_insert(index);
                        if *keep_going != Some(true) {
                            break;
                        }
                    }
                }
            }
            let mut reply = json!({ "results": results });
            if let Some(index) = failed {
                reply["error"] = json!(format!(
                    "Command {index} failed{}",
                    if *keep_going == Some(true) {
                        ""
                    } else {
                        "; the ones after it were not run"
                    }
                ));
            }
            reply
        }
    })
}

#[cfg(test)]
mod tests;
