//! The user interface, drawn with GPUI.
//!
//! Each frame the app takes a read-only snapshot of the engine (the `*View`
//! types) and the panels build the window's elements from it. What the user
//! does arrives in event handlers, which change [`UiState`] and ask for
//! [`Action`]s through an [`act::Act`]; the app carries those out and draws
//! again. Panels therefore never hold a mutable borrow of the engine while
//! iterating over its contents.
//!
//! How it looks is decided in two places: [`theme`] holds the colours, type
//! and spacing, and [`kit`] the parts built from them. `docs/DESIGN.md`
//! explains the rules.

use std::collections::HashMap;

use olh_audio::StreamRequest;
use olh_core::layout::{self, Shape, SlotCaps};
use olh_core::midi_route::{MidiDest, MidiRoute, MidiSource};
use olh_core::session::{
    CueId, CueListId, Dest, MidiRouteId, PluginSnapshotId, RecallMode, SnapshotFolderId,
    SnapshotId, Source,
};
use olh_core::{
    ChainId, ChainMeters, ChainTiming, ControlTarget, HardwarePatch, ParamInfo, PluginDescriptor,
    PluginFormat, SidechainPatch, SidechainSource, SlotId, Widths,
};
use olh_core::{SnapshotFilter, SnapshotOptions};

pub mod act;
pub mod browser;
pub mod chains;
pub mod controllers;
pub mod cues;
pub mod drag;
pub mod issues;
pub mod kit;
pub mod midi;
pub mod osc;
pub mod plugin_tools;
pub mod processing;
pub mod questions;
pub mod slot_menus;
pub mod snapshot_filter;
pub mod snapshots;
pub mod theme;
pub mod timeline;
pub mod top_bar;
pub mod transport;
pub mod widgets;
pub mod windows;

/// What a panel needs to know about a plugin slot.
pub struct SlotView {
    pub id: SlotId,
    /// What it is called: the name it was given, or the plugin's.
    pub name: String,
    /// The plugin's own name, and its kind (to find others of the kind).
    pub plugin: String,
    pub kind: String,
    /// Processing switched off; output silenced.
    pub off: bool,
    pub mute: bool,
    /// Its own snapshots, and the one recalled or stored last.
    pub snapshots: Vec<(PluginSnapshotId, String)>,
    pub active_snapshot: Option<PluginSnapshotId>,
    /// The presets it comes with and the preset files found for it; `None`
    /// for a kind of plugin without presets.
    pub presets: Option<std::sync::Arc<PresetList>>,
    pub vendor: String,
    pub format: PluginFormat,
    pub bypass: bool,
    pub snapshot_safe: bool,
    pub loaded: bool,
    pub active: bool,
    pub restarting: bool,
    pub error: Option<String>,
    pub latency: u32,
    pub editor_open: bool,
    /// Channels of the plugin's sidechain input; zero if it has none.
    pub sidechain_inputs: usize,
    /// What feeds the sidechain.
    pub sidechain: SidechainPatch,
    /// Channels of the chain the plugin is on.
    pub channels: usize,
    /// The whole chain is bypassed, and this plugin with it.
    pub chain_bypass: bool,
    /// The chain widths it can run at, if known.
    pub widths: Option<Widths>,
    /// Whether it takes one channel in and gives two out, if known.
    pub widens: Option<bool>,
    /// Whether it takes MIDI, and whether it is an instrument (silent
    /// without a MIDI route).
    pub takes_midi: bool,
    pub is_instrument: bool,
    /// How many MIDI routes play it.
    pub midi_routes: usize,
    /// Its own MIDI mute, and whether it is MIDI muted at all (its own or
    /// its chain's).
    pub midi_mute: bool,
    pub midi_muted: bool,
    /// A picture of its editor, as a texture and its size in pixels, when
    /// thumbnails are shown and there is one.
    pub thumbnail: Option<(std::sync::Arc<gpui_kit::RenderImage>, (f32, f32))>,
    /// Its own editor window is open (so a picture of it can be taken).
    pub native_editor: bool,
}

/// A plugin's presets: those it comes with, and its format's preset files
/// found in the usual folders.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PresetList {
    pub factory: Vec<String>,
    pub files: Vec<olh_plugins::presets::PresetFile>,
}

impl SlotView {
    /// What the layout of a chain needs to know about it.
    pub fn caps(&self) -> SlotCaps {
        SlotCaps {
            id: self.id,
            name: self.name.clone(),
            widths: self.widths,
            widens: self.widens,
        }
    }
}

/// What a panel needs to know about a chain.
pub struct ChainView {
    pub id: ChainId,
    pub name: String,
    /// Kept in view beside the others, however far they are scrolled.
    pub pinned: bool,
    /// The colour it is known by on screen, if any.
    pub color: Option<olh_core::ChainColor>,
    /// How wide it is: at its output, and from its stereo point on.
    pub channels: usize,
    /// How wide its input is: `channels`, or one for a mono-in chain.
    pub input_channels: usize,
    /// The plugin a mono-in chain turns stereo at (`None`: its output).
    pub stereo_from: Option<SlotId>,
    /// The gain before the plugins, and the one after them.
    pub input_gain_db: f32,
    pub output_gain_db: f32,
    pub mute: bool,
    /// Every plugin bypassed, whatever its own setting.
    pub bypass: bool,
    pub snapshot_safe: bool,
    /// MIDI routes start no new notes on its plugins.
    pub midi_mute: bool,
    pub input: HardwarePatch,
    pub output: HardwarePatch,
    pub latency: u32,
    /// The chains a plugin on this one could be keyed from: every other
    /// chain that this one does not already feed. The same chains can feed
    /// its input.
    pub key_sources: Vec<ChainId>,
    /// The chains whose outputs feed its input.
    pub fed_by: Vec<ChainId>,
    /// When its signal passes its input and its output, in samples after
    /// the hardware inputs.
    pub timing: ChainTiming,
    /// The longest delay latency compensation gives a signal coming in.
    pub input_delay: u32,
    /// Where its signal is delayed on the way out to line up, and by how
    /// much: a chain's name or an output's.
    pub delayed_into: Vec<(String, u32)>,
    pub slots: Vec<SlotView>,
}

impl ChainView {
    pub fn shape(&self) -> Shape {
        Shape {
            input: self.input_channels,
            output: self.channels,
        }
    }

    pub fn caps(&self) -> Vec<SlotCaps> {
        self.slots.iter().map(SlotView::caps).collect()
    }

    /// Where it turns stereo, as the index of the plugin (the number of
    /// plugins if at its output); `None` for a chain as wide in as out.
    pub fn stereo_index(&self) -> Option<usize> {
        self.shape().widens().then(|| {
            self.stereo_from
                .and_then(|id| self.slots.iter().position(|s| s.id == id))
                .unwrap_or(self.slots.len())
        })
    }
}

/// What feeds a plugin's sidechain, in words; `None` if nothing does.
pub fn sidechain_label(
    patch: SidechainPatch,
    width: usize,
    chains: &[ChainView],
) -> Option<String> {
    match patch {
        SidechainPatch::None => None,
        SidechainPatch::Custom => Some("Custom".to_string()),
        SidechainPatch::From(SidechainSource::Hardware(first)) => {
            Some(format!("Input {}", channel_range_label(first, width)))
        }
        SidechainPatch::From(SidechainSource::Chain(id)) => Some(
            chains
                .iter()
                .find(|c| c.id == id)
                .map_or("Removed chain".to_string(), |c| c.name.clone()),
        ),
    }
}

/// Hardware facts the panels need.
#[derive(Clone, Copy, Default)]
pub struct HardwareView {
    pub inputs: usize,
    pub outputs: usize,
    pub sample_rate: f64,
    /// Through the audio device and back, in milliseconds, and each way;
    /// zero when no real device is open.
    pub round_trip_ms: f64,
    pub input_ms: f64,
    pub output_ms: f64,
}

/// Meter ballistics for one point in a chain: fast attack, smooth release,
/// peak hold.
#[derive(Default)]
pub struct MeterBars {
    pub level: Vec<f32>,
    pub hold: Vec<f32>,
    hold_age: Vec<f32>,
}

impl MeterBars {
    /// Release rate of the bars.
    const FALL_DB_PER_SECOND: f32 = 30.0;
    /// How long a peak is held before it starts to fall.
    const HOLD_SECONDS: f32 = 1.2;

    pub fn update(&mut self, peaks: &[f32], dt: f32) {
        let channels = peaks.len();
        self.level.resize(channels, 0.0);
        self.hold.resize(channels, 0.0);
        self.hold_age.resize(channels, 0.0);
        let decay = 10.0_f32.powf(-Self::FALL_DB_PER_SECOND * dt / 20.0);
        for (ch, &peak) in peaks.iter().enumerate() {
            self.level[ch] = peak.max(self.level[ch] * decay);
            if peak >= self.hold[ch] {
                self.hold[ch] = peak;
                self.hold_age[ch] = 0.0;
            } else {
                self.hold_age[ch] += dt;
                if self.hold_age[ch] > Self::HOLD_SECONDS {
                    self.hold[ch] *= decay;
                }
            }
        }
    }
}

/// The meters of one plugin: what it is given and what it hands on.
#[derive(Default)]
pub struct PluginBars {
    pub input: MeterBars,
    pub output: MeterBars,
}

/// The meters of one chain: after its input gain and after its output gain,
/// and on either side of each of its plugins.
#[derive(Default)]
pub struct MeterState {
    pub input: MeterBars,
    pub output: MeterBars,
    pub plugins: HashMap<SlotId, PluginBars>,
    pub faults: u32,
}

impl MeterState {
    pub fn update(&mut self, meters: &ChainMeters, dt: f32) {
        self.input.update(&meters.input, dt);
        self.output.update(&meters.output, dt);
        self.faults = meters.faults;
        // Plugins that are gone, or not running, lose their meters.
        self.plugins
            .retain(|slot, _| meters.plugins.iter().any(|p| p.slot == *slot));
        for plugin in &meters.plugins {
            let bars = self.plugins.entry(plugin.slot).or_default();
            bars.input.update(&plugin.input, dt);
            bars.output.update(&plugin.output, dt);
        }
    }
}

/// An open generic parameter window.
pub struct ParamWindow {
    pub slot: SlotId,
    pub title: String,
    pub params: Vec<ParamInfo>,
    pub filter: String,
    pub open: bool,
}

/// Pending edits in the audio settings window.
#[derive(Default)]
pub struct AudioSettingsDraft {
    /// The device chosen for the inputs and for the outputs: an id, or the
    /// null id for none. `None` until the dialog has read the current setup.
    pub input: Option<String>,
    pub output: Option<String>,
    pub sample_rate: Option<f64>,
    pub buffer_size: Option<u32>,
    /// Cores to process audio on; `None` for automatic.
    pub threads: Option<usize>,
}

/// UI state that is not part of the session.
#[derive(Default)]
pub struct UiState {
    /// Where the floating windows are, and which is in front.
    pub panels: kit::Panels,
    /// How big the timeline, the plugin list and the show column are.
    pub panel_sizes: kit::PanelSizes,
    /// Where the pointer went down on an edge, so a drag of it follows the
    /// pointer from there and not from where the drag was recognised.
    pub edge_pressed: Option<(kit::Edge, gpui_kit::Point<gpui_kit::Pixels>)>,
    pub selected_chain: Option<ChainId>,
    /// A chain to bring into view in the strips on the next frame.
    pub reveal_chain: Option<ChainId>,
    pub selected_snapshot: Option<SnapshotId>,
    pub browser_filter: String,
    pub browser_format: Option<PluginFormat>,
    /// What is typed into the search field of a strip's "Add plugin" list.
    pub add_plugin_filter: String,
    /// The list was just opened: its search field takes the keyboard.
    pub focus_add_plugin: bool,
    pub new_snapshot_name: String,
    /// Chain being renamed and the text typed so far.
    pub renaming_chain: Option<(ChainId, String)>,
    /// Where what is being dragged would land if it were let go now.
    pub drop_target: Option<drag::DropTarget>,
    pub renaming_snapshot: Option<(SnapshotId, String)>,
    /// A plugin being given a name of its own, and the text typed so far.
    pub renaming_plugin: Option<(SlotId, String)>,
    /// The plugin whose snapshots are shown in their window.
    pub plugin_snapshots: Option<SlotId>,
    /// One of them being renamed.
    pub renaming_plugin_snapshot: Option<(PluginSnapshotId, String)>,
    /// The plugin being replaced, and what is typed to find its successor.
    pub replacing_plugin: Option<SlotId>,
    pub replace_filter: String,
    /// A plugin whose settings are being saved as a preset, and its name.
    pub saving_preset: Option<(SlotId, String)>,
    /// Snapshot folder being renamed and the text typed so far.
    pub renaming_folder: Option<(SnapshotFolderId, String)>,
    /// Where a snapshot being dragged would land if it were let go now.
    pub snapshot_drop: Option<snapshots::SnapshotDrop>,
    /// The recall filter being edited, in its window.
    pub snapshot_filter: Option<snapshot_filter::FilterTarget>,
    pub meters: HashMap<ChainId, MeterState>,
    pub param_windows: Vec<ParamWindow>,
    pub show_audio_settings: bool,
    pub show_routing: bool,
    pub show_mappings: bool,
    pub show_midi_routing: bool,
    pub show_cue_lists: bool,
    pub show_osc: bool,
    pub show_controllers: bool,
    /// Pictures of plugin editors in the chains.
    pub show_thumbnails: bool,
    pub show_transport: bool,
    /// The controller and control chosen in the Controllers window.
    pub selected_controller: Option<olh_core::session::ControllerId>,
    pub selected_control: Option<olh_core::session::ControlId>,
    /// A controller map being renamed.
    pub renaming_map: Option<(olh_core::session::ControllerMapId, String)>,
    /// The plugin application commands act on (from OSC): the one whose
    /// editor was opened last, or chosen by stepping.
    pub selected_slot: Option<SlotId>,
    /// The cue list and the cue chosen in the Cue lists window.
    pub selected_cue_list: Option<CueListId>,
    pub selected_cue: Option<CueId>,
    /// The MIDI route being edited.
    pub selected_midi_route: Option<MidiRouteId>,
    /// A list of controllers being typed for a route, before it is tidied.
    pub controllers_draft: Option<(MidiRouteId, String)>,
    /// The end of a route's key zone to set from the next key played.
    pub key_learn: Option<(MidiRouteId, midi::KeyEnd)>,
    /// The MIDI routing window shows the devices rather than the routes.
    pub midi_devices_view: bool,
    /// A name being typed for a MIDI device.
    pub label_draft: Option<(String, String)>,
    /// How many messages each MIDI route had passed, and when that last
    /// changed: its light is on for a moment after.
    pub midi_activity: HashMap<MidiRouteId, (u64, std::time::Instant)>,
    pub audio_draft: AudioSettingsDraft,
    /// Whether the CPU timeline panel is shown (remembered in the settings).
    pub show_timeline: bool,
    /// Whether the Issues window is shown, and which of its buttons has the
    /// keyboard.
    pub show_issues: bool,
    pub issue_focus: Option<usize>,
    /// Whether the plugin list is shown (remembered in the settings).
    pub show_browser: bool,
    /// How far a rescan of the plugins has got, while one runs.
    pub rescan: Option<olh_plugins::scanner::Progress>,
    pub timeline: timeline::TimelineState,
    /// The processing-time figures as shown in the status bar.
    pub processing: processing::ProcessingReadout,
}

/// Something the user asked for. Applied by the app after drawing.
pub enum Action {
    NewSession,
    OpenSession,
    SaveSession,
    SaveSessionAs,
    /// Save, then (once saved) do this.
    SaveThen(Box<Action>),
    /// Close the window and quit, asking first about unsaved changes.
    Quit,
    /// Quit now, whatever there is to save.
    QuitNow,

    AddChain(Shape),
    RemoveChain(ChainId),
    RenameChain(ChainId, String),
    /// Give a chain a colour, or none.
    SetChainColor(ChainId, Option<olh_core::ChainColor>),
    /// Make a muted copy of a chain, right after it.
    DuplicateChain(ChainId),
    /// Keep a chain in view beside the others, or none (kept in the
    /// session).
    SetPinnedChain(Option<ChainId>),
    /// Bring a chain's strip into view, and select it.
    ShowChain(ChainId),
    /// Make a chain this wide in and out (see [`Shape`]).
    SetChainShape(ChainId, Shape),
    /// Turn a mono-in chain stereo at this plugin (`None`: at its output).
    SetStereoFrom(ChainId, Option<SlotId>),
    /// Move a chain one place left (-1) or right (+1).
    MoveChain(ChainId, isize),
    /// Move a chain to this index, counted once it has been taken out.
    MoveChainTo(ChainId, usize),
    SetInputGain(ChainId, f32),
    SetOutputGain(ChainId, f32),
    SetMute(ChainId, bool),
    SetChainBypass(ChainId, bool),
    SetLatencyCompensation(bool),
    SetChainSafe(ChainId, bool),
    SetChainInput(ChainId, Option<u32>),
    /// Feed the first chain's input from the second's output, or stop.
    SetChainFeed(ChainId, ChainId, bool),
    SetChainOutput(ChainId, Option<u32>),

    AddPlugin(ChainId, PluginDescriptor),
    RemovePlugin(SlotId),
    MovePlugin(SlotId, ChainId, usize),
    /// Put a copy of a plugin at this index of a chain.
    CopyPlugin(SlotId, ChainId, usize),
    SetBypass(SlotId, bool),
    SetSlotSafe(SlotId, bool),
    SetSlotMidiMute(SlotId, bool),
    SetPluginOff(SlotId, bool),
    /// Open the small window that names a plugin.
    StartRenamingPlugin(SlotId, String),
    /// Open the window that picks a plugin to put in this one's place.
    StartReplacingPlugin(SlotId),
    /// Open a plugin's snapshots in their window.
    ShowPluginSnapshots(SlotId),
    SetPluginMute(SlotId, bool),
    /// A name of its own for a plugin; `None` goes back to the plugin's.
    RenamePlugin(SlotId, Option<String>),
    AddPluginSnapshot(SlotId),
    UpdatePluginSnapshot(SlotId, PluginSnapshotId),
    RecallPluginSnapshot(SlotId, PluginSnapshotId),
    RenamePluginSnapshot(SlotId, PluginSnapshotId, String),
    DeletePluginSnapshot(SlotId, PluginSnapshotId),
    MovePluginSnapshot(SlotId, PluginSnapshotId, usize),
    /// Add a cue recalling a plugin snapshot to the armed list.
    AddPluginSnapshotCue(SlotId, PluginSnapshotId),
    /// Put one plugin's settings on another.
    CopyPluginSettings(SlotId, SlotId),
    SavePluginSettings(SlotId),
    LoadPluginSettings(SlotId),
    ReplacePlugin(SlotId, PluginDescriptor),
    LoadFactoryPreset(SlotId, usize),
    LoadPresetFile(SlotId, std::path::PathBuf),
    /// Pick a preset file to load.
    OpenPresetFile(SlotId),
    /// Open the small window that names a preset to save.
    StartSavingPreset(SlotId),
    SavePreset(SlotId, String),
    /// Look for a plugin's presets again.
    RefreshPresets(SlotId),
    SetSettingsAcrossKinds(bool),
    /// Let agents and scripts on this computer control the show, or not.
    SetAgentControl(bool),
    /// OSC control on or off, and its input and output ports.
    SetOsc(bool, u16, u16),
    AddOscDestination,
    UpdateOscDestination(olh_core::remote::OscDestination),
    RemoveOscDestination(olh_core::session::OscDestinationId),
    /// Cues of a list fire from their own triggers only while it is armed.
    SetTriggersWhenArmed(CueListId, bool),
    AddController(olh_core::controllers::ControllerKind),
    LoadController,
    SaveController(olh_core::session::ControllerId),
    UpdateController(olh_core::controllers::Controller),
    RemoveController(olh_core::session::ControllerId),
    AddControl(
        olh_core::session::ControllerId,
        olh_core::controllers::ControlKind,
    ),
    /// Give a control the next message that arrives, or stop waiting.
    LearnControl(Option<olh_core::session::ControlId>),
    AddControllerMap,
    DuplicateControllerMap(olh_core::session::ControllerMapId),
    RenameControllerMap(olh_core::session::ControllerMapId, String),
    RemoveControllerMap(olh_core::session::ControllerMapId),
    ActivateControllerMap(Option<olh_core::session::ControllerMapId>),
    AssignControl(
        olh_core::session::ControllerMapId,
        olh_core::session::ControlId,
        ControlTarget,
    ),
    UpdateAssignment(
        olh_core::session::ControllerMapId,
        usize,
        olh_core::controllers::Assignment,
    ),
    RemoveAssignment(olh_core::session::ControllerMapId, usize),
    CopyAssignment(olh_core::session::ControllerMapId, usize),
    SetTouchTurn(Option<olh_core::session::ControlId>),
    SetQuickAssign(bool),
    SetChainMidiMute(ChainId, bool),
    RestartPlugin(SlotId),
    /// Feed a plugin's sidechain from here, or from nothing.
    SetSidechain(SlotId, Option<SidechainSource>),
    OpenEditor(SlotId),
    OpenParams(SlotId),

    CaptureSnapshot(String),
    UpdateSnapshot(SnapshotId),
    RecallSnapshot(SnapshotId),
    RenameSnapshot(SnapshotId, String),
    DeleteSnapshot(SnapshotId),
    SetRecallMode(RecallMode),
    /// Recall the snapshot after, or before, the one recalled last.
    RecallNextSnapshot,
    RecallPreviousSnapshot,
    /// Store what is set now in the snapshot the Update button names: the
    /// one selected, or else the one recalled last (⌘U).
    UpdateChosenSnapshot,
    SetSnapshotFilter(SnapshotId, SnapshotFilter),
    SetDefaultSnapshotFilter(SnapshotFilter),
    SetSnapshotOptions(SnapshotOptions),
    /// Put a snapshot at an index among the lines of a folder, or of the
    /// list.
    MoveSnapshot(SnapshotId, Option<SnapshotFolderId>, usize),
    MoveSnapshotFolder(SnapshotFolderId, usize),
    /// A new folder; with a snapshot, that snapshot goes into it.
    AddSnapshotFolder(Option<SnapshotId>),
    RenameSnapshotFolder(SnapshotFolderId, String),
    SetSnapshotFolderCollapsed(SnapshotFolderId, bool),
    RemoveSnapshotFolder(SnapshotFolderId),

    /// Add a cue recalling a snapshot to the armed list.
    AddCue(String, Option<SnapshotId>),
    RemoveCue(CueId),
    /// Move a cue to the top of a list or into a group, at an index.
    MoveCue(CueId, CueListId, Option<CueId>, usize),
    CopyCue(CueId, CueListId, Option<CueId>, usize),
    /// Fire a cue.
    GoCue(CueId),
    /// GO: fire the armed list's next step.
    NextCue,
    /// Back: fire the step before the one fired last.
    PreviousCue,
    SetNextCue(CueId),
    /// Move what GO fires next by steps, without firing.
    StepCue(isize),
    GoToTop,
    StopAllCues,
    /// Open the Cue lists window, on a cue.
    ShowCueLists(Option<CueId>),
    AddCueList,
    RenameCueList(CueListId, String),
    SetCueListNumber(CueListId, u32),
    RemoveCueList(CueListId),
    ArmCueList(CueListId),
    /// Add a cue of this kind to a list, where the window's choice says.
    NewCue(CueListId, cues::NewCue),
    UpdateCue(olh_core::Cue),

    SetTempo(f64),
    TapTempo,
    /// Take a new picture of a plugin's open editor, or forget the picture
    /// of its kind.
    TakeThumbnail(SlotId),
    RemoveThumbnail(SlotId),
    TogglePlay,
    ReturnToZero,
    SetTimeSignature(olh_core::transport::TimeSignature),
    SetMidiClock(olh_core::transport::MidiClockSettings),
    SetTapSettings(olh_core::transport::TapSettings),

    Learn(ControlTarget),
    CancelLearn,
    RemoveMapping(ControlTarget),
    /// How a MIDI-learned control's value is changed on the way.
    SetMappingTransform(ControlTarget, olh_core::controllers::Transform),

    /// Open the MIDI routing window; with a plugin, on its first route, or
    /// a new one from every input if it has none.
    ShowMidiRouting(Option<SlotId>),
    AddMidiRoute(MidiSource, MidiDest),
    UpdateMidiRoute(MidiRoute),
    RemoveMidiRoute(MidiRouteId),
    MoveMidiRoute(MidiRouteId, usize),
    /// Set an end of a route's key zone from the next key played, or stop.
    LearnKey(Option<(MidiRouteId, midi::KeyEnd)>),
    StopAllNotes,
    /// Give a MIDI device (by port name) a name of its own.
    SetMidiPortLabel(String, String),
    /// Hand the routes of one MIDI device to another.
    MoveMidiPort(String, String),

    ToggleRoute(Source, Dest),
    ApplyAudioSettings(StreamRequest),
    RefreshDevices,
    RescanPlugins,

    ToggleTimeline,
    ClearLoadHistory,
    ExportLoadHistory,
    /// Start counting dropouts from zero again. The timeline keeps its marks.
    ResetDropouts,
    /// Open the CPU timeline at the latest dropout.
    ShowLastDropout,
    /// Open the Issues window, with the keyboard on its first button.
    ShowIssues,
    /// Forget what opening the session reported.
    DismissSessionNotes,
    /// Show the log file in the Finder.
    ShowLog,
}

/// `1`, `1–2`, `5–10`: the hardware channels a chain is patched to.
pub fn channel_range_label(first: u32, count: usize) -> String {
    if count <= 1 {
        format!("{}", first + 1)
    } else {
        format!("{}–{}", first + 1, first as usize + count)
    }
}

/// The plugin latency of a chain at which its total turns amber.
pub const HIGH_LATENCY_MS: f64 = 10.0;

/// Whether a chain's plugins add enough latency to be worth a look:
/// [`HIGH_LATENCY_MS`] or more. Without a sample rate it cannot be told.
pub fn latency_is_high(samples: u32, sample_rate: f64) -> bool {
    sample_rate > 0.0 && f64::from(samples) / sample_rate * 1000.0 >= HIGH_LATENCY_MS
}

/// A latency as it is shown: `0 ms`, `0.35 ms`, `46.4 ms`, `200 ms`.
/// Hundredths below 10 ms, where a fraction of a millisecond is what an
/// alignment is made of. Without a sample rate to go by, in samples.
pub fn latency_text(samples: u32, sample_rate: f64) -> String {
    if samples == 0 {
        return "0 ms".to_string();
    }
    if sample_rate <= 0.0 {
        return format!("{samples} smp");
    }
    let ms = f64::from(samples) / sample_rate * 1000.0;
    if ms < 0.005 {
        "<0.01 ms".to_string()
    } else if ms < 10.0 {
        format!("{ms:.2} ms")
    } else if ms < 100.0 {
        format!("{ms:.1} ms")
    } else {
        format!("{ms:.0} ms")
    }
}

/// `1 sample`, `128 samples`.
pub fn samples_text(samples: u32) -> String {
    if samples == 1 {
        "1 sample".to_string()
    } else {
        format!("{samples} samples")
    }
}

/// What a mono in, stereo out chain is, for the menus that offer one.
pub const MONO_IN_HINT: &str =
    "One channel in, stereo out. The plugins up to its stereo point run \
     mono, those from it on stereo. A plugin that takes mono in and gives stereo out (a reverb, \
     an amp) can be the stereo point and widen the signal itself; otherwise the signal is \
     copied to both sides there.";

/// Why a plugin can't go somewhere: a few words for a list (*Stereo only*)
/// and the whole reason, for a tooltip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub label: String,
    pub reason: String,
}

/// The id a plugin not on any chain yet is checked under.
pub const NEW_PLUGIN: SlotId = SlotId(u64::MAX);

/// What the layout of a chain needs to know about a plugin from the list.
pub fn new_plugin_caps(plugin: &PluginDescriptor) -> SlotCaps {
    SlotCaps {
        id: NEW_PLUGIN,
        name: plugin.name.clone(),
        widths: plugin.widths,
        widens: plugin.widens,
    }
}

/// Why `plugin` can't go at `index` of `chain` (at the end if `None`):
/// because it can't run there, or because another plugin of the chain could
/// no longer run. `None` if it can, or if what it takes is not known. The
/// same check as the engine's, which refuses what this refuses.
pub fn insert_refusal(
    chain: &ChainView,
    plugin: &SlotCaps,
    index: Option<usize>,
) -> Option<Refusal> {
    let slots = chain.caps();
    let index = index.unwrap_or(slots.len());
    let misfit =
        layout::check_insert(&slots, chain.shape(), chain.stereo_from, plugin, index).err()?;
    Some(if misfit.id == plugin.id {
        Refusal {
            label: plugin
                .widths
                .map_or_else(|| "Doesn't fit".to_string(), Widths::describe),
            reason: format!("{} {}", plugin.name, misfit.problem),
        }
    } else {
        Refusal {
            label: "Doesn't fit here".to_string(),
            reason: format!(
                "{} can't go there: {} {}",
                plugin.name, misfit.name, misfit.problem
            ),
        }
    })
}

/// Why a chain can't take `shape`: the plugins on it that could not run, by
/// name. A chain turned mono in, stereo out turns stereo at its first
/// plugin, as the engine does.
pub fn shape_refusal(chain: &ChainView, shape: Shape) -> Option<String> {
    let point = match (shape.widens(), chain.shape().widens()) {
        (false, _) => None,
        (true, true) => chain.stereo_from,
        (true, false) => chain.slots.first().map(|s| s.id),
    };
    let slots = chain.caps();
    let misfits: Vec<String> = slots
        .iter()
        .zip(layout::plan(&slots, shape, point))
        .filter_map(|(slot, place)| {
            place
                .err()
                .map(|problem| format!("{} {problem}", slot.name))
        })
        .collect();
    match misfits.as_slice() {
        [] => None,
        [one] => Some(capitalised(one)),
        [one, rest @ ..] => Some(format!("{} (and {} more)", capitalised(one), rest.len())),
    }
}

/// Why a mono-in chain can't turn stereo at `point` (`None`: its output):
/// the first plugin that could not run then, and why. Plugins that cannot
/// run now are not held against it.
pub fn stereo_point_refusal(chain: &ChainView, point: Option<SlotId>) -> Option<String> {
    let slots = chain.caps();
    let now = layout::plan(&slots, chain.shape(), chain.stereo_from);
    let then = layout::plan(&slots, chain.shape(), point);
    slots
        .iter()
        .zip(now.iter().zip(then))
        .find_map(|(slot, (now, then))| match (now, then) {
            (Ok(_), Err(problem)) => Some(capitalised(&format!("{} {problem}", slot.name))),
            _ => None,
        })
}

fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

pub fn width_label(channels: usize) -> String {
    match channels {
        1 => "MONO".to_string(),
        2 => "STEREO".to_string(),
        n => format!("{n} CH"),
    }
}

/// Short label for a chain's shape: its width, or `MONO → STEREO`.
pub fn shape_label(shape: Shape) -> String {
    if shape.widens() {
        format!("MONO → {}", width_label(shape.output))
    } else {
        width_label(shape.output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_milliseconds_of_plugin_latency_is_worth_a_look() {
        // 480 samples at 48 kHz is exactly 10 ms.
        assert!(!latency_is_high(479, 48_000.0));
        assert!(latency_is_high(480, 48_000.0));
        assert!(latency_is_high(441, 44_100.0));
        assert!(!latency_is_high(0, 48_000.0));
        // Without a sample rate it cannot be told.
        assert!(!latency_is_high(100_000, 0.0));
    }

    /// A plain plugin, for tests elsewhere in the interface.
    pub(crate) fn slot_view() -> SlotView {
        slot(1, "Plugin", None)
    }

    fn slot(id: u64, name: &str, widths: Option<Widths>) -> SlotView {
        SlotView {
            plugin: name.to_string(),
            kind: name.to_string(),
            off: false,
            mute: false,
            snapshots: Vec::new(),
            active_snapshot: None,
            presets: None,
            id: SlotId(id),
            name: name.into(),
            vendor: String::new(),
            format: PluginFormat::Vst3,
            bypass: false,
            snapshot_safe: false,
            loaded: true,
            active: true,
            restarting: false,
            error: None,
            latency: 0,
            editor_open: false,
            sidechain_inputs: 0,
            sidechain: SidechainPatch::None,
            channels: 2,
            chain_bypass: false,
            widths,
            widens: None,
            takes_midi: false,
            is_instrument: false,
            midi_routes: 0,
            midi_mute: false,
            midi_muted: false,
            thumbnail: None,
            native_editor: false,
        }
    }

    fn chain(input_channels: usize, channels: usize, slots: Vec<SlotView>) -> ChainView {
        ChainView {
            id: ChainId(1),
            name: "Keys".into(),
            color: None,
            channels,
            input_channels,
            stereo_from: None,
            input_gain_db: 0.0,
            output_gain_db: 0.0,
            mute: false,
            bypass: false,
            snapshot_safe: false,
            pinned: false,
            midi_mute: false,
            input: HardwarePatch::None,
            output: HardwarePatch::None,
            latency: 0,
            key_sources: Vec::new(),
            fed_by: Vec::new(),
            timing: Default::default(),
            input_delay: 0,
            delayed_into: Vec::new(),
            slots,
        }
    }

    fn plugin(name: &str, widths: Option<Widths>) -> SlotCaps {
        SlotCaps {
            id: NEW_PLUGIN,
            name: name.into(),
            widths,
            widens: None,
        }
    }

    #[test]
    fn a_width_that_does_not_fit_says_why() {
        let eight = chain(8, 8, Vec::new());
        let refusal =
            insert_refusal(&eight, &plugin("Saturn", Some(Widths::of([2]))), None).unwrap();
        assert_eq!(refusal.label, "Stereo only");
        assert_eq!(
            refusal.reason,
            "Saturn is stereo only, and the chain has 8 channels"
        );
        let stereo = chain(2, 2, Vec::new());
        assert_eq!(
            insert_refusal(&stereo, &plugin("Saturn", Some(Widths::of([2]))), None),
            None
        );
        // Not known: offered, and trying it decides.
        assert_eq!(insert_refusal(&eight, &plugin("Mystery", None), None), None);

        let keys = chain(
            2,
            2,
            vec![
                slot(1, "Pro-Q", Some(Widths::of([1, 2]))),
                slot(2, "Saturn", Some(Widths::of([2]))),
                slot(3, "Mystery", None),
            ],
        );
        assert_eq!(shape_refusal(&keys, Shape::even(2)), None);
        assert_eq!(
            shape_refusal(&keys, Shape::even(1)).as_deref(),
            Some("Saturn is stereo only, and the chain is mono")
        );
        assert_eq!(
            shape_refusal(&keys, Shape::even(8)).as_deref(),
            Some("Pro-Q is mono or stereo, and the chain has 8 channels (and 1 more)")
        );
        // Mono in, stereo out turns stereo at the first plugin: all fit.
        assert_eq!(shape_refusal(&keys, Shape::mono_in(2)), None);
    }

    #[test]
    fn a_mono_in_chain_checks_where_a_plugin_would_go() {
        let mut vox = chain(
            1,
            2,
            vec![
                slot(1, "Gate", Some(Widths::of([1]))),
                slot(2, "Reverb", Some(Widths::of([2]))),
            ],
        );
        vox.stereo_from = Some(SlotId(2));
        assert_eq!(vox.stereo_index(), Some(1));
        let mono = plugin("De-esser", Some(Widths::of([1])));
        // Before the stereo point a mono-only plugin fits; at the end it
        // would be stereo.
        assert_eq!(insert_refusal(&vox, &mono, Some(0)), None);
        let refusal = insert_refusal(&vox, &mono, None).unwrap();
        assert_eq!(refusal.label, "Mono only");
        assert!(
            refusal.reason.contains("from the stereo point on"),
            "{}",
            refusal.reason
        );
        // A stereo-only plugin put first would push the gate past the point.
        let stereo = plugin("Doubler", Some(Widths::of([2])));
        let refusal = insert_refusal(&vox, &stereo, Some(0)).unwrap();
        assert_eq!(refusal.label, "Doesn't fit here");
        assert!(refusal
            .reason
            .starts_with("Doubler can't go there: Gate is mono only"));
        // Turning stereo at the gate would make it stereo: refused, by name.
        assert_eq!(
            stereo_point_refusal(&vox, Some(SlotId(1))).as_deref(),
            Some("Gate is mono only, and from the stereo point on the chain is stereo")
        );
        // At the output the reverb would be mono.
        assert!(stereo_point_refusal(&vox, None).is_some());
        assert_eq!(shape_label(vox.shape()), "MONO → STEREO");
        assert_eq!(shape_label(Shape::even(2)), "STEREO");
    }

    #[test]
    fn latencies_are_written_in_milliseconds() {
        assert_eq!(latency_text(0, 48_000.0), "0 ms");
        assert_eq!(latency_text(17, 48_000.0), "0.35 ms");
        assert_eq!(latency_text(128, 48_000.0), "2.67 ms");
        assert_eq!(latency_text(2048, 44_100.0), "46.4 ms");
        assert_eq!(latency_text(9600, 48_000.0), "200 ms");
        // A sample is next to nothing, but not nothing.
        assert_eq!(latency_text(1, 48_000.0), "0.02 ms");
        assert_eq!(latency_text(1, 384_000.0), "<0.01 ms");
        // No sample rate to go by: samples.
        assert_eq!(latency_text(64, 0.0), "64 smp");
        assert_eq!(samples_text(1), "1 sample");
        assert_eq!(samples_text(256), "256 samples");
    }

    #[test]
    fn plugin_meters_follow_the_plugins_that_are_running() {
        use olh_core::PluginMeters;
        let meters = |slots: &[u64]| ChainMeters {
            input: vec![0.5],
            output: vec![0.25],
            faults: 0,
            plugins: slots
                .iter()
                .map(|id| PluginMeters {
                    slot: SlotId(*id),
                    input: vec![0.5],
                    output: vec![0.125],
                })
                .collect(),
        };
        let mut state = MeterState::default();
        state.update(&meters(&[1, 2]), 0.05);
        assert_eq!(state.plugins.len(), 2);
        assert_eq!(state.plugins[&SlotId(2)].output.level, [0.125]);
        // A plugin that stops running loses its meters.
        state.update(&meters(&[2]), 0.05);
        assert!(!state.plugins.contains_key(&SlotId(1)));
    }
}
