//! The user interface.
//!
//! Each frame the app takes a read-only snapshot of the engine (the `*View`
//! types), the panels draw from it and push [`Action`]s, and the app applies
//! those to the engine once drawing is done. Panels therefore never hold a
//! mutable borrow of the engine while iterating over its contents.
//!
//! How it looks is decided in two places: [`theme`] holds the colours, type
//! and spacing, and [`kit`] the parts built from them. `docs/DESIGN.md`
//! explains the rules.

use std::collections::HashMap;

use olh_audio::StreamRequest;
use olh_core::session::{CueId, Dest, RecallMode, SnapshotId, Source};
use olh_core::{
    ChainId, ChainMeters, ControlTarget, HardwarePatch, ParamInfo, PluginDescriptor, PluginFormat,
    SidechainPatch, SidechainSource, SlotId,
};

pub mod browser;
pub mod chains;
pub mod kit;
pub mod processing;
pub mod questions;
pub mod snapshots;
pub mod theme;
pub mod timeline;
pub mod top_bar;
pub mod widgets;
pub mod windows;

/// What a panel needs to know about a plugin slot.
pub struct SlotView {
    pub id: SlotId,
    pub name: String,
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
}

/// What a panel needs to know about a chain.
pub struct ChainView {
    pub id: ChainId,
    pub name: String,
    pub channels: usize,
    /// The gain before the plugins, and the one after them.
    pub input_gain_db: f32,
    pub output_gain_db: f32,
    pub mute: bool,
    pub snapshot_safe: bool,
    pub input: HardwarePatch,
    pub output: HardwarePatch,
    pub latency: u32,
    /// The chains a plugin on this one could be keyed from: every other
    /// chain that this one does not already feed.
    pub key_sources: Vec<ChainId>,
    pub slots: Vec<SlotView>,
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

/// The meters of one chain: after its input gain and after its output gain.
#[derive(Default)]
pub struct MeterState {
    pub input: MeterBars,
    pub output: MeterBars,
    pub faults: u32,
}

impl MeterState {
    pub fn update(&mut self, meters: &ChainMeters, dt: f32) {
        self.input.update(&meters.input, dt);
        self.output.update(&meters.output, dt);
        self.faults = meters.faults;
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
    pub device: Option<String>,
    pub sample_rate: Option<f64>,
    pub buffer_size: Option<u32>,
}

/// UI state that is not part of the session.
#[derive(Default)]
pub struct UiState {
    pub selected_chain: Option<ChainId>,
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
    pub renaming_snapshot: Option<(SnapshotId, String)>,
    pub meters: HashMap<ChainId, MeterState>,
    pub param_windows: Vec<ParamWindow>,
    pub show_audio_settings: bool,
    pub show_routing: bool,
    pub show_mappings: bool,
    pub audio_draft: AudioSettingsDraft,
    /// Whether the CPU timeline panel is shown (remembered in the settings).
    pub show_timeline: bool,
    /// Whether the plugin list is shown (remembered in the settings).
    pub show_browser: bool,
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

    AddChain {
        channels: usize,
    },
    RemoveChain(ChainId),
    RenameChain(ChainId, String),
    SetChainChannels(ChainId, usize),
    /// Move a chain one place left (-1) or right (+1).
    MoveChain(ChainId, isize),
    SetInputGain(ChainId, f32),
    SetOutputGain(ChainId, f32),
    SetMute(ChainId, bool),
    SetChainSafe(ChainId, bool),
    SetChainInput(ChainId, Option<u32>),
    SetChainOutput(ChainId, Option<u32>),

    AddPlugin(ChainId, PluginDescriptor),
    RemovePlugin(SlotId),
    MovePlugin(SlotId, ChainId, usize),
    SetBypass(SlotId, bool),
    SetSlotSafe(SlotId, bool),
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

    AddCue(String, Option<SnapshotId>),
    RemoveCue(CueId),
    MoveCue(CueId, usize),
    GoCue(usize),
    NextCue,
    PreviousCue,

    SetTempo(f64),
    TapTempo,

    Learn(ControlTarget),
    CancelLearn,
    RemoveMapping(ControlTarget),

    ToggleRoute(Source, Dest),
    ApplyAudioSettings(StreamRequest),
    RefreshDevices,
    RescanPlugins,

    ToggleTimeline,
    ClearLoadHistory,
    ExportLoadHistory,
    /// Start counting dropouts from zero again.
    ResetDropouts,
}

/// `1`, `1–2`, `5–10`: the hardware channels a chain is patched to.
pub fn channel_range_label(first: u32, count: usize) -> String {
    if count <= 1 {
        format!("{}", first + 1)
    } else {
        format!("{}–{}", first + 1, first as usize + count)
    }
}

/// Short label for a chain's width.
pub fn width_label(channels: usize) -> String {
    match channels {
        1 => "MONO".to_string(),
        2 => "STEREO".to_string(),
        n => format!("{n} CH"),
    }
}
