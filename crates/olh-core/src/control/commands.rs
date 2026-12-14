//! Every command, with what it does and what it takes. The list makes the
//! [`Command`] enum, and the [`catalogue`] that describes it to agents
//! (MCP tools, `olh commands`), so the two cannot drift apart.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::schema::Arg;
use super::{KeyEnd, Ref, SidechainFrom, Window};
use crate::controllers::{ControlKind, ControllerKind};
use crate::midi::{ControlTarget, MidiTrigger};
use crate::midi_route::{MidiDest, MidiSource};
use crate::session::{Dest, RecallMode, Source};
use crate::snapshots::{SnapshotFilter, SnapshotOptions};

/// A command, described for an agent.
#[derive(Clone, Debug, Serialize)]
pub struct CommandInfo {
    pub name: &'static str,
    /// The part of the program it belongs to: `chains`, `cues`, …
    pub group: &'static str,
    /// It only reads: it changes nothing.
    pub reads: bool,
    pub doc: String,
    pub args: Vec<ArgInfo>,
}

/// An argument of a command.
#[derive(Clone, Debug, Serialize)]
pub struct ArgInfo {
    pub name: &'static str,
    pub doc: String,
    pub schema: Value,
    pub required: bool,
}

impl CommandInfo {
    /// The JSON Schema of the command's arguments, as an MCP tool's input.
    pub fn input_schema(&self) -> Value {
        let mut properties = serde_json::Map::new();
        let mut required = Vec::new();
        for arg in &self.args {
            let mut schema = arg.schema.clone();
            let about = match schema.get("description").and_then(Value::as_str) {
                Some(more) => format!("{} {more}", arg.doc),
                None => arg.doc.clone(),
            };
            schema["description"] = Value::String(about);
            properties.insert(arg.name.to_string(), schema);
            if arg.required {
                required.push(Value::String(arg.name.to_string()));
            }
        }
        serde_json::json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        })
    }
}

/// Doc comment lines as one paragraph.
fn lines(lines: &[&str]) -> String {
    lines
        .iter()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

macro_rules! reads {
    (read) => {
        true
    };
    (write) => {
        false
    };
}

macro_rules! commands {
    ($(
        $(#[doc = $doc:literal])+
        [$group:literal, $kind:ident] $name:ident => $variant:ident {
            $(
                $(#[doc = $fdoc:literal])+
                $field:ident : $ty:ty
            ),* $(,)?
        }
    )*) => {
        /// One thing asked of the show, by an agent or a script: the same
        /// things a person does in the app. Written as JSON with its name
        /// under `command`: `{"command": "add_chain", "name": "Vox"}`.
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
        #[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
        pub enum Command {
            $(
                $(#[doc = $doc])+
                $variant { $( $(#[doc = $fdoc])+ $field: $ty ),* },
            )*
        }

        impl Command {
            /// Its name, as JSON writes it.
            pub fn name(&self) -> &'static str {
                match self {
                    $( Command::$variant { .. } => stringify!($name), )*
                }
            }

            /// It only reads: it changes nothing.
            pub fn reads(&self) -> bool {
                match self {
                    $( Command::$variant { .. } => reads!($kind), )*
                }
            }
        }

        /// Every command, described.
        pub fn catalogue() -> Vec<CommandInfo> {
            vec![$(
                CommandInfo {
                    name: stringify!($name),
                    group: $group,
                    reads: reads!($kind),
                    doc: lines(&[$($doc),+]),
                    args: vec![$(
                        ArgInfo {
                            name: stringify!($field),
                            doc: lines(&[$($fdoc),+]),
                            schema: <$ty as Arg>::schema(),
                            required: <$ty as Arg>::REQUIRED,
                        },
                    )*],
                },
            )*]
        }
    };
}

commands! {
    // --- the show ------------------------------------------------------------

    /// The whole show at a glance: its chains with their plugins, the
    /// snapshots, the cue lists, tempo and transport, and the ids the other
    /// commands take. Start here.
    ["show", read] get_show => GetShow {}

    /// How the show is running: audio device, sample rate, buffer, DSP load,
    /// processing time and dropouts.
    ["show", read] get_status => GetStatus {}

    /// Peak levels since they were last read, in dBFS: into and out of each
    /// chain and each of its plugins. Silence is null.
    ["show", read] get_meters => GetMeters {
        /// One chain (id or name); every chain if left out.
        chain: Option<Ref>,
    }

    /// The show exactly as its file would hold it.
    ["show", read] get_session => GetSession {
        /// Include plugins' saved states (large, base64); left out by default.
        include_state: Option<bool>,
    }

    /// Start a new, empty show.
    ["show", write] new_session => NewSession {
        /// Throw away unsaved changes. Without it, a show with unsaved
        /// changes is left alone and the command fails.
        discard_changes: Option<bool>,
    }

    /// Open a show file (`.olh`).
    ["show", write] open_session => OpenSession {
        /// The file's path.
        path: String,
        /// Throw away unsaved changes to the show open now.
        discard_changes: Option<bool>,
    }

    /// Save the show: to its own file, or to `path` (which it then is).
    ["show", write] save_session => SaveSession {
        /// Where to save it; its own file if left out.
        path: Option<String>,
    }

    /// Give the show a name.
    ["show", write] rename_session => RenameSession {
        /// The new name.
        name: String,
    }

    // --- chains --------------------------------------------------------------

    /// One chain in full: its shape, gains, switches, patch, the chains
    /// feeding it, its latency and its plugins.
    ["chains", read] get_chain => GetChain {
        /// The chain: its id or its name.
        chain: Ref,
    }

    /// Add a chain. It starts patched to nothing: set_chain_input and
    /// set_chain_output connect it.
    ["chains", write] add_chain => AddChain {
        /// Its name (default "Chain N").
        name: Option<String>,
        /// Its colour: blue, teal, indigo, violet, pink, sand, sage, slate,
        /// or none (default: the one fewest chains have).
        color: Option<String>,
        /// Channels out: 1 mono, 2 stereo, up to 64 (default 2).
        outputs: Option<usize>,
        /// Channels in: the same as out (the default), or 1 for a mono-in
        /// chain that turns stereo at its stereo point.
        inputs: Option<usize>,
        /// Where it goes among the chains, from 0 (default: the end).
        index: Option<usize>,
    }

    /// Remove a chain and its plugins.
    ["chains", write] remove_chain => RemoveChain {
        /// The chain: its id or its name.
        chain: Ref,
    }

    /// Rename a chain.
    ["chains", write] rename_chain => RenameChain {
        /// The chain: its id or its name.
        chain: Ref,
        /// The new name.
        name: String,
    }

    /// Make a copy of a chain, with its plugins and their settings, right
    /// after it. The copy is muted until it is unmuted.
    ["chains", write] duplicate_chain => DuplicateChain {
        /// The chain: its id or its name.
        chain: Ref,
    }

    /// Move a chain to another place among the chains.
    ["chains", write] move_chain => MoveChain {
        /// The chain: its id or its name.
        chain: Ref,
        /// The place it goes to, from 0.
        index: Option<usize>,
        /// Or: how many places to move it, left (negative) or right.
        by: Option<isize>,
    }

    /// Set any of a chain's gains and switches. Returns the chain as it is
    /// then.
    ["chains", write] set_chain => SetChain {
        /// The chain: its id or its name.
        chain: Ref,
        /// The gain before its plugins, in dB (-60 to +24).
        input_gain_db: Option<f32>,
        /// The gain after its plugins, in dB (-60 to +24).
        output_gain_db: Option<f32>,
        /// Its output muted.
        mute: Option<bool>,
        /// Every plugin of the chain bypassed.
        bypass: Option<bool>,
        /// MIDI to every plugin of the chain muted.
        midi_mute: Option<bool>,
        /// Left alone by snapshot recalls.
        snapshot_safe: Option<bool>,
        /// Its colour on screen: blue, teal, indigo, violet, pink, sand,
        /// sage, slate, or none.
        color: Option<String>,
        /// Kept in view beside the other chains however far they are
        /// scrolled, with its meter, mute and alerts (one chain at a time:
        /// the main output, usually).
        pinned: Option<bool>,
    }

    /// Make a chain this many channels wide, in and out.
    ["chains", write] set_chain_shape => SetChainShape {
        /// The chain: its id or its name.
        chain: Ref,
        /// Channels out.
        outputs: usize,
        /// Channels in: the same as out (the default), or 1 for mono in.
        inputs: Option<usize>,
    }

    /// Where a mono-in chain turns stereo: at this plugin (which takes mono
    /// in and gives stereo out), or at the chain's output.
    ["chains", write] set_stereo_from => SetStereoFrom {
        /// The chain: its id or its name.
        chain: Ref,
        /// The plugin (id or name); its output if left out.
        slot: Option<Ref>,
    }

    /// Patch a chain's inputs to consecutive hardware inputs, or to nothing.
    ["chains", write] set_chain_input => SetChainInput {
        /// The chain: its id or its name.
        chain: Ref,
        /// The first hardware input, counted from 0 (0 is input 1); nothing
        /// if left out.
        first: Option<u32>,
    }

    /// Patch a chain's outputs to consecutive hardware outputs, or to
    /// nothing.
    ["chains", write] set_chain_output => SetChainOutput {
        /// The chain: its id or its name.
        chain: Ref,
        /// The first hardware output, counted from 0 (0 is output 1);
        /// nothing if left out.
        first: Option<u32>,
    }

    /// Feed one chain's input from another chain's output, or stop.
    ["chains", write] set_chain_feed => SetChainFeed {
        /// The chain fed: its id or its name.
        into: Ref,
        /// The chain feeding it: its id or its name.
        from: Ref,
        /// Feed it (true) or stop (false).
        on: bool,
    }

    /// Line up signals that meet after different amounts of plugin
    /// latency, or not.
    ["chains", write] set_latency_compensation => SetLatencyCompensation {
        /// On or off.
        on: bool,
    }

    // --- routing -------------------------------------------------------------

    /// The audio patch: every route, and how each chain's input and output
    /// are patched.
    ["routing", read] get_routes => GetRoutes {}

    /// Connect one channel to another in the patch matrix. Routes into the
    /// same place are summed.
    ["routing", write] add_route => AddRoute {
        /// Where the signal comes from.
        from: Source,
        /// Where it goes.
        to: Dest,
        /// Its gain, in dB (default 0).
        gain_db: Option<f32>,
    }

    /// Disconnect one route of the patch matrix.
    ["routing", write] remove_route => RemoveRoute {
        /// Where the signal comes from.
        from: Source,
        /// Where it goes.
        to: Dest,
    }

    // --- plugins -------------------------------------------------------------

    /// The plugins installed on this computer, to add with add_plugin.
    ["plugins", read] list_plugins => ListPlugins {
        /// Only those whose name, vendor or category contains this.
        filter: Option<String>,
        /// Only this format: au, vst3, clap or builtin.
        format: Option<String>,
        /// Only instruments (true) or only effects (false).
        instruments: Option<bool>,
    }

    /// One plugin in full: its switches, latency, sidechain and plugin
    /// snapshots; with params, its parameters and their values too.
    ["plugins", read] get_plugin => GetPlugin {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
        /// Include its parameters.
        params: Option<bool>,
    }

    /// Add a plugin to a chain. An instrument is given a MIDI route from
    /// every MIDI input, so it plays straight away.
    ["plugins", write] add_plugin => AddPlugin {
        /// The chain: its id or its name.
        chain: Ref,
        /// The plugin: its name (as list_plugins shows it) or its id.
        plugin: String,
        /// Its format, where several have the same name: au, vst3, clap or
        /// builtin (default: Audio Unit first).
        format: Option<String>,
        /// Where it goes in the chain, from 0 (default: the end).
        index: Option<usize>,
    }

    /// Remove a plugin.
    ["plugins", write] remove_plugin => RemovePlugin {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
    }

    /// Move a plugin to a place in a chain (its own or another).
    ["plugins", write] move_plugin => MovePlugin {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
        /// The chain it goes to.
        chain: Ref,
        /// Its place there, from 0.
        index: usize,
    }

    /// Put a copy of a plugin, with its settings, at a place in a chain.
    ["plugins", write] copy_plugin => CopyPlugin {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
        /// The chain the copy goes to.
        chain: Ref,
        /// Its place there, from 0 (default: the end).
        index: Option<usize>,
    }

    /// Set any of a plugin's switches. Returns the plugin as it is then.
    ["plugins", write] set_plugin => SetPlugin {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
        /// Bypassed: its input passes through unprocessed.
        bypass: Option<bool>,
        /// Processing switched off: taken out of the signal path and
        /// stopped, so it uses no CPU; the signal passes on unchanged.
        off: Option<bool>,
        /// Its audio output muted.
        mute: Option<bool>,
        /// MIDI to it muted.
        midi_mute: Option<bool>,
        /// Left alone by snapshot recalls.
        snapshot_safe: Option<bool>,
    }

    /// Give a plugin a name of its own, or go back to the plugin's.
    ["plugins", write] rename_plugin => RenamePlugin {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
        /// The name; the plugin's own if left out.
        name: Option<String>,
    }

    /// Put another plugin in a plugin's place. Its routes, MIDI routes and
    /// cues stay; settings carry over only to a plugin of the same kind.
    ["plugins", write] replace_plugin => ReplacePlugin {
        /// The plugin replaced: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
        /// The new plugin: its name or id, as list_plugins shows it.
        plugin: String,
        /// Its format, where several have the same name.
        format: Option<String>,
    }

    /// Load a plugin again, keeping its settings: the way out when one has
    /// stopped working.
    ["plugins", write] restart_plugin => RestartPlugin {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
    }

    /// Feed a plugin's sidechain (key) input, or nothing.
    ["plugins", write] set_sidechain => SetSidechain {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
        /// What feeds it; nothing if left out.
        source: Option<SidechainFrom>,
    }

    /// Put one plugin's settings on another of the same kind.
    ["plugins", write] copy_plugin_settings => CopyPluginSettings {
        /// The plugin copied from.
        from: Ref,
        /// The plugin copied to.
        to: Ref,
    }

    /// Save a plugin's settings to a file of their own (`.olhplugin`).
    ["plugins", write] save_plugin_settings => SavePluginSettings {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
        /// The file to write.
        path: String,
    }

    /// Load settings saved from a plugin of the same kind.
    ["plugins", write] load_plugin_settings => LoadPluginSettings {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
        /// The `.olhplugin` file.
        path: String,
    }

    /// Let settings, plugin snapshots and presets go onto a plugin of
    /// another kind, or not.
    ["plugins", write] set_settings_across_kinds => SetSettingsAcrossKinds {
        /// Allow it.
        allow: bool,
    }

    /// Open a plugin's own editor window (in the app).
    ["plugins", write] open_editor => OpenEditor {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
    }

    /// Close a plugin's editor window (in the app).
    ["plugins", write] close_editor => CloseEditor {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
    }

    /// Open the window that lists a plugin's parameters as sliders (in the
    /// app).
    ["plugins", write] open_params => OpenParams {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
    }

    /// Take a new picture of a plugin's open editor, for the thumbnail of
    /// its kind in the chains (in the app).
    ["plugins", write] take_thumbnail => TakeThumbnail {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
    }

    /// Forget the thumbnail of a plugin's kind (in the app).
    ["plugins", write] remove_thumbnail => RemoveThumbnail {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
    }

    // --- parameters ----------------------------------------------------------

    /// A plugin's parameters: id, name, unit, group, normalized value (0–1),
    /// the value as the plugin shows it, steps, and whether snapshots recall
    /// it.
    ["parameters", read] get_params => GetParams {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
        /// Only those whose name or group contains this.
        filter: Option<String>,
        /// Include hidden parameters.
        include_hidden: Option<bool>,
    }

    /// One parameter's value, normalized and as the plugin shows it.
    ["parameters", read] get_param => GetParam {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
        /// The parameter: its id or its name.
        param: Ref,
    }

    /// What a plugin shows for a value of a parameter, without setting it.
    ["parameters", read] param_text => ParamText {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
        /// The parameter: its id or its name.
        param: Ref,
        /// The normalized value, 0–1.
        value: f64,
    }

    /// Set a parameter: to a normalized value, or to a value as the plugin
    /// shows it ("-6 dB", "2.5 s", "On", "Hall"), found by asking the
    /// plugin. Returns the value it got.
    ["parameters", write] set_param => SetParam {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
        /// The parameter: its id or its name.
        param: Ref,
        /// The normalized value, 0–1.
        value: Option<f64>,
        /// Or: the value as the plugin shows it.
        text: Option<String>,
    }

    // --- presets -------------------------------------------------------------

    /// A plugin's presets: its factory presets, and preset files on disk.
    ["presets", read] list_presets => ListPresets {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
    }

    /// Load a preset onto a plugin: a factory preset by name or number, or
    /// a preset file (by its name in list_presets, or its path).
    ["presets", write] load_preset => LoadPreset {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
        /// A factory preset's or preset file's name.
        name: Option<String>,
        /// Or: a factory preset's number, from 0.
        index: Option<usize>,
        /// Or: a preset file's path.
        path: Option<String>,
    }

    /// Save a plugin's settings as a preset file of its format, where the
    /// plugin's other presets are.
    ["presets", write] save_preset => SavePreset {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
        /// The preset's name.
        name: String,
    }

    // --- plugin snapshots ----------------------------------------------------

    /// Store a plugin's settings now as one of its own snapshots.
    ["plugin_snapshots", write] add_plugin_snapshot => AddPluginSnapshot {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
        /// Its name (default "Snapshot N").
        name: Option<String>,
    }

    /// Store a plugin's settings now in one of its snapshots.
    ["plugin_snapshots", write] update_plugin_snapshot => UpdatePluginSnapshot {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
        /// The plugin snapshot: its id or its name.
        snapshot: Ref,
    }

    /// Recall one of a plugin's snapshots.
    ["plugin_snapshots", write] recall_plugin_snapshot => RecallPluginSnapshot {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
        /// The plugin snapshot: its id or its name.
        snapshot: Ref,
    }

    /// Rename one of a plugin's snapshots.
    ["plugin_snapshots", write] rename_plugin_snapshot => RenamePluginSnapshot {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
        /// The plugin snapshot: its id or its name.
        snapshot: Ref,
        /// The new name.
        name: String,
    }

    /// Delete one of a plugin's snapshots.
    ["plugin_snapshots", write] delete_plugin_snapshot => DeletePluginSnapshot {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
        /// The plugin snapshot: its id or its name.
        snapshot: Ref,
    }

    /// Move one of a plugin's snapshots to another place in its list.
    ["plugin_snapshots", write] move_plugin_snapshot => MovePluginSnapshot {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
        /// The plugin snapshot: its id or its name.
        snapshot: Ref,
        /// Its new place, from 0.
        index: usize,
    }

    /// Add a cue recalling one of a plugin's snapshots to the armed cue
    /// list.
    ["plugin_snapshots", write] add_plugin_snapshot_cue => AddPluginSnapshotCue {
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Ref,
        /// The plugin snapshot: its id or its name.
        snapshot: Ref,
        /// The cue's name (default "Plugin: Snapshot").
        name: Option<String>,
    }

    // --- snapshots -----------------------------------------------------------

    /// The snapshots in their order, with their folders and filters, the
    /// one recalled last, and how recalls work.
    ["snapshots", read] get_snapshots => GetSnapshots {}

    /// Everything one snapshot stores.
    ["snapshots", read] get_snapshot => GetSnapshot {
        /// The snapshot: its id or its name.
        snapshot: Ref,
        /// Include plugins' saved states (large, base64).
        include_state: Option<bool>,
    }

    /// Store everything set now as a new snapshot.
    ["snapshots", write] capture_snapshot => CaptureSnapshot {
        /// Its name (default "Snapshot N").
        name: Option<String>,
    }

    /// Store everything set now in a snapshot.
    ["snapshots", write] update_snapshot => UpdateSnapshot {
        /// The snapshot (id or name); the one recalled last if left out.
        snapshot: Option<Ref>,
    }

    /// Recall a snapshot.
    ["snapshots", write] recall_snapshot => RecallSnapshot {
        /// The snapshot: its id or its name.
        snapshot: Ref,
    }

    /// Recall the snapshot after the one recalled last.
    ["snapshots", write] recall_next_snapshot => RecallNextSnapshot {}

    /// Recall the snapshot before the one recalled last.
    ["snapshots", write] recall_previous_snapshot => RecallPreviousSnapshot {}

    /// Rename a snapshot.
    ["snapshots", write] rename_snapshot => RenameSnapshot {
        /// The snapshot: its id or its name.
        snapshot: Ref,
        /// The new name.
        name: String,
    }

    /// Delete a snapshot. Cues that recall it then recall nothing.
    ["snapshots", write] delete_snapshot => DeleteSnapshot {
        /// The snapshot: its id or its name.
        snapshot: Ref,
    }

    /// Move a snapshot to a place in the list, or in a folder.
    ["snapshots", write] move_snapshot => MoveSnapshot {
        /// The snapshot: its id or its name.
        snapshot: Ref,
        /// The folder (id or name); outside folders if left out.
        folder: Option<Ref>,
        /// Its place among the lines of the folder or the list, from 0.
        index: usize,
    }

    /// Set what a snapshot's recall leaves alone.
    ["snapshots", write] set_snapshot_filter => SetSnapshotFilter {
        /// The snapshot: its id or its name.
        snapshot: Ref,
        /// The filter.
        filter: SnapshotFilter,
    }

    /// Set the filter new snapshots start with.
    ["snapshots", write] set_default_snapshot_filter => SetDefaultSnapshotFilter {
        /// The filter.
        filter: SnapshotFilter,
    }

    /// Set what snapshots do with plugins added after they were taken.
    ["snapshots", write] set_snapshot_options => SetSnapshotOptions {
        /// The options.
        options: SnapshotOptions,
    }

    /// Recall plugins by their parameters (fast, glitch-free, can fade) or
    /// by their complete state (covers everything, may interrupt audio).
    ["snapshots", write] set_recall_mode => SetRecallMode {
        /// parameters or full_state.
        mode: RecallMode,
    }

    /// Add a snapshot folder; with a snapshot, that snapshot goes into it.
    ["snapshots", write] add_snapshot_folder => AddSnapshotFolder {
        /// Its name (default "Folder N").
        name: Option<String>,
        /// A snapshot to put in it (id or name).
        snapshot: Option<Ref>,
    }

    /// Rename a snapshot folder.
    ["snapshots", write] rename_snapshot_folder => RenameSnapshotFolder {
        /// The folder: its id or its name.
        folder: Ref,
        /// The new name.
        name: String,
    }

    /// Show a snapshot folder closed or open.
    ["snapshots", write] set_snapshot_folder_collapsed => SetSnapshotFolderCollapsed {
        /// The folder: its id or its name.
        folder: Ref,
        /// Closed.
        collapsed: bool,
    }

    /// Remove a snapshot folder; its snapshots stay, outside folders.
    ["snapshots", write] remove_snapshot_folder => RemoveSnapshotFolder {
        /// The folder: its id or its name.
        folder: Ref,
    }

    /// Move a snapshot folder to another place in the list.
    ["snapshots", write] move_snapshot_folder => MoveSnapshotFolder {
        /// The folder: its id or its name.
        folder: Ref,
        /// Its place among the lines of the list, from 0.
        index: usize,
    }

    // --- cues ----------------------------------------------------------------

    /// Every cue list with its cues, which is armed, and for each what GO
    /// fires next and what fired last.
    ["cues", read] get_cue_lists => GetCueLists {}

    /// One cue list with its cues.
    ["cues", read] get_cue_list => GetCueList {
        /// The list (id or name); the armed list if left out.
        list: Option<Ref>,
    }

    /// Add a cue list.
    ["cues", write] add_cue_list => AddCueList {
        /// Its name (default "List N").
        name: Option<String>,
    }

    /// Rename a cue list.
    ["cues", write] rename_cue_list => RenameCueList {
        /// The list: its id or its name.
        list: Ref,
        /// The new name.
        name: String,
    }

    /// Give a cue list its number, for OSC and MIDI Show Control.
    ["cues", write] set_cue_list_number => SetCueListNumber {
        /// The list: its id or its name.
        list: Ref,
        /// The number.
        number: u32,
    }

    /// Remove a cue list and its cues.
    ["cues", write] remove_cue_list => RemoveCueList {
        /// The list: its id or its name.
        list: Ref,
    }

    /// Move a cue list to another place among the lists.
    ["cues", write] move_cue_list => MoveCueList {
        /// The list: its id or its name.
        list: Ref,
        /// Its place, from 0.
        index: usize,
    }

    /// Arm a cue list: the one GO, Back and the cue controls act on.
    ["cues", write] arm_cue_list => ArmCueList {
        /// The list: its id or its name.
        list: Ref,
    }

    /// Let a list's cues fire from their own MIDI and OSC triggers only
    /// while it is armed, or always.
    ["cues", write] set_triggers_when_armed => SetTriggersWhenArmed {
        /// The list: its id or its name.
        list: Ref,
        /// Only while armed.
        on: bool,
    }

    /// Add a cue. `cue` is a cue as get_cue_list shows one, without its id:
    /// {"type": "gain", "chain": 3, "output_gain_db": -6, "fade": 2}. Its
    /// types: group, snapshot, gain, plugin_snapshot, state, midi_mute,
    /// midi_routes, tempo, audio_route, controller_map, send_osc, send_midi,
    /// note; every cue also takes number, name, pre_wait, fade, post_wait and
    /// osc_trigger. At the top of a list, a cue that is not a group is put in
    /// a group of its own: each step of a list is a group.
    ["cues", write] add_cue => AddCue {
        /// The list (id or name); the armed list if left out.
        list: Option<Ref>,
        /// The group it goes into (id, or number or name); the top of the
        /// list if left out.
        parent: Option<Ref>,
        /// Its place there, from 0 (default: the end).
        index: Option<usize>,
        /// The cue.
        cue: Value,
    }

    /// Add a cue recalling a snapshot to the end of the armed list.
    ["cues", write] add_snapshot_cue => AddSnapshotCue {
        /// The snapshot (id or name); the one recalled last if left out.
        snapshot: Option<Ref>,
        /// The cue's name (default: the snapshot's).
        name: Option<String>,
    }

    /// Change a cue: `changes` holds the fields to set, as get_cue_list
    /// shows them ({"fade": 2, "output_gain_db": -3}). A group's cues are
    /// under "cues".
    ["cues", write] update_cue => UpdateCue {
        /// The cue: its id, or its number or name.
        cue: Ref,
        /// The fields to set.
        changes: Value,
    }

    /// Remove a cue, and the cues in it.
    ["cues", write] remove_cue => RemoveCue {
        /// The cue: its id, or its number or name.
        cue: Ref,
    }

    /// Move a cue to a place in a list or a group.
    ["cues", write] move_cue => MoveCue {
        /// The cue: its id, or its number or name.
        cue: Ref,
        /// The list it goes to (id or name); its own if left out.
        list: Option<Ref>,
        /// The group it goes into; the top of the list if left out.
        parent: Option<Ref>,
        /// Its place there, from 0.
        index: usize,
    }

    /// Put a copy of a cue at a place in a list or a group.
    ["cues", write] copy_cue => CopyCue {
        /// The cue: its id, or its number or name.
        cue: Ref,
        /// The list the copy goes to (id or name); the cue's own if left out.
        list: Option<Ref>,
        /// The group it goes into; the top of the list if left out.
        parent: Option<Ref>,
        /// Its place there, from 0 (default: the end).
        index: Option<usize>,
    }

    /// GO: fire the armed list's next step.
    ["cues", write] go => Go {}

    /// Back: fire the step before the one fired last.
    ["cues", write] go_back => GoBack {}

    /// Fire one cue.
    ["cues", write] fire_cue => FireCue {
        /// The cue: its id, or its number or name.
        cue: Ref,
    }

    /// Make a step the one GO fires next, without firing.
    ["cues", write] set_next_cue => SetNextCue {
        /// The cue: its id, or its number or name.
        cue: Ref,
    }

    /// Move what GO fires next by steps, without firing.
    ["cues", write] step_cue => StepCue {
        /// Steps: negative goes up the list.
        by: isize,
    }

    /// GO fires the first step next.
    ["cues", write] go_to_top => GoToTop {}

    /// Stop every wait and fade cues have going.
    ["cues", write] stop_all_cues => StopAllCues {}

    // --- transport -----------------------------------------------------------

    /// Tempo, time signature, playing, position, MIDI clock and tap
    /// settings.
    ["transport", read] get_transport => GetTransport {}

    /// Set the tempo.
    ["transport", write] set_tempo => SetTempo {
        /// Beats per minute.
        bpm: f64,
    }

    /// One tap of tap tempo.
    ["transport", write] tap_tempo => TapTempo {}

    /// Start the transport.
    ["transport", write] play => Play {}

    /// Stop the transport.
    ["transport", write] stop_transport => StopTransport {}

    /// Start the transport, or stop it if it plays.
    ["transport", write] toggle_transport => ToggleTransport {}

    /// Put the transport back to the start.
    ["transport", write] return_to_zero => ReturnToZero {}

    /// Put the transport at a position.
    ["transport", write] seek => Seek {
        /// The position in beats (quarter notes) from the start.
        beats: f64,
    }

    /// Set the time signature.
    ["transport", write] set_time_signature => SetTimeSignature {
        /// Beats to the bar: 1–32.
        num: u16,
        /// The note that is a beat: 1, 2, 4, 8, 16 or 32.
        den: u16,
    }

    /// Set how the transport follows an incoming MIDI beat clock.
    ["transport", write] set_midi_clock => SetMidiClock {
        /// The MIDI input the clock comes from; "" for none.
        source: Option<String>,
        /// Follow it now.
        sync: Option<bool>,
        /// How far ahead of the clock plugins are told the transport is, in
        /// ms (negative: behind).
        offset_ms: Option<f64>,
        /// Clock ticks (24 to a beat) the tempo is averaged over.
        averaging: Option<u32>,
        /// Follow the tempo only, not start, stop and position.
        ignore_transport: Option<bool>,
    }

    /// Set how tap tempo turns taps into a tempo.
    ["transport", write] set_tap_settings => SetTapSettings {
        /// The last so many taps are averaged (2–16).
        average: Option<u8>,
        /// Change the tempo only once that many taps have come.
        wait: Option<bool>,
    }

    // --- MIDI ----------------------------------------------------------------

    /// MIDI routes (with their filters and modifiers), named MIDI ports,
    /// MIDI-learned mappings, and what MIDI learn is waiting for.
    ["midi", read] get_midi => GetMidi {}

    /// The MIDI inputs and outputs connected to this computer.
    ["midi", read] list_midi_ports => ListMidiPorts {}

    /// Add a MIDI route: from every input, one input or a plugin, to a
    /// plugin or a MIDI output. Returns its id.
    ["midi", write] add_midi_route => AddMidiRoute {
        /// Where its MIDI comes from.
        from: MidiSource,
        /// Where it goes.
        to: MidiDest,
    }

    /// Change a MIDI route: `changes` holds the fields to set, as get_midi
    /// shows them: from, to, enabled, filter, transform.
    ["midi", write] update_midi_route => UpdateMidiRoute {
        /// The route's id.
        route: u64,
        /// The fields to set.
        changes: Value,
    }

    /// Switch a MIDI route on or off; it keeps its settings.
    ["midi", write] set_midi_route_enabled => SetMidiRouteEnabled {
        /// The route's id.
        route: u64,
        /// On.
        on: bool,
    }

    /// Remove a MIDI route.
    ["midi", write] remove_midi_route => RemoveMidiRoute {
        /// The route's id.
        route: u64,
    }

    /// Move a MIDI route to another place in the list.
    ["midi", write] move_midi_route => MoveMidiRoute {
        /// The route's id.
        route: u64,
        /// Its place, from 0.
        index: usize,
    }

    /// Set the lowest or highest key of a route's key zone from the next key
    /// played (in the app), or stop waiting.
    ["midi", write] learn_key => LearnKey {
        /// The route's id.
        route: u64,
        /// The end of the zone; stop waiting if left out.
        end: Option<KeyEnd>,
    }

    /// Play MIDI into the show as if it came from an input: notes reach the
    /// plugins the routes lead to, and controls and mappings respond.
    ["midi", write] send_midi => SendMidi {
        /// Messages in hexadecimal, separated by semicolons: "90 3C 64; 80 3C 00".
        data: String,
        /// The input it seems to come from (default "Agent", which routes
        /// from every input take).
        port: Option<String>,
    }

    /// Stop every note the MIDI routes are playing.
    ["midi", write] stop_all_notes => StopAllNotes {}

    /// Give a MIDI device (by port name) a name of its own; "" removes it.
    ["midi", write] set_midi_port_label => SetMidiPortLabel {
        /// The port's name.
        port: String,
        /// Its name of its own.
        label: String,
    }

    /// Hand the MIDI routes of one device to another (a spare keyboard).
    ["midi", write] move_midi_port => MoveMidiPort {
        /// The port the routes use now.
        from: String,
        /// The port they use instead.
        to: String,
    }

    /// MIDI learn: the next MIDI control message that arrives drives this.
    ["midi", write] midi_learn => MidiLearn {
        /// What it drives.
        target: ControlTarget,
    }

    /// Stop waiting for a MIDI learn message.
    ["midi", write] cancel_midi_learn => CancelMidiLearn {}

    /// Make a MIDI message drive something, without learning it.
    ["midi", write] set_mapping => SetMapping {
        /// The message.
        trigger: MidiTrigger,
        /// What it drives.
        target: ControlTarget,
    }

    /// Change a MIDI learn mapping: `changes` holds the fields to set, as
    /// get_midi shows them (trigger, target, transform). The transform
    /// scales, reverses, limits and curves the value, or makes a knob a
    /// relative encoder or a key, pad or pedal a toggle, as for a
    /// controller's control.
    ["midi", write] update_mapping => UpdateMapping {
        /// What it drives now.
        target: ControlTarget,
        /// The fields to set.
        changes: Value,
    }

    /// Forget what drives something by MIDI learn.
    ["midi", write] remove_mapping => RemoveMapping {
        /// What it drove.
        target: ControlTarget,
    }

    // --- controllers ---------------------------------------------------------

    /// Hardware controllers and their controls, controller maps and their
    /// assignments, the active map, touch and turn and Quick Assign.
    ["controllers", read] get_controllers => GetControllers {}

    /// Add a hardware controller.
    ["controllers", write] add_controller => AddController {
        /// What kind of hardware it is.
        kind: ControllerKind,
        /// Its name (default "<kind> N").
        name: Option<String>,
    }

    /// Change a controller: `changes` holds the fields to set, as
    /// get_controllers shows them (name, kind, controls).
    ["controllers", write] update_controller => UpdateController {
        /// The controller: its id or its name.
        controller: Ref,
        /// The fields to set.
        changes: Value,
    }

    /// Remove a controller and its controls.
    ["controllers", write] remove_controller => RemoveController {
        /// The controller: its id or its name.
        controller: Ref,
    }

    /// Load a controller saved on its own (`.olhcontroller`).
    ["controllers", write] load_controller => LoadController {
        /// The file.
        path: String,
    }

    /// Save a controller to a file of its own.
    ["controllers", write] save_controller => SaveController {
        /// The controller: its id or its name.
        controller: Ref,
        /// The file to write.
        path: String,
    }

    /// Add a knob, fader or button to a controller.
    ["controllers", write] add_control => AddControl {
        /// The controller: its id or its name.
        controller: Ref,
        /// button, knob or fader.
        kind: ControlKind,
        /// Its name.
        name: Option<String>,
        /// Wait for it to be moved on the hardware to learn its message.
        learn: Option<bool>,
    }

    /// Learn a control's message from the next one the hardware sends, or
    /// stop waiting.
    ["controllers", write] learn_control => LearnControl {
        /// The control: its id, its name, or "Controller/Control"; stop
        /// waiting if left out.
        control: Option<Ref>,
    }

    /// Add a controller map, and make it the active one.
    ["controllers", write] add_controller_map => AddControllerMap {
        /// Its name (default "Map N").
        name: Option<String>,
    }

    /// Copy a controller map, and make the copy the active one.
    ["controllers", write] duplicate_controller_map => DuplicateControllerMap {
        /// The map: its id or its name.
        map: Ref,
    }

    /// Rename a controller map.
    ["controllers", write] rename_controller_map => RenameControllerMap {
        /// The map: its id or its name.
        map: Ref,
        /// The new name.
        name: String,
    }

    /// Remove a controller map.
    ["controllers", write] remove_controller_map => RemoveControllerMap {
        /// The map: its id or its name.
        map: Ref,
    }

    /// Make a controller map the one the controls follow, or none.
    ["controllers", write] activate_controller_map => ActivateControllerMap {
        /// The map (id or name); none if left out.
        map: Option<Ref>,
    }

    /// Make a control drive something in a controller map.
    ["controllers", write] assign_control => AssignControl {
        /// The map (id or name); the active one if left out.
        map: Option<Ref>,
        /// The control: its id, its name, or "Controller/Control".
        control: Ref,
        /// What it drives.
        target: ControlTarget,
    }

    /// Change an assignment: `changes` holds the fields to set, as
    /// get_controllers shows them (control, target, transform).
    ["controllers", write] update_assignment => UpdateAssignment {
        /// The map: its id or its name.
        map: Ref,
        /// The assignment's place in the map, from 0.
        index: usize,
        /// The fields to set.
        changes: Value,
    }

    /// Remove an assignment from a controller map.
    ["controllers", write] remove_assignment => RemoveAssignment {
        /// The map: its id or its name.
        map: Ref,
        /// The assignment's place in the map, from 0.
        index: usize,
    }

    /// Make an assignment to a plugin parameter drive the same parameter of
    /// every other plugin of that kind too.
    ["controllers", write] copy_assignment => CopyAssignment {
        /// The map: its id or its name.
        map: Ref,
        /// The assignment's place in the map, from 0.
        index: usize,
    }

    /// Touch and turn: this control drives whichever plugin parameter was
    /// touched last; none if left out.
    ["controllers", write] set_touch_turn => SetTouchTurn {
        /// The control: its id, its name, or "Controller/Control".
        control: Option<Ref>,
    }

    /// Quick Assign: move a plugin parameter and a hardware control together
    /// to assign one to the other.
    ["controllers", write] set_quick_assign => SetQuickAssign {
        /// On.
        on: bool,
    }

    // --- OSC -----------------------------------------------------------------

    /// OSC control: on or off, its ports, and the destinations send-OSC cues
    /// send to.
    ["osc", read] get_osc => GetOsc {}

    /// Turn OSC control on or off, and set its ports.
    ["osc", write] set_osc => SetOsc {
        /// On.
        enabled: Option<bool>,
        /// The UDP port it listens on.
        input_port: Option<u16>,
        /// The port feedback is sent to.
        output_port: Option<u16>,
    }

    /// Add somewhere send-OSC cues can send to.
    ["osc", write] add_osc_destination => AddOscDestination {
        /// Its name (default "Destination N").
        name: Option<String>,
        /// Host name or IP address (default 127.0.0.1).
        host: Option<String>,
        /// UDP port (default 53000).
        port: Option<u16>,
    }

    /// Change an OSC destination: `changes` holds the fields to set (name,
    /// host, port).
    ["osc", write] update_osc_destination => UpdateOscDestination {
        /// The destination: its id or its name.
        destination: Ref,
        /// The fields to set.
        changes: Value,
    }

    /// Remove an OSC destination.
    ["osc", write] remove_osc_destination => RemoveOscDestination {
        /// The destination: its id or its name.
        destination: Ref,
    }

    // --- audio and the program -----------------------------------------------

    /// The audio devices, with their channels, sample rates and buffer
    /// sizes.
    ["audio", read] list_audio_devices => ListAudioDevices {}

    /// Restart audio with other settings. Left out, a setting stays as it is.
    ["audio", write] set_audio => SetAudio {
        /// The input device's id, as list_audio_devices shows it ("null":
        /// none).
        input: Option<String>,
        /// The output device's id ("null": none).
        output: Option<String>,
        /// Sample rate in Hz.
        sample_rate: Option<f64>,
        /// Buffer size in frames.
        buffer_size: Option<u32>,
        /// Cores to process audio on.
        threads: Option<usize>,
    }

    /// Look for newly installed plugins (each new one is loaded once, in a
    /// separate process).
    ["audio", write] rescan_plugins => RescanPlugins {}

    /// Forget the CPU timeline recorded so far.
    ["audio", write] clear_load_history => ClearLoadHistory {}

    /// Write the CPU timeline to a CSV file.
    ["audio", write] export_load_history => ExportLoadHistory {
        /// The file to write.
        path: String,
    }

    /// Start counting dropouts from zero again.
    ["audio", write] reset_dropouts => ResetDropouts {}

    /// Where the log file is; with reveal, show it in the Finder too.
    ["app", read] show_log => ShowLog {
        /// Show it in the Finder.
        reveal: Option<bool>,
    }

    /// Show or hide one of the app's windows and panels.
    ["app", write] show_window => ShowWindow {
        /// Which.
        window: Window,
        /// Show it (default) or hide it.
        show: Option<bool>,
        /// For plugin_snapshots and midi_routing: the plugin.
        slot: Option<Ref>,
        /// For cue_lists: the cue to select.
        cue: Option<Ref>,
    }

    /// Select a chain or a plugin in the app, as a click does: OSC app
    /// commands act on the selected plugin.
    ["app", write] select => Select {
        /// The chain: its id or its name.
        chain: Option<Ref>,
        /// The plugin: its slot id, its name, or "Chain/Plugin".
        slot: Option<Ref>,
    }

    /// A picture of the app's window, saved as PNG; returns its path. Look
    /// at it to see what the person at the computer sees.
    ["app", read] screenshot => Screenshot {
        /// Where to save it (default: a file in the temporary folder).
        path: Option<String>,
    }

    /// Quit the program.
    ["app", write] quit => Quit {
        /// Quit even with unsaved changes.
        discard_changes: Option<bool>,
    }

    // --- about the commands --------------------------------------------------

    /// The commands, with what they do and what they take.
    ["meta", read] list_commands => ListCommands {
        /// Only this command, in full.
        name: Option<String>,
        /// Only this group: show, chains, routing, plugins, parameters,
        /// presets, plugin_snapshots, snapshots, cues, transport, midi,
        /// controllers, osc, audio, app, meta.
        group: Option<String>,
    }

    /// Run several commands in order, as one request. Stops at the first
    /// that fails unless keep_going.
    ["meta", write] batch => Batch {
        /// The commands, each written as for a request of its own.
        commands: Vec<Value>,
        /// Carry on past failures.
        keep_going: Option<bool>,
    }
}
