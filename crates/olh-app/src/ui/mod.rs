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
    ChainId, ChainMeters, ChainTiming, ControlTarget, HardwarePatch, ParamInfo, PluginDescriptor,
    PluginFormat, SidechainPatch, SidechainSource, SlotId, Widths,
};

pub mod browser;
pub mod chains;
pub mod drag;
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
    /// Channels of the chain the plugin is on.
    pub channels: usize,
    /// The whole chain is bypassed, and this plugin with it.
    pub chain_bypass: bool,
    /// The chain widths it can run at, if known.
    pub widths: Option<Widths>,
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
    /// Every plugin bypassed, whatever its own setting.
    pub bypass: bool,
    pub snapshot_safe: bool,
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
    /// Where what is being dragged would land if it were let go now.
    pub drop_target: Option<drag::DropTarget>,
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

    AddChain {
        channels: usize,
    },
    RemoveChain(ChainId),
    RenameChain(ChainId, String),
    /// Make a muted copy of a chain, right after it.
    DuplicateChain(ChainId),
    SetChainChannels(ChainId, usize),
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

/// Short label for a chain's width.
/// Why a plugin cannot go on a chain `channels` wide, in a few words
/// (*Stereo only*); `None` if it can, or if what it takes is not known.
pub fn width_refusal(widths: Option<Widths>, channels: usize) -> Option<String> {
    widths
        .filter(|w| !w.contains(channels))
        .map(Widths::describe)
}

/// Why a chain cannot become `channels` wide: the plugins on it that cannot
/// run at that width, by name.
pub fn width_change_refusal(chain: &ChainView, channels: usize) -> Option<String> {
    let misfits: Vec<String> = chain
        .slots
        .iter()
        .filter_map(|slot| {
            let widths = slot.widths.filter(|w| !w.contains(channels))?;
            Some(format!("{} {}", slot.name, widths.sentence()))
        })
        .collect();
    match misfits.as_slice() {
        [] => None,
        [one] => Some(capitalised(one)),
        [one, rest @ ..] => Some(format!("{} (and {} more)", capitalised(one), rest.len())),
    }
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

    fn slot(name: &str, widths: Option<Widths>) -> SlotView {
        SlotView {
            id: SlotId(1),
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
        }
    }

    #[test]
    fn a_width_that_does_not_fit_says_why() {
        assert_eq!(
            width_refusal(Some(Widths::of([2])), 8).as_deref(),
            Some("Stereo only")
        );
        assert_eq!(width_refusal(Some(Widths::of([2])), 2), None);
        // Not known: offered, and trying it decides.
        assert_eq!(width_refusal(None, 8), None);

        let chain = ChainView {
            id: ChainId(1),
            name: "Keys".into(),
            channels: 2,
            input_gain_db: 0.0,
            output_gain_db: 0.0,
            mute: false,
            bypass: false,
            snapshot_safe: false,
            input: HardwarePatch::None,
            output: HardwarePatch::None,
            latency: 0,
            key_sources: Vec::new(),
            fed_by: Vec::new(),
            timing: Default::default(),
            input_delay: 0,
            delayed_into: Vec::new(),
            slots: vec![
                slot("Pro-Q", Some(Widths::of([1, 2]))),
                slot("Saturn", Some(Widths::of([2]))),
                slot("Mystery", None),
            ],
        };
        assert_eq!(width_change_refusal(&chain, 2), None);
        assert_eq!(
            width_change_refusal(&chain, 1).as_deref(),
            Some("Saturn is stereo only")
        );
        assert_eq!(
            width_change_refusal(&chain, 8).as_deref(),
            Some("Pro-Q is mono or stereo (and 1 more)")
        );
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
