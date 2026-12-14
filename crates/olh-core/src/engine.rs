//! The control-thread side of the engine.
//!
//! [`Engine`] owns the session model and every plugin instance. It is not
//! `Send`: create it on the main thread and keep it there. All communication
//! with the audio thread goes through lock-free queues and atomics, so no
//! method here ever blocks audio, and nothing here is ever blocked by audio.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rtrb::{Consumer, Producer, PushError, RingBuffer};

use crate::cues::{Cue, CueAction, CueList, GroupMode};
use crate::graph::{
    AudioConfig, ChainShared, EngineShared, Graph, GraphChain, GraphMidiRoute, GraphSlot, History,
    MidiRouteShared, MixSource, MixSourceKind, RouteTarget, RtCommand, RtMessage, RtProcessor,
    SlotLayout, SlotShared,
};
use crate::layout::{self, Place, Shape, SlotCaps};
use crate::load::{LoadHistory, LoadSample, MarkerKind};
use crate::midi::{self, ControlTarget, MidiMapping, MidiMessage, MidiTrigger, TriggerValue};
use crate::midi_route::{MidiDest, MidiInput, MidiOutput, MidiRoute, MidiSource};
use crate::parallel::Schedule;
use crate::plugin::{
    chain_width_words, ActivateConfig, Event, EventKind, ParamInfo, PluginDescriptor, PluginError,
    PluginEvent, PluginInstance, PluginLoader, Widths,
};
use crate::session::{
    Blob, ChainColor, ChainId, ChainState, CueId, CueListId, Dest, MidiRouteId, PluginSnapshot,
    PluginSnapshotId, RecallMode, Route, Session, SlotId, SlotState, Snapshot, SnapshotFolderId,
    SnapshotId, Source, SESSION_VERSION,
};
use crate::snapshots::{SnapshotFilter, SnapshotFolder, SnapshotOptions};
use crate::util::{chain_gain, clamp_gain_db, db_to_gain, position_to_gain_db, AtomicF32};

mod controller_runtime;
mod cue_runtime;
mod plugin_runtime;
mod remote_runtime;
mod snapshot_runtime;
mod transport_runtime;
pub use cue_runtime::Clock;

/// Widest chain the engine supports.
pub const MAX_CHAIN_CHANNELS: usize = 64;

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("the audio engine is already running")]
    AlreadyRunning,
    #[error("the audio callback is still running; stop the audio device first")]
    StillRunning,
    #[error("chain {0} does not exist")]
    NoSuchChain(ChainId),
    #[error("plugin slot {0} does not exist")]
    NoSuchSlot(SlotId),
    #[error("snapshot {0} does not exist")]
    NoSuchSnapshot(SnapshotId),
    #[error("snapshot folder {0} does not exist")]
    NoSuchSnapshotFolder(SnapshotFolderId),
    #[error("that plugin snapshot does not exist")]
    NoSuchPluginSnapshot,
    /// Something asked for by name or number that is not there.
    #[error("there is no {0}")]
    NotFound(String),
    /// Settings of one kind of plugin offered to another.
    #[error("these are settings of {0}, not of {1}")]
    OtherKind(String, String),
    #[error("cue does not exist")]
    NoSuchCue,
    #[error("cue list {0} does not exist")]
    NoSuchCueList(CueListId),
    #[error("cues can only go into a group, and a group not into itself")]
    NotAGroup,
    #[error("only a step of a list can be next: a cue inside a group that fires all its cues is not one")]
    NotAStep,
    #[error("invalid route: {0}")]
    InvalidRoute(String),
    #[error("MIDI route {0} does not exist")]
    NoSuchMidiRoute(MidiRouteId),
    #[error("{0} does not take MIDI")]
    NoMidiInput(String),
    #[error("the plugin in this slot is not loaded")]
    PluginMissing,
    #[error("nothing is learned to that")]
    NoSuchMapping,
    /// A plugin and a chain whose widths do not match: the message says
    /// which, in plain words.
    #[error("{0}")]
    Width(String),
    #[error(transparent)]
    Plugin(#[from] PluginError),
}

/// Something the UI may want to react to, returned by [`Engine::idle`].
#[derive(Clone, Debug, PartialEq)]
pub enum EngineEvent {
    /// A parameter was changed from the plugin's own editor.
    ParamChanged {
        slot: SlotId,
        id: u32,
        value: f64,
    },
    /// A control took the MIDI or OSC message it was learning.
    ControlLearned {
        control: crate::session::ControlId,
    },
    /// Quick Assign linked a control and a parameter in the active map.
    QuickAssigned {
        control: crate::session::ControlId,
        target: ControlTarget,
    },
    /// A plugin's parameter list or many of its values changed.
    ParamsChanged {
        slot: SlotId,
    },
    EditorResized {
        slot: SlotId,
        width: u32,
        height: u32,
    },
    EditorClosed {
        slot: SlotId,
    },
    LatencyChanged {
        slot: SlotId,
    },
    PluginRestarted {
        slot: SlotId,
    },
    MidiLearned {
        mapping: MidiMapping,
    },
    SnapshotRecalled {
        snapshot: SnapshotId,
    },
    CueFired {
        list: CueListId,
        cue: CueId,
    },
    Error(String),
}

/// A plugin in a chain.
pub struct Slot {
    id: SlotId,
    descriptor: PluginDescriptor,
    /// A name of its own, shown instead of the plugin's.
    label: Option<String>,
    bypass: bool,
    /// Processing switched off: not activated, not in the graph.
    off: bool,
    /// Output silenced, still running.
    mute: bool,
    snapshot_safe: bool,
    midi_mute: bool,
    /// Its own snapshots, and the one recalled or stored last.
    snapshots: Vec<PluginSnapshot>,
    active_snapshot: Option<PluginSnapshotId>,
    instance: Option<Box<dyn PluginInstance>>,
    /// The plugin's state as last saved or opened: what is written when the
    /// plugin cannot give its state (or is missing on this computer), so
    /// saving the session again never loses it.
    saved_state: Option<Vec<u8>>,
    /// The state the plugin was left with when it could not take back its
    /// saved one. While it still has exactly that (nobody changed it), the
    /// saved state is written again rather than these defaults.
    unrestored: Option<Vec<u8>>,
    shared: Option<Arc<SlotShared>>,
    param_tx: Option<Producer<Event>>,
    /// Parameter events that did not fit into the queue yet.
    pending: VecDeque<Event>,
    restarting: bool,
    error: Option<String>,
    latency: u32,
    /// Sidechain channels the plugin offers on a chain of this width.
    sidechain_inputs: usize,
    /// The chain widths the plugin can run at, as it said when it was
    /// loaded; `None` if it could not say.
    widths: Option<Widths>,
    /// Whether it can take one channel in and give two out, as it said.
    widens: Option<bool>,
    /// Where it is running in its chain (channels in and out), while it is.
    place: Option<Place>,
}

impl Engine {
    /// Give anything loaded with the same id as another of its kind a new
    /// id: cue lists, cues (a repeated cue id made GO loop), snapshots,
    /// controllers, their controls and maps. Chains and plugins are seen to
    /// as they are built.
    fn renumber_repeats(&mut self, warnings: &mut Vec<String>) {
        // New ids come from a local counter, written back at the end, so
        // the walks below can hold the lists they change.
        let mut next_id = self.next_id;
        let mut repeats = 0usize;
        let mut fresh = || {
            let id = next_id;
            next_id = next_id.saturating_add(1);
            id
        };

        let mut lists = HashSet::new();
        let mut cues = HashSet::new();
        for list in &mut self.cue_lists {
            if !lists.insert(list.id) {
                list.id = CueListId(fresh());
                lists.insert(list.id);
                repeats += 1;
            }
            for cue in &mut list.cues {
                cue.walk_mut(&mut |c| {
                    if !cues.insert(c.id) {
                        c.id = CueId(fresh());
                        cues.insert(c.id);
                        repeats += 1;
                    }
                });
            }
        }
        let mut snapshots = HashSet::new();
        for snapshot in &mut self.snapshots {
            if !snapshots.insert(snapshot.id) {
                snapshot.id = SnapshotId(fresh());
                snapshots.insert(snapshot.id);
                repeats += 1;
            }
        }
        let mut controllers = HashSet::new();
        let mut controls = HashSet::new();
        for controller in &mut self.controllers {
            if !controllers.insert(controller.id) {
                controller.id = crate::session::ControllerId(fresh());
                controllers.insert(controller.id);
                repeats += 1;
            }
            for control in &mut controller.controls {
                if !controls.insert(control.id) {
                    control.id = crate::session::ControlId(fresh());
                    controls.insert(control.id);
                    repeats += 1;
                }
            }
        }
        let mut maps = HashSet::new();
        for map in &mut self.controller_maps {
            if !maps.insert(map.id) {
                map.id = crate::session::ControllerMapId(fresh());
                maps.insert(map.id);
                repeats += 1;
            }
        }
        self.next_id = next_id;
        if repeats > 0 {
            warnings.push(format!(
                "{repeats} cue(s), snapshot(s) or controller item(s) had the same id as another \
                 in the file and were given new ones"
            ));
        }
    }
}

/// Where a MIDI learn mapping that acts as a button is: held down, and
/// switched on (for a toggle).
#[derive(Clone, Copy, Debug, Default)]
struct MappingState {
    held: bool,
    on: bool,
}

/// Where a continuous value driving a one-shot action comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum OneShotSource {
    Mapping(MidiTrigger),
    Control(crate::session::ControlId),
}

/// A route's gain as a factor, never above the most any gain in the
/// program can be (+24 dB): a damaged file's +300 dB route would otherwise
/// reach the outputs as is.
fn route_gain(db: f32) -> f32 {
    db_to_gain(db.min(crate::util::GAIN_MAX_DB))
}

/// The most latency a plugin is believed: four seconds at 192 kHz. A buggy
/// plugin reporting billions of samples would otherwise have its chain
/// delayed by hours, or a delay line of gigabytes allocated mid-show.
pub const MAX_PLUGIN_LATENCY: u32 = 4 * 192_000;

fn sane_latency(reported: u32, plugin: &str) -> u32 {
    if reported > MAX_PLUGIN_LATENCY {
        log::warn!("{plugin} reports {reported} samples of latency; taken as {MAX_PLUGIN_LATENCY}");
    }
    reported.min(MAX_PLUGIN_LATENCY)
}

impl Slot {
    fn new(id: SlotId, descriptor: PluginDescriptor) -> Self {
        Self {
            id,
            descriptor,
            label: None,
            bypass: false,
            off: false,
            mute: false,
            snapshot_safe: false,
            midi_mute: false,
            snapshots: Vec::new(),
            active_snapshot: None,
            instance: None,
            saved_state: None,
            unrestored: None,
            shared: None,
            param_tx: None,
            pending: VecDeque::new(),
            restarting: false,
            error: None,
            latency: 0,
            sidechain_inputs: 0,
            widths: None,
            widens: None,
            place: None,
        }
    }

    /// Give the slot its plugin, and ask which widths it can run at.
    fn set_instance(&mut self, mut instance: Box<dyn PluginInstance>) {
        self.widths = instance.channel_widths();
        if self.widths.is_some() {
            self.descriptor.widths = self.widths;
        }
        self.widens = instance.widens();
        if self.widens.is_some() {
            self.descriptor.widens = self.widens;
        }
        self.instance = Some(instance);
    }

    /// Whether it can take one channel in and give two out, if it said.
    pub fn widens(&self) -> Option<bool> {
        self.widens
    }

    /// What a layout plan needs to know about it.
    pub fn caps(&self) -> SlotCaps {
        SlotCaps {
            id: self.id,
            name: self.descriptor.name.clone(),
            widths: self.widths,
            widens: self.widens,
        }
    }

    /// The chain widths the plugin can run at, if it said.
    pub fn widths(&self) -> Option<Widths> {
        self.widths
    }

    /// Whether the plugin can run on a chain `channels` wide; `true` when it
    /// did not say (trying is then the only way to find out).
    pub fn fits(&self, channels: usize) -> bool {
        self.widths.is_none_or(|w| w.contains(channels))
    }

    pub fn id(&self) -> SlotId {
        self.id
    }

    pub fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }

    /// The name it was given, if any.
    pub fn label(&self) -> Option<&str> {
        self.label.as_deref()
    }

    /// What it is called: the name it was given, or the plugin's.
    pub fn name(&self) -> &str {
        self.label.as_deref().unwrap_or(&self.descriptor.name)
    }

    pub fn bypass(&self) -> bool {
        self.bypass
    }

    /// Whether its processing is switched off.
    pub fn off(&self) -> bool {
        self.off
    }

    /// Whether its output is silenced.
    pub fn mute(&self) -> bool {
        self.mute
    }

    /// Its own snapshots, in order.
    pub fn plugin_snapshots(&self) -> &[PluginSnapshot] {
        &self.snapshots
    }

    /// The one of its snapshots recalled or stored last.
    pub fn active_snapshot(&self) -> Option<PluginSnapshotId> {
        self.active_snapshot
    }

    pub fn snapshot_safe(&self) -> bool {
        self.snapshot_safe
    }

    /// Whether MIDI routes start no new notes on it (its own setting; its
    /// chain can be MIDI muted too).
    pub fn midi_mute(&self) -> bool {
        self.midi_mute
    }

    /// False if the plugin could not be found or instantiated; the slot is
    /// then a placeholder that keeps its saved state.
    pub fn is_loaded(&self) -> bool {
        self.instance.is_some()
    }

    /// True while the plugin is part of the audio signal path.
    pub fn is_active(&self) -> bool {
        self.shared.is_some()
    }

    pub fn is_restarting(&self) -> bool {
        self.restarting
    }

    /// Why the plugin is not loaded or not active, if so.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Reported processing latency in samples.
    pub fn latency(&self) -> u32 {
        self.latency
    }

    /// How many channels of sidechain signal the plugin can take here.
    /// 0 means it has no sidechain input.
    pub fn sidechain_inputs(&self) -> usize {
        self.sidechain_inputs
    }

    /// Sidechain channels the plugin is running with: 0 unless something is
    /// connected to its sidechain.
    fn sidechain_width(&self) -> usize {
        self.shared.as_ref().map_or(0, |shared| shared.sidechain)
    }

    /// Ask the plugin how wide its sidechain is on a chain `channels` wide.
    fn probe_sidechain(&mut self, channels: usize) {
        self.sidechain_inputs = match self.instance.as_mut() {
            Some(instance) => instance.sidechain_channels(channels),
            None => 0,
        };
    }

    /// Direct access to the plugin, e.g. to open its editor.
    pub fn instance_mut(&mut self) -> Option<&mut (dyn PluginInstance + 'static)> {
        self.instance.as_deref_mut()
    }

    fn send(&mut self, event: Event) {
        let Some(tx) = self.param_tx.as_mut() else {
            // Restarting: kept for its next processor, which gets it as
            // soon as it runs (a recall that also connects a sidechain
            // restarts the plugin it sets).
            if self.restarting {
                self.backlog(event);
            }
            return;
        };
        if self.pending.is_empty() {
            if let Err(PushError::Full(event)) = tx.push(event) {
                self.pending.push_back(event);
            }
            return;
        }
        self.backlog(event);
    }

    /// Queue an event behind those already waiting. Repeated moves of one
    /// parameter are coalesced so a controller sweep cannot grow the
    /// backlog without bound.
    fn backlog(&mut self, event: Event) {
        if let (EventKind::Param { id, .. }, true) = (event.kind, self.pending.len() <= 512) {
            if let Some(slot) = self
                .pending
                .iter_mut()
                .rev()
                .find(|e| matches!(e.kind, EventKind::Param { id: other, .. } if other == id))
            {
                *slot = event;
                return;
            }
        }
        self.pending.push_back(event);
    }

    fn flush(&mut self) {
        let Some(tx) = self.param_tx.as_mut() else {
            // Kept while it restarts; gone with a plugin switched off.
            if !self.restarting {
                self.pending.clear();
            }
            return;
        };
        while let Some(event) = self.pending.pop_front() {
            if let Err(PushError::Full(event)) = tx.push(event) {
                self.pending.push_front(event);
                break;
            }
        }
    }

    /// Activate the plugin at its place in the chain (see
    /// [`Chain::plan`]). `keyed` says whether anything is connected to its
    /// sidechain: only then is it activated with one.
    fn activate(&mut self, place: Place, config: &AudioConfig, keyed: bool) {
        let channels = place.output;
        self.probe_sidechain(channels);
        // Switched off: it stays out of the signal path until it is on.
        if self.off {
            return;
        }
        let sidechain = if keyed { self.sidechain_inputs } else { 0 };
        let Some(instance) = self.instance.as_mut() else {
            return;
        };
        let result = instance.activate(&ActivateConfig {
            sample_rate: config.sample_rate,
            max_block: config.max_block,
            channels,
            input_channels: place.input,
            sidechain_channels: sidechain,
        });
        match result {
            Ok(processor) => {
                self.latency = sane_latency(instance.latency_samples(), &self.descriptor.name);
                let (shared, tx) = SlotShared::new(
                    self.id,
                    processor,
                    SlotLayout {
                        channels,
                        sidechain,
                        latency: self.latency as usize,
                    },
                    config,
                    self.bypass,
                    self.mute,
                );
                self.shared = Some(shared);
                self.param_tx = Some(tx);
                // Changes that waited while it was restarting are its
                // first: the values its editor already shows.
                self.flush();
                self.error = None;
                self.place = Some(place);
            }
            Err(err) => {
                log::error!("activating {} failed: {err}", self.descriptor.name);
                self.error = Some(err.to_string());
            }
        }
    }

    /// Deactivate immediately. Only valid when no graph references the slot.
    fn deactivate_now(&mut self) {
        self.place = None;
        self.param_tx = None;
        self.pending.clear();
        let Some(mut shared) = self.shared.take() else {
            return;
        };
        match SlotShared::take_processor(&mut shared) {
            Some(Some(processor)) => {
                if let Some(instance) = self.instance.as_mut() {
                    instance.deactivate(processor);
                }
            }
            Some(None) => {}
            None => log::error!(
                "{} is still referenced by the audio thread; skipping deactivation",
                self.descriptor.name
            ),
        }
    }
}

/// A serial chain of plugins with a gain before them, a gain after, and
/// meters at both ends.
pub struct Chain {
    id: ChainId,
    name: String,
    color: Option<ChainColor>,
    /// Channels of its output, and of its plugins (from the stereo point on,
    /// for a mono-in chain).
    channels: usize,
    /// Channels of its input: as many, or one for a mono in, stereo out
    /// chain (see [`crate::layout`]).
    input_channels: usize,
    /// Where a mono-in chain becomes as wide as its output: at this plugin,
    /// or at its output (`None`).
    stereo_from: Option<SlotId>,
    input_gain_db: f32,
    output_gain_db: f32,
    mute: bool,
    bypass: bool,
    snapshot_safe: bool,
    midi_mute: bool,
    slots: Vec<Slot>,
    shared: Option<Arc<ChainShared>>,
}

impl Chain {
    pub fn id(&self) -> ChainId {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// The colour it is known by on screen, if it has one.
    pub fn color(&self) -> Option<ChainColor> {
        self.color
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Channels of its input: as many as its width, or one when it is mono
    /// in, stereo out.
    pub fn input_channels(&self) -> usize {
        self.input_channels
    }

    pub fn shape(&self) -> Shape {
        Shape {
            input: self.input_channels,
            output: self.channels,
        }
    }

    /// Where a mono-in chain becomes as wide as its output: at this plugin,
    /// or at its output (`None`). Always `None` for any other chain.
    pub fn stereo_from(&self) -> Option<SlotId> {
        self.stereo_from.filter(|_| self.shape().widens())
    }

    fn caps(&self) -> Vec<SlotCaps> {
        self.slots.iter().map(Slot::caps).collect()
    }

    /// Where each plugin runs (channels in and out), in order, or why it
    /// cannot run there.
    pub fn plan(&self) -> Vec<Result<Place, String>> {
        layout::plan(&self.caps(), self.shape(), self.stereo_from())
    }

    /// Activate the plugin at `index` at its place in the plan, or note why
    /// it cannot run there.
    fn activate_slot(&mut self, index: usize, config: &AudioConfig, keyed: bool) {
        let place = self.plan().swap_remove(index);
        let slot = &mut self.slots[index];
        if slot.off {
            slot.probe_sidechain(self.channels);
            return;
        }
        match place {
            Ok(place) => slot.activate(place, config, keyed),
            Err(problem) => {
                slot.probe_sidechain(self.channels);
                slot.error = Some(format!("Not running: it {problem}"));
            }
        }
    }

    /// The channels a plugin at `index` has: its output's.
    fn width_at(&self, index: usize) -> usize {
        match self.plan().get(index) {
            Some(Ok(place)) => place.output,
            _ => self.channels,
        }
    }

    /// Gain applied before the first plugin, in dB.
    pub fn input_gain_db(&self) -> f32 {
        self.input_gain_db
    }

    /// Gain applied after the last plugin, in dB.
    pub fn output_gain_db(&self) -> f32 {
        self.output_gain_db
    }

    pub fn mute(&self) -> bool {
        self.mute
    }

    /// Whether every plugin of the chain is bypassed, whatever its own
    /// setting. The gains and the mute still apply.
    pub fn bypass(&self) -> bool {
        self.bypass
    }

    pub fn snapshot_safe(&self) -> bool {
        self.snapshot_safe
    }

    /// Whether MIDI routes start no new notes on any of its plugins.
    pub fn midi_mute(&self) -> bool {
        self.midi_mute
    }

    pub fn slots(&self) -> &[Slot] {
        &self.slots
    }

    /// Sum of the latencies of the plugins that are running, in samples.
    /// A bypassed plugin, or a bypassed chain, keeps its latency: bypass
    /// delays the signal it passes on by as much, so the timing never jumps.
    pub fn latency(&self) -> u32 {
        self.slots
            .iter()
            .filter(|s| s.is_active())
            .map(|s| s.latency)
            .sum()
    }

    fn make_shared(&mut self, config: &AudioConfig) {
        self.shared = Some(ChainShared::new(
            self.channels,
            self.input_channels,
            config.max_block,
            chain_gain(self.input_gain_db),
            chain_gain(self.output_gain_db),
            self.mute,
            self.bypass,
        ));
    }
}

/// When signals pass each point of the session, in samples after the
/// hardware inputs, and what latency compensation delays each route by.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Timing {
    chains: HashMap<ChainId, ChainTiming>,
    routes: HashMap<(Source, Dest), u32>,
}

/// When a chain's signal passes its input and its output, in samples after
/// the hardware inputs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChainTiming {
    /// When what reaches its first plugin left the hardware inputs: the
    /// latest of its sources, which compensation lines the others up with.
    pub input: u32,
    /// When its output leaves: its input plus its own plugins' latency.
    pub output: u32,
}

impl Timing {
    pub fn chain(&self, id: ChainId) -> ChainTiming {
        self.chains.get(&id).copied().unwrap_or_default()
    }

    /// The delay a route is given so it arrives together with the others it
    /// meets. Zero with compensation off.
    pub fn route_delay(&self, from: Source, to: Dest) -> u32 {
        self.routes.get(&(from, to)).copied().unwrap_or(0)
    }

    /// The longest delay given to any route into a chain.
    pub fn input_delay(&self, chain: ChainId) -> u32 {
        self.routes
            .iter()
            .filter(|((_, to), _)| matches!(to, Dest::Chain { chain: c, .. } if *c == chain))
            .map(|(_, delay)| *delay)
            .max()
            .unwrap_or(0)
    }
}

/// A source whose history is kept for compensated routes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SourceKey {
    Hardware(u32),
    Chain(ChainId),
}

impl SourceKey {
    fn of(source: Source) -> Self {
        match source {
            Source::Hardware { channel } => Self::Hardware(channel),
            Source::Chain { chain, .. } => Self::Chain(chain),
        }
    }
}

/// How long a change of compensation crossfades.
const COMPENSATION_FADE_SECONDS: f64 = 0.010;

/// Peak levels of a chain since they were last read. Linear, per channel.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChainMeters {
    /// What the first plugin is given: after the input gain.
    pub input: Vec<f32>,
    /// What leaves the chain: after the output gain and mute.
    pub output: Vec<f32>,
    /// Number of blocks silenced because a plugin produced invalid samples.
    pub faults: u32,
    /// Each running plugin, in chain order.
    pub plugins: Vec<PluginMeters>,
}

/// Peak levels into and out of one plugin since they were last read.
/// Linear, per chain channel. A bypassed plugin's output is its input.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginMeters {
    pub slot: SlotId,
    pub input: Vec<f32>,
    pub output: Vec<f32>,
}

/// Where a plugin's sidechain can be fed from, as one choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidechainSource {
    /// Consecutive hardware inputs starting here.
    Hardware(u32),
    /// The output of another chain.
    Chain(ChainId),
}

/// How a plugin's sidechain is fed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidechainPatch {
    /// Nothing is connected: the plugin listens to its own input.
    None,
    /// Fed the way [`Engine::set_sidechain`] connects this source.
    From(SidechainSource),
    /// Connected in some other way (see the routing matrix).
    Custom,
}

/// How a chain's hardware input or output is patched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HardwarePatch {
    /// Not connected to hardware.
    None,
    /// Connected 1:1 to consecutive hardware channels starting here.
    Consecutive(u32),
    /// Connected in some other way (see the routing matrix).
    Custom,
}

/// What a chain takes with it when it is removed (see
/// [`Engine::chain_links`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChainLinks {
    pub plugins: usize,
    /// Audio connections: patches to the hardware, feeds to and from other
    /// chains, sidechains. One each, however many channels.
    pub routes: usize,
    /// MIDI routes that play its plugins.
    pub midi_routes: usize,
    /// MIDI controls (learned, or assigned in a controller map) that drive
    /// it or its plugins.
    pub controls: usize,
}

impl ChainLinks {
    /// Nothing would go with the chain.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Whether a control drives this chain, or one of these plugins of it.
fn controls_chain(target: &ControlTarget, id: ChainId, slots: &[SlotId]) -> bool {
    match *target {
        ControlTarget::ChainInputGain { chain }
        | ControlTarget::ChainOutputGain { chain }
        | ControlTarget::ChainMute { chain }
        | ControlTarget::ChainBypass { chain }
        | ControlTarget::ChainMidiMute { chain } => chain == id,
        ControlTarget::SlotBypass { slot }
        | ControlTarget::SlotMidiMute { slot }
        | ControlTarget::SlotOff { slot }
        | ControlTarget::SlotMute { slot }
        | ControlTarget::Param { slot, .. } => slots.contains(&slot),
        _ => false,
    }
}

/// Engine status for display.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EngineStats {
    pub running: bool,
    pub config: Option<AudioConfig>,
    /// Smoothed DSP load, 0..1 (can exceed 1 when overloaded).
    pub load: f32,
    /// Worst block since the last call.
    pub load_peak: f32,
    /// Smoothed time the engine takes to process one buffer, in seconds.
    pub processing_time: f32,
    /// Slowest buffer since the last call, in seconds.
    pub processing_peak: f32,
    /// Threads processing audio: the device's own and its helpers (see
    /// [`RtProcessor::start_helpers`]).
    pub threads: usize,
    /// How long one buffer of audio lasts, in seconds: what the processing
    /// time has to stay under. Zero until audio has run.
    pub buffer_time: f32,
    /// Frames processed since the engine was started.
    pub frames_processed: u64,
}

struct Link {
    commands: Producer<RtCommand>,
    messages: Consumer<RtMessage>,
    /// Load measurements from the audio thread.
    load_samples: Consumer<LoadSample>,
    /// A graph that did not fit into the command queue yet.
    pending: Option<Box<Graph>>,
}

impl Link {
    fn send_graph(&mut self, graph: Box<Graph>) {
        // Only the newest graph matters; an unsent older one is superseded.
        self.pending = Some(graph);
        self.flush();
    }

    fn flush(&mut self) {
        if let Some(graph) = self.pending.take() {
            if let Err(PushError::Full(RtCommand::SwapGraph(graph))) =
                self.commands.push(RtCommand::SwapGraph(graph))
            {
                self.pending = Some(graph);
            }
        }
    }
}

/// A slot that left the graph and waits for the audio thread to let go.
struct Retired {
    shared: Arc<SlotShared>,
    slot: SlotId,
    /// `Some`: the slot was removed; deactivate and destroy the plugin.
    /// `None`: the slot is restarting; deactivate and activate it in place.
    instance: Option<Box<dyn PluginInstance>>,
}

/// The engine. See the module documentation.
pub struct Engine {
    loader: Box<dyn PluginLoader>,
    name: String,
    chains: Vec<Chain>,
    routes: Vec<Route>,
    snapshots: Vec<Snapshot>,
    snapshot_folders: Vec<SnapshotFolder>,
    /// The filter new snapshots start with.
    default_snapshot_filter: SnapshotFilter,
    snapshot_options: SnapshotOptions,
    /// Settings of another kind of plugin may be put on a plugin.
    settings_across_kinds: bool,
    /// OSC control, and the messages send-OSC cues have to send.
    osc_settings: crate::remote::OscSettings,
    osc_out: Vec<(crate::remote::OscDestination, crate::osc::OscMessage)>,
    /// Snapshot recalls so far: a recall of the same snapshot again is
    /// news to a controller too.
    snapshot_recalls: u64,
    /// Hardware controllers, the maps of what their controls drive, the
    /// map in use, and the control that follows the parameter clicked last.
    controllers: Vec<crate::controllers::Controller>,
    controller_maps: Vec<crate::controllers::ControllerMap>,
    active_map: Option<crate::session::ControllerMapId>,
    touch_turn: Option<crate::session::ControlId>,
    /// The chain kept in view beside the others (see
    /// [`Session::pinned_chain`]).
    pinned_chain: Option<ChainId>,
    control_runtime: controller_runtime::ControlRuntime,
    /// Values of the parameters controls drive, kept for feedback.
    param_cache: HashMap<(SlotId, u32), f32>,
    /// Whether each continuous source of a one-shot action (a pedal on
    /// GO) is past its middle: it fires on the way up only.
    one_shot_high: HashMap<(OneShotSource, ControlTarget), bool>,
    /// Targets a controller's control drove from the MIDI message being
    /// handled, which MIDI learn mappings of it then leave alone.
    driven: Vec<ControlTarget>,
    /// Held and toggled state of MIDI learn mappings that act as buttons.
    mapping_state: HashMap<(MidiTrigger, ControlTarget), MappingState>,
    /// The time signature, following a MIDI clock, tap tempo's settings.
    time_signature: crate::transport::TimeSignature,
    midi_clock: crate::transport::MidiClockSettings,
    clock_state: transport_runtime::ClockRuntime,
    tap: crate::transport::TapSettings,
    cue_lists: Vec<CueList>,
    /// The list GO, the keyboard and MIDI controls act on.
    armed_list: Option<CueListId>,
    /// Where each list has got to.
    cue_state: HashMap<CueListId, cue_runtime::ListState>,
    /// The waits and fades cues have going on.
    player: cue_runtime::CuePlayer,
    clock: Clock,
    /// The snapshot recalled last, by any route.
    last_recalled: Option<SnapshotId>,
    mappings: Vec<MidiMapping>,
    learn: Option<ControlTarget>,
    midi_routes: Vec<MidiRoute>,
    /// Each MIDI route's state on the audio thread, kept for as long as the
    /// route exists.
    midi_route_cells: HashMap<MidiRouteId, Arc<MidiRouteShared>>,
    midi_input: MidiInput,
    midi_output: MidiOutput,
    /// Names given to MIDI devices, by port name.
    midi_port_labels: std::collections::BTreeMap<String, String>,
    recall_mode: RecallMode,
    latency_compensation: bool,
    /// The histories the graph on the audio thread reads compensated routes
    /// from, and the delay each route was last given, so a change can be
    /// crossfaded and a history carried on.
    histories: HashMap<SourceKey, Arc<History>>,
    route_delays: HashMap<(Source, Dest), usize>,
    next_id: u64,
    config: Option<AudioConfig>,
    link: Option<Link>,
    retired: Vec<Retired>,
    shared: Arc<EngineShared>,
    events: Vec<EngineEvent>,
    taps: Vec<Instant>,
    /// The recorded DSP load timeline.
    load_history: LoadHistory,
    modified: bool,
    /// > 0 while a multi-step edit is in progress; graph commits are deferred.
    batch: u32,
    commit_needed: bool,
}

impl Engine {
    pub fn new(loader: Box<dyn PluginLoader>) -> Self {
        Self {
            loader,
            name: String::new(),
            chains: Vec::new(),
            routes: Vec::new(),
            snapshots: Vec::new(),
            snapshot_folders: Vec::new(),
            default_snapshot_filter: SnapshotFilter::default(),
            snapshot_options: SnapshotOptions::default(),
            settings_across_kinds: false,
            osc_settings: Default::default(),
            osc_out: Vec::new(),
            snapshot_recalls: 0,
            controllers: Vec::new(),
            controller_maps: Vec::new(),
            active_map: None,
            touch_turn: None,
            pinned_chain: None,
            control_runtime: Default::default(),
            param_cache: HashMap::new(),
            one_shot_high: HashMap::new(),
            driven: Vec::new(),
            mapping_state: HashMap::new(),
            time_signature: Default::default(),
            midi_clock: Default::default(),
            clock_state: Default::default(),
            tap: Default::default(),
            cue_lists: Vec::new(),
            armed_list: None,
            cue_state: HashMap::new(),
            player: cue_runtime::CuePlayer::default(),
            clock: Box::new(Instant::now),
            last_recalled: None,
            mappings: Vec::new(),
            learn: None,
            midi_routes: Vec::new(),
            midi_route_cells: HashMap::new(),
            midi_input: MidiInput::new(),
            midi_output: MidiOutput::new(),
            midi_port_labels: Default::default(),
            recall_mode: RecallMode::default(),
            latency_compensation: true,
            histories: HashMap::new(),
            route_delays: HashMap::new(),
            next_id: 1,
            config: None,
            link: None,
            retired: Vec::new(),
            shared: Arc::new(EngineShared::default()),
            events: Vec::new(),
            taps: Vec::new(),
            load_history: LoadHistory::default(),
            modified: false,
            batch: 0,
            commit_needed: false,
        }
    }

    // --- lifecycle ---------------------------------------------------------

    /// Activate every plugin for `config` and return the audio-thread half.
    ///
    /// Move the returned [`RtProcessor`] into the audio callback. To change
    /// the configuration, drop the processor, call [`stop`](Self::stop) and
    /// start again.
    pub fn start(&mut self, config: AudioConfig) -> Result<RtProcessor, EngineError> {
        if self.link.is_some() {
            return Err(EngineError::AlreadyRunning);
        }
        assert!(config.max_block > 0, "max_block must be positive");
        assert!(config.sample_rate > 0.0, "sample_rate must be positive");
        self.config = Some(config);
        let keyed = self.keyed_slots();
        for chain in &mut self.chains {
            chain.make_shared(&config);
            for index in 0..chain.slots.len() {
                let keyed = keyed.contains(&chain.slots[index].id);
                chain.activate_slot(index, &config, keyed);
            }
        }
        let (command_tx, command_rx) = RingBuffer::new(16);
        let (message_tx, message_rx) = RingBuffer::new(8192);
        // Ten samples a second: room for several minutes of a control thread
        // that is not calling `idle`, after which samples merge (see
        // `LoadMeter`).
        let (load_tx, load_rx) = RingBuffer::new(4096);
        let graph = Box::new(self.build_graph());
        let midi_rx = self.midi_input.connect();
        let midi_tx = self.midi_output.connect();
        self.link = Some(Link {
            commands: command_tx,
            messages: message_rx,
            load_samples: load_rx,
            pending: None,
        });
        self.commit_needed = false;
        self.load_history.mark(
            MarkerKind::AudioStarted,
            format!(
                "Audio started · {} Hz · {} in / {} out",
                config.sample_rate, config.inputs, config.outputs
            ),
        );
        Ok(RtProcessor::new(
            graph,
            command_rx,
            message_tx,
            (midi_rx, midi_tx),
            load_tx,
            self.shared.clone(),
            config,
        ))
    }

    /// Deactivate every plugin. The [`RtProcessor`] must have been dropped.
    pub fn stop(&mut self) -> Result<(), EngineError> {
        if self.link.is_none() {
            return Ok(());
        }
        if self.shared.rt_alive.load(Ordering::Acquire) {
            return Err(EngineError::StillRunning);
        }
        // Keep what the audio thread measured before it stopped.
        if let Some(link) = self.link.as_mut() {
            while let Ok(sample) = link.load_samples.pop() {
                self.load_history.push(sample);
            }
        }
        // Dropping the queues drops any graphs still travelling in them, so
        // from here on the control thread holds the only references.
        self.link = None;
        self.midi_input.disconnect();
        self.midi_output.disconnect();
        self.finish_retired(false);
        self.histories.clear();
        self.route_delays.clear();
        for chain in &mut self.chains {
            chain.shared = None;
            for slot in &mut chain.slots {
                slot.deactivate_now();
            }
        }
        self.config = None;
        self.shared.load.set(0.0);
        self.shared.load_peak.set(0.0);
        self.shared.block_time.set(0.0);
        self.shared.block_time_peak.set(0.0);
        self.shared.block_budget.set(0.0);
        Ok(())
    }

    pub fn is_running(&self) -> bool {
        self.link.is_some()
    }

    pub fn config(&self) -> Option<&AudioConfig> {
        self.config.as_ref()
    }

    pub fn stats(&self) -> EngineStats {
        EngineStats {
            running: self.shared.rt_alive.load(Ordering::Relaxed),
            config: self.config,
            load: self.shared.load.get(),
            load_peak: self.shared.load_peak.swap(0.0),
            processing_time: self.shared.block_time.get(),
            processing_peak: self.shared.block_time_peak.swap(0.0),
            buffer_time: self.shared.block_budget.get(),
            threads: self.shared.threads.load(Ordering::Relaxed),
            frames_processed: self.shared.sample_pos.load(Ordering::Relaxed),
        }
    }

    /// The recorded timeline of DSP load, with markers for the events worth
    /// correlating it with. Updated by [`idle`](Self::idle).
    pub fn load_history(&self) -> &LoadHistory {
        &self.load_history
    }

    /// Put a marker on the load timeline at the current time. The engine
    /// marks audio starts, snapshot recalls and cues itself; use this for
    /// what only the application knows about (device dropouts).
    pub fn mark_load(&mut self, kind: MarkerKind, label: impl Into<String>) {
        self.load_history.mark(kind, label);
    }

    /// Forget the recorded load timeline.
    pub fn clear_load_history(&mut self) {
        self.load_history.clear();
    }

    /// Run housekeeping and collect events. Call this regularly (every UI
    /// frame, or every few milliseconds when headless) on the main thread.
    pub fn idle(&mut self) -> Vec<EngineEvent> {
        // Cues waiting for their moment, and fades on their way.
        self.advance_cues();
        self.check_clock_drift();
        // Messages from the audio thread.
        if let Some(link) = self.link.as_mut() {
            link.flush();
            while let Ok(sample) = link.load_samples.pop() {
                self.load_history.push(sample);
            }
            while let Ok(message) = link.messages.pop() {
                match message {
                    RtMessage::GraphRetired(graph) => drop(graph),
                    RtMessage::PluginEvent { slot, event } => {
                        if let EventKind::Param { id, value } = event.kind {
                            self.events
                                .push(EngineEvent::ParamChanged { slot, id, value });
                        }
                    }
                }
            }
        }

        // Slots the audio thread has let go of.
        if self.finish_retired(true) {
            self.commit();
        }

        // Plugin main-thread work.
        let mut plugin_events = Vec::new();
        let mut touched = Vec::new();
        let mut restart = Vec::new();
        for chain in &mut self.chains {
            for slot in &mut chain.slots {
                slot.flush();
                let Some(instance) = slot.instance.as_mut() else {
                    continue;
                };
                plugin_events.clear();
                instance.idle(&mut plugin_events);
                for event in plugin_events.drain(..) {
                    let id = slot.id;
                    match event {
                        PluginEvent::ParamChanged { id: param, value } => {
                            self.events.push(EngineEvent::ParamChanged {
                                slot: id,
                                id: param,
                                value,
                            });
                            touched.push((id, param));
                            self.modified = true;
                        }
                        PluginEvent::ParamsChanged => {
                            self.events.push(EngineEvent::ParamsChanged { slot: id });
                            self.modified = true;
                        }
                        PluginEvent::LatencyChanged => {
                            slot.latency =
                                sane_latency(instance.latency_samples(), &slot.descriptor.name);
                            self.events.push(EngineEvent::LatencyChanged { slot: id });
                        }
                        PluginEvent::RestartRequested => restart.push(id),
                        PluginEvent::EditorResized { width, height } => {
                            self.events.push(EngineEvent::EditorResized {
                                slot: id,
                                width,
                                height,
                            })
                        }
                        PluginEvent::EditorClosed => {
                            self.events.push(EngineEvent::EditorClosed { slot: id })
                        }
                    }
                }
            }
        }
        for slot in restart {
            let _ = self.restart_plugin(slot);
        }
        // Parameters changed in plugins' editors: for Touch'n turn and
        // Quick Assign. Then the hardware is shown where things are.
        for (slot, param) in touched {
            self.param_touched(slot, param);
        }
        self.controller_feedback();

        std::mem::take(&mut self.events)
    }

    // --- session-level properties -------------------------------------------

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn set_name(&mut self, name: impl Into<String>) {
        self.name = name.into();
        self.modified = true;
    }

    /// True if the session changed since it was last loaded or saved.
    pub fn is_modified(&self) -> bool {
        self.modified
    }

    pub fn clear_modified(&mut self) {
        self.modified = false;
    }

    pub fn tempo(&self) -> f64 {
        self.shared.tempo_bpm.get()
    }

    pub fn set_tempo(&mut self, bpm: f64) {
        self.shared.tempo_bpm.set(bpm.clamp(20.0, 400.0));
        self.update_beat_offset();
        self.modified = true;
    }

    /// Register a tap: the tempo follows the average of the last taps, from
    /// the second tap on or once there are enough (tap settings).
    pub fn tap_tempo(&mut self) {
        let now = (self.clock)();
        self.tap_tempo_at(now);
    }

    fn tap_tempo_at(&mut self, now: Instant) {
        // Stopping for three seconds starts afresh.
        if let Some(last) = self.taps.last() {
            if now.saturating_duration_since(*last) > Duration::from_secs(3) {
                self.taps.clear();
            }
        }
        self.taps.push(now);
        let average = self.tap.average.max(2) as usize;
        while self.taps.len() > average {
            self.taps.remove(0);
        }
        let needed = if self.tap.wait { average } else { 2 };
        if self.taps.len() >= needed {
            let span = now.saturating_duration_since(self.taps[0]).as_secs_f64();
            let interval = span / (self.taps.len() - 1) as f64;
            if interval > 0.0 {
                self.set_tempo(60.0 / interval);
            }
        }
    }

    pub fn recall_mode(&self) -> RecallMode {
        self.recall_mode
    }

    /// Whether signals that meet are lined up: see [`Engine::timing`].
    pub fn latency_compensation(&self) -> bool {
        self.latency_compensation
    }

    pub fn set_latency_compensation(&mut self, on: bool) {
        if self.latency_compensation != on {
            self.latency_compensation = on;
            self.modified = true;
            self.commit();
        }
    }

    /// When signals pass each point of the session, and what latency
    /// compensation delays each route by.
    ///
    /// Wherever signals meet (a chain's input, a hardware output, a plugin's
    /// sidechain), the ones that went through less plugin latency are
    /// delayed to arrive with the latest, so parallel chains sum without
    /// comb filtering. Nothing is made later than it has to be: the slowest
    /// path into each point gets no delay, and a sidechain key is only ever
    /// delayed, never made to hold up its chain.
    pub fn timing(&self) -> Timing {
        let mut timing = Timing::default();
        let output_of = |source: Source, timing: &Timing| -> Option<u32> {
            match source {
                Source::Hardware { .. } => Some(0),
                Source::Chain { chain, .. } => timing.chains.get(&chain).map(|t| t.output),
            }
        };
        let mut delays: Vec<((Source, Dest), u32)> = Vec::new();
        for ci in self.processing_order() {
            let chain = &self.chains[ci];
            let into: Vec<(Route, u32)> = self
                .routes
                .iter()
                .filter(|r| matches!(r.to, Dest::Chain { chain: c, .. } if c == chain.id))
                .filter_map(|r| Some((*r, output_of(r.from, &timing)?)))
                .collect();
            let input = into.iter().map(|(_, at)| *at).max().unwrap_or(0);
            for (route, at) in &into {
                delays.push(((route.from, route.to), input - at));
            }
            // A key lines up with the signal at the plugin it keys.
            let mut at_slot = input;
            for slot in &chain.slots {
                for route in self
                    .routes
                    .iter()
                    .filter(|r| matches!(r.to, Dest::Sidechain { slot: s, .. } if s == slot.id))
                {
                    if let Some(at) = output_of(route.from, &timing) {
                        delays.push(((route.from, route.to), at_slot.saturating_sub(at)));
                    }
                }
                if slot.is_active() {
                    at_slot += slot.latency;
                }
            }
            timing.chains.insert(
                chain.id,
                ChainTiming {
                    input,
                    output: input + chain.latency(),
                },
            );
        }
        let mut outputs: HashMap<u32, Vec<(Route, u32)>> = HashMap::new();
        for route in &self.routes {
            if let Dest::Hardware { channel } = route.to {
                if let Some(at) = output_of(route.from, &timing) {
                    outputs.entry(channel).or_default().push((*route, at));
                }
            }
        }
        for into in outputs.values() {
            let latest = into.iter().map(|(_, at)| *at).max().unwrap_or(0);
            for (route, at) in into {
                delays.push(((route.from, route.to), latest - at));
            }
        }
        if self.latency_compensation {
            timing.routes = delays.into_iter().collect();
        }
        timing
    }

    pub fn set_recall_mode(&mut self, mode: RecallMode) {
        self.recall_mode = mode;
        self.modified = true;
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        // Saturating: a file with an absurd id must not make the counter
        // wrap round to ids already in use (or panic in a debug build).
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    // --- chains ---------------------------------------------------------------

    pub fn chains(&self) -> &[Chain] {
        &self.chains
    }

    pub fn chain(&self, id: ChainId) -> Option<&Chain> {
        self.chains.iter().find(|c| c.id == id)
    }

    fn chain_index(&self, id: ChainId) -> Result<usize, EngineError> {
        self.chains
            .iter()
            .position(|c| c.id == id)
            .ok_or(EngineError::NoSuchChain(id))
    }

    pub fn add_chain(&mut self, name: impl Into<String>, channels: usize) -> ChainId {
        let id = ChainId(self.alloc_id());
        let color = Some(self.next_chain_color());
        let mut chain = Chain {
            id,
            name: name.into(),
            color,
            channels: channels.clamp(1, MAX_CHAIN_CHANNELS),
            input_channels: channels.clamp(1, MAX_CHAIN_CHANNELS),
            stereo_from: None,
            input_gain_db: 0.0,
            output_gain_db: 0.0,
            mute: false,
            bypass: false,
            snapshot_safe: false,
            midi_mute: false,
            slots: Vec::new(),
            shared: None,
        };
        if let Some(config) = self.config {
            chain.make_shared(&config);
        }
        self.chains.push(chain);
        self.modified = true;
        self.commit();
        id
    }

    /// The colour a new chain gets: the one fewest chains have, the first
    /// of them in the palette's order.
    fn next_chain_color(&self) -> ChainColor {
        ChainColor::ALL
            .into_iter()
            .min_by_key(|color| {
                self.chains
                    .iter()
                    .filter(|c| c.color == Some(*color))
                    .count()
            })
            .unwrap_or(ChainColor::Blue)
    }

    /// Give a chain a colour, or none.
    pub fn set_chain_color(
        &mut self,
        id: ChainId,
        color: Option<ChainColor>,
    ) -> Result<(), EngineError> {
        let chain = self
            .chains
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or(EngineError::NoSuchChain(id))?;
        if chain.color != color {
            chain.color = color;
            self.modified = true;
        }
        Ok(())
    }

    /// What removing a chain would take with it besides itself: its
    /// plugins, its connections (a patch or a feed counts once, however many
    /// channels it has), the MIDI routes that play its plugins, and the
    /// controls that drive it or them.
    pub fn chain_links(&self, id: ChainId) -> ChainLinks {
        let Some(chain) = self.chains.iter().find(|c| c.id == id) else {
            return ChainLinks::default();
        };
        let slot_ids: Vec<SlotId> = chain.slots.iter().map(|s| s.id).collect();
        let ours = |slot: &SlotId| slot_ids.contains(slot);
        // Each connection by what is at its other end.
        let mut connections = std::collections::HashSet::new();
        for route in &self.routes {
            let from_us = matches!(route.from, Source::Chain { chain, .. } if chain == id);
            let to_us = match route.to {
                Dest::Chain { chain, .. } => chain == id,
                Dest::Sidechain { slot, .. } => ours(&slot),
                Dest::Hardware { .. } => false,
            };
            if !(from_us || to_us) {
                continue;
            }
            let from = match route.from {
                Source::Hardware { .. } => None,
                Source::Chain { chain, .. } => Some(chain),
            };
            let to = match route.to {
                Dest::Hardware { .. } => (0, None, None),
                Dest::Chain { chain, .. } => (1, Some(chain), None),
                Dest::Sidechain { slot, .. } => (2, None, Some(slot)),
            };
            connections.insert((from, to));
        }
        let midi_routes = self
            .midi_routes
            .iter()
            .filter(|r| {
                r.to.slot().is_some_and(|s| ours(&s)) || r.from.slot().is_some_and(|s| ours(&s))
            })
            .count();
        let drives = |target: &ControlTarget| controls_chain(target, id, &slot_ids);
        let controls = self.mappings.iter().filter(|m| drives(&m.target)).count()
            + self
                .controller_maps
                .iter()
                .flat_map(|map| &map.assignments)
                .filter(|a| drives(&a.target))
                .count();
        ChainLinks {
            plugins: slot_ids.len(),
            routes: connections.len(),
            midi_routes,
            controls,
        }
    }

    pub fn remove_chain(&mut self, id: ChainId) -> Result<(), EngineError> {
        let index = self.chain_index(id)?;
        let chain = self.chains.remove(index);
        let slot_ids: Vec<SlotId> = chain.slots.iter().map(|s| s.id).collect();
        for slot in chain.slots {
            self.retire_slot(slot);
        }
        self.routes.retain(|r| {
            !matches!(r.from, Source::Chain { chain, .. } if chain == id)
                && !matches!(r.to, Dest::Chain { chain, .. } if chain == id)
                && !matches!(r.to, Dest::Sidechain { slot, .. } if slot_ids.contains(&slot))
        });
        // A plugin elsewhere may have been keyed from this chain.
        self.sync_sidechains();
        self.drop_midi_routes_to(&slot_ids);
        let gone = |target: &ControlTarget| controls_chain(target, id, &slot_ids);
        self.mappings.retain(|m| !gone(&m.target));
        // Controller maps' assignments drive nothing once it is gone.
        for map in &mut self.controller_maps {
            map.assignments.retain(|a| !gone(&a.target));
        }
        if self.pinned_chain == Some(id) {
            self.pinned_chain = None;
        }
        self.tidy_snapshot_filters();
        self.modified = true;
        self.commit();
        Ok(())
    }

    /// The chain kept in view beside the others, if it is still there.
    pub fn pinned_chain(&self) -> Option<ChainId> {
        self.pinned_chain
            .filter(|id| self.chains.iter().any(|c| c.id == *id))
    }

    /// Keep a chain in view beside the others, or none. Kept in the session.
    pub fn set_pinned_chain(&mut self, id: Option<ChainId>) -> Result<(), EngineError> {
        if let Some(id) = id {
            self.chain_index(id)?;
        }
        if self.pinned_chain != id {
            self.pinned_chain = id;
            self.modified = true;
        }
        Ok(())
    }

    pub fn rename_chain(
        &mut self,
        id: ChainId,
        name: impl Into<String>,
    ) -> Result<(), EngineError> {
        let index = self.chain_index(id)?;
        self.chains[index].name = name.into();
        self.modified = true;
        Ok(())
    }

    /// Move a chain to a new position in the display order.
    pub fn move_chain(&mut self, id: ChainId, to_index: usize) -> Result<(), EngineError> {
        let index = self.chain_index(id)?;
        let chain = self.chains.remove(index);
        let to_index = to_index.min(self.chains.len());
        self.chains.insert(to_index, chain);
        self.modified = true;
        self.commit();
        Ok(())
    }

    /// Set the gain applied before a chain's plugins, in dB. The bottom of
    /// the range is silence.
    pub fn set_chain_input_gain_db(
        &mut self,
        id: ChainId,
        gain_db: f32,
    ) -> Result<(), EngineError> {
        let index = self.chain_index(id)?;
        let chain = &mut self.chains[index];
        chain.input_gain_db = clamp_gain_db(gain_db);
        if let Some(shared) = &chain.shared {
            shared.input_gain.set(chain_gain(chain.input_gain_db));
        }
        self.modified = true;
        Ok(())
    }

    /// Set the gain applied after a chain's plugins, in dB. The bottom of
    /// the range is silence.
    pub fn set_chain_output_gain_db(
        &mut self,
        id: ChainId,
        gain_db: f32,
    ) -> Result<(), EngineError> {
        let index = self.chain_index(id)?;
        let chain = &mut self.chains[index];
        chain.output_gain_db = clamp_gain_db(gain_db);
        if let Some(shared) = &chain.shared {
            shared.output_gain.set(chain_gain(chain.output_gain_db));
        }
        self.modified = true;
        Ok(())
    }

    pub fn set_chain_mute(&mut self, id: ChainId, mute: bool) -> Result<(), EngineError> {
        let index = self.chain_index(id)?;
        let chain = &mut self.chains[index];
        chain.mute = mute;
        if let Some(shared) = &chain.shared {
            shared.mute.store(mute, Ordering::Relaxed);
        }
        self.modified = true;
        Ok(())
    }

    /// Bypass every plugin of a chain, or put them back in. Each plugin keeps
    /// its own bypass, which applies again when the chain is put back in.
    pub fn set_chain_bypass(&mut self, id: ChainId, bypass: bool) -> Result<(), EngineError> {
        let index = self.chain_index(id)?;
        let chain = &mut self.chains[index];
        chain.bypass = bypass;
        if let Some(shared) = &chain.shared {
            shared.bypass.store(bypass, Ordering::Relaxed);
        }
        self.modified = true;
        Ok(())
    }

    pub fn set_chain_snapshot_safe(&mut self, id: ChainId, safe: bool) -> Result<(), EngineError> {
        let index = self.chain_index(id)?;
        self.chains[index].snapshot_safe = safe;
        self.modified = true;
        Ok(())
    }

    /// Change the width of a chain. Its plugins are restarted with the new
    /// channel count and routes to channels that no longer exist are removed.
    pub fn set_chain_channels(&mut self, id: ChainId, channels: usize) -> Result<(), EngineError> {
        self.set_chain_shape(id, Shape::even(channels))
    }

    /// Make a chain as wide in as out (`Shape::even`), or one channel in and
    /// wider out (`Shape::mono_in`). Refused if a plugin on it could not run
    /// at its place in the new shape, naming the plugin. A chain made mono
    /// in from as wide in as out becomes wide at its first plugin, so every
    /// plugin keeps its width.
    pub fn set_chain_shape(&mut self, id: ChainId, shape: Shape) -> Result<(), EngineError> {
        let index = self.chain_index(id)?;
        let channels = shape.output.clamp(1, MAX_CHAIN_CHANNELS);
        let input = if shape.input < channels { 1 } else { channels };
        let shape = Shape {
            input,
            output: channels,
        };
        let chain = &self.chains[index];
        if chain.shape() == shape {
            return Ok(());
        }
        let stereo_from = if !shape.widens() {
            None
        } else if chain.shape().widens() {
            chain.stereo_from
        } else {
            chain.slots.first().map(|s| s.id)
        };
        // Every plugin on it has to be able to run at its place.
        let problem = if shape.widens() {
            let caps = chain.caps();
            layout::first_problem(&caps, &layout::plan(&caps, shape, stereo_from))
                .map(|p| format!("{} can't be mono in, stereo out: {p}.", chain.name))
        } else {
            Self::width_change_problem(chain, channels)
        };
        if let Some(problem) = problem {
            return Err(EngineError::Width(problem));
        }
        let config = self.config;
        let chain = &mut self.chains[index];
        for slot in &mut chain.slots {
            Self::take_out_of_graph(slot, &mut self.retired);
        }
        chain.channels = channels;
        chain.input_channels = input;
        chain.stereo_from = stereo_from;
        // A plugin's sidechain may be narrower at its new width.
        let mut sidechains: Vec<(SlotId, u32)> = Vec::new();
        for slot_index in 0..chain.slots.len() {
            let width = chain.width_at(slot_index);
            let slot = &mut chain.slots[slot_index];
            slot.probe_sidechain(width);
            sidechains.push((slot.id, slot.sidechain_inputs as u32));
        }
        let (outputs, inputs) = (channels as u32, input as u32);
        self.routes.retain(|r| {
            !matches!(r.from, Source::Chain { chain, channel } if chain == id && channel >= outputs)
                && !matches!(r.to, Dest::Chain { chain, channel } if chain == id && channel >= inputs)
                && !matches!(
                    r.to,
                    Dest::Sidechain { slot, channel }
                        if sidechains.iter().any(|(id, width)| *id == slot && channel >= *width)
                )
        });
        let keyed = self.keyed_slots();
        let chain = &mut self.chains[index];
        if let Some(config) = config {
            chain.make_shared(&config);
            for slot_index in 0..chain.slots.len() {
                let slot = &chain.slots[slot_index];
                if !slot.restarting && slot.shared.is_none() {
                    let keyed = keyed.contains(&slot.id);
                    chain.activate_slot(slot_index, &config, keyed);
                }
            }
        }
        self.sync_sidechains();
        self.modified = true;
        self.commit();
        Ok(())
    }

    /// Move the stereo point of a mono-in chain: to a plugin of it, or to
    /// its output (`None`). Refused if a plugin could not run at its new
    /// place.
    pub fn set_stereo_from(
        &mut self,
        id: ChainId,
        stereo_from: Option<SlotId>,
    ) -> Result<(), EngineError> {
        let index = self.chain_index(id)?;
        let chain = &self.chains[index];
        if !chain.shape().widens() {
            return Err(EngineError::Width(format!(
                "{} is as wide in as out: it has no stereo point",
                chain.name
            )));
        }
        if let Some(slot) = stereo_from {
            if !chain.slots.iter().any(|s| s.id == slot) {
                return Err(EngineError::NoSuchSlot(slot));
            }
        }
        if chain.stereo_from == stereo_from {
            return Ok(());
        }
        let caps = chain.caps();
        let plan = layout::plan(&caps, chain.shape(), stereo_from);
        if let Some(problem) = layout::first_problem(&caps, &plan) {
            return Err(EngineError::Width(format!("{problem}.")));
        }
        self.reshape_chain(index, |chain| chain.stereo_from = stereo_from);
        Ok(())
    }

    /// Change a chain in a way that may move its plugins' places: take them
    /// out of the audio path, apply `change`, and run each again at its new
    /// place.
    fn reshape_chain(&mut self, index: usize, change: impl FnOnce(&mut Chain)) {
        let config = self.config;
        let before = self.chains[index].plan();
        change(&mut self.chains[index]);
        let chain = &mut self.chains[index];
        let after = chain.plan();
        // Only the plugins whose place changed are restarted.
        for (position, slot) in chain.slots.iter_mut().enumerate() {
            if before.get(position) != after.get(position) {
                Self::take_out_of_graph(slot, &mut self.retired);
            }
        }
        let keyed = self.keyed_slots();
        if let Some(config) = config {
            let chain = &mut self.chains[index];
            for slot_index in 0..chain.slots.len() {
                let slot = &chain.slots[slot_index];
                if !slot.restarting && slot.shared.is_none() {
                    let keyed = keyed.contains(&slot.id);
                    chain.activate_slot(slot_index, &config, keyed);
                }
            }
        }
        self.sync_sidechains();
        self.modified = true;
        self.commit();
    }

    /// Why `chain` cannot become `channels` wide, if a plugin on it cannot
    /// run at that width: the plugins, by name, and what they take.
    pub fn width_change_problem(chain: &Chain, channels: usize) -> Option<String> {
        let misfits: Vec<String> = chain
            .slots
            .iter()
            .filter_map(|slot| {
                let widths = slot.widths.filter(|w| !w.contains(channels))?;
                Some(format!("{} {}", slot.descriptor.name, widths.sentence()))
            })
            .collect();
        let width = match channels {
            1 => "mono".to_string(),
            2 => "stereo".to_string(),
            n => format!("{n} channels"),
        };
        let reasons = match misfits.as_slice() {
            [] => return None,
            [one] => one.clone(),
            [one, two] => format!("{one}, and {two}"),
            [one, two, rest @ ..] => format!("{one}, {two}, and {} more cannot", rest.len()),
        };
        Some(format!("{} can't be {width}: {reasons}.", chain.name))
    }

    /// Read and reset the peak meters of a chain and of its plugins.
    pub fn take_meters(&self, id: ChainId) -> Option<ChainMeters> {
        let chain = self.chain(id)?;
        let shared = chain.shared.as_ref()?;
        let take = |peaks: &[AtomicF32]| peaks.iter().map(|p| p.swap(0.0)).collect();
        Some(ChainMeters {
            input: take(&shared.input_peaks),
            output: take(&shared.output_peaks),
            faults: shared.faults.load(Ordering::Relaxed),
            plugins: chain
                .slots
                .iter()
                .filter_map(|slot| {
                    let shared = slot.shared.as_ref()?;
                    Some(PluginMeters {
                        slot: slot.id,
                        input: take(&shared.input_peaks),
                        output: take(&shared.output_peaks),
                    })
                })
                .collect(),
        })
    }

    // --- plugins --------------------------------------------------------------

    fn slot_pos(&self, id: SlotId) -> Result<(usize, usize), EngineError> {
        for (ci, chain) in self.chains.iter().enumerate() {
            if let Some(si) = chain.slots.iter().position(|s| s.id == id) {
                return Ok((ci, si));
            }
        }
        Err(EngineError::NoSuchSlot(id))
    }

    pub fn slot(&self, id: SlotId) -> Option<&Slot> {
        let (ci, si) = self.slot_pos(id).ok()?;
        Some(&self.chains[ci].slots[si])
    }

    pub fn slot_mut(&mut self, id: SlotId) -> Option<&mut Slot> {
        let (ci, si) = self.slot_pos(id).ok()?;
        Some(&mut self.chains[ci].slots[si])
    }

    /// The chain a slot currently sits in.
    pub fn chain_of(&self, id: SlotId) -> Option<ChainId> {
        let (ci, _) = self.slot_pos(id).ok()?;
        Some(self.chains[ci].id)
    }

    /// Instantiate a plugin and insert it into a chain (`index` `None`
    /// appends). On failure the session is unchanged.
    pub fn add_plugin(
        &mut self,
        chain: ChainId,
        index: Option<usize>,
        descriptor: &PluginDescriptor,
    ) -> Result<SlotId, EngineError> {
        let ci = self.chain_index(chain)?;
        let instance = self.loader.instantiate(descriptor)?;
        let id = SlotId(self.alloc_id());
        let mut slot = Slot::new(id, instance.descriptor().clone());
        slot.set_instance(instance);
        let target = &self.chains[ci];
        let index = index.unwrap_or(target.slots.len()).min(target.slots.len());
        // A plugin only goes where it can run at the width of its place.
        let point = Self::plan_insert(target, &slot.caps(), index).map_err(EngineError::Width)?;
        let chain = &mut self.chains[ci];
        chain.slots.insert(index, slot);
        chain.stereo_from = point;
        // How wide its sidechain is depends on its width there.
        let width = chain.width_at(index);
        chain.slots[index].probe_sidechain(width);
        self.settle_chain(ci);
        self.file_new_plugin(id);
        self.modified = true;
        self.commit();
        Ok(id)
    }

    /// Where the stereo point of `chain` is once `caps` is put at `index`,
    /// or why it can't go there (see [`layout::check_insert`]).
    fn plan_insert(chain: &Chain, caps: &SlotCaps, index: usize) -> Result<Option<SlotId>, String> {
        let shape = chain.shape();
        layout::check_insert(&chain.caps(), shape, chain.stereo_from(), caps, index).map_err(
            // The plain words of an even chain; a mono-in chain says where.
            |misfit| match (shape.widens(), misfit.id == caps.id, caps.widths) {
                (false, true, Some(widths)) => format!(
                    "{} {}: it can't go on {}, which {}.",
                    caps.name,
                    widths.sentence(),
                    chain.name,
                    chain_width_words(shape.output)
                ),
                _ => format!(
                    "{} can't go there on {}: {} {}.",
                    caps.name, chain.name, misfit.name, misfit.problem
                ),
            },
        )
    }

    /// Bring a chain's plugins in line with its plan: a plugin running at a
    /// place it no longer has is restarted at its new one (or stopped, with
    /// the reason, if it cannot run there), and one not running is started.
    fn settle_chain(&mut self, ci: usize) {
        let Some(config) = self.config else {
            // Not running: only the reasons are kept up to date.
            let plan = self.chains[ci].plan();
            for (slot, place) in self.chains[ci].slots.iter_mut().zip(plan) {
                if slot.instance.is_some() {
                    slot.error = place
                        .err()
                        .map(|problem| format!("Not running: it {problem}"));
                }
            }
            return;
        };
        let keyed = self.keyed_slots();
        let plan = self.chains[ci].plan();
        for (index, place) in plan.into_iter().enumerate() {
            let chain = &mut self.chains[ci];
            let slot = &mut chain.slots[index];
            if slot.restarting {
                // Started again once the audio thread lets go, at its place
                // then.
                continue;
            }
            match (slot.shared.is_some(), place) {
                (true, Ok(place)) if slot.place == Some(place) => {}
                (true, _) => Self::take_out_of_graph(slot, &mut self.retired),
                (false, _) => {
                    let keyed = keyed.contains(&slot.id);
                    chain.activate_slot(index, &config, keyed);
                }
            }
        }
    }

    pub fn remove_plugin(&mut self, id: SlotId) -> Result<(), EngineError> {
        let (ci, si) = self.slot_pos(id)?;
        let chain = &mut self.chains[ci];
        // The stereo point passes to the plugin after it.
        chain.stereo_from = layout::point_after_remove(&chain.caps(), chain.stereo_from, id);
        let slot = chain.slots.remove(si);
        self.retire_slot(slot);
        self.settle_chain(ci);
        self.routes
            .retain(|r| !matches!(r.to, Dest::Sidechain { slot, .. } if slot == id));
        self.drop_midi_routes_to(&[id]);
        self.mappings.retain(|m| {
            !matches!(
                m.target,
                ControlTarget::SlotBypass { slot }
                    | ControlTarget::SlotMidiMute { slot }
                    | ControlTarget::SlotOff { slot }
                    | ControlTarget::SlotMute { slot }
                    | ControlTarget::Param { slot, .. } if slot == id
            )
        });
        self.tidy_snapshot_filters();
        self.modified = true;
        self.commit();
        Ok(())
    }

    /// Move a plugin to another position, possibly in another chain.
    pub fn move_plugin(
        &mut self,
        id: SlotId,
        to_chain: ChainId,
        to_index: usize,
    ) -> Result<(), EngineError> {
        let (ci, si) = self.slot_pos(id)?;
        let to_ci = self.chain_index(to_chain)?;
        if ci != to_ci {
            // Its sidechain must not end up fed, directly or through other
            // chains, by the chain it is moving into.
            let looped = self.routes.iter().any(|r| match (r.from, r.to) {
                (Source::Chain { chain: from, .. }, Dest::Sidechain { slot, .. }) if slot == id => {
                    from == to_chain || self.reaches(to_chain, from)
                }
                _ => false,
            });
            if looped {
                return Err(EngineError::InvalidRoute(
                    "its sidechain is fed from that chain: moving it there would create a \
                     feedback loop"
                        .into(),
                ));
            }
        }
        // It only goes where it can run at the width of its place. Within
        // its own chain, a plugin that is the stereo point stays it.
        let moving = self.chains[ci].slots[si].caps();
        let point = Self::plan_insert(&self.chains[to_ci], &moving, to_index)
            .map_err(EngineError::Width)?;

        let source = &mut self.chains[ci];
        if ci != to_ci {
            source.stereo_from = layout::point_after_remove(&source.caps(), source.stereo_from, id);
        }
        let slot = source.slots.remove(si);
        let target = &mut self.chains[to_ci];
        let to_index = to_index.min(target.slots.len());
        target.slots.insert(to_index, slot);
        target.stereo_from = point;
        self.settle_chain(to_ci);
        if ci != to_ci {
            self.settle_chain(ci);
        }
        // Its sidechain may be narrower at its new width.
        let (ti, index) = self.slot_pos(id)?;
        let width = self.chains[ti].width_at(index);
        let slot = &mut self.chains[ti].slots[index];
        slot.probe_sidechain(width);
        let keys = slot.sidechain_inputs as u32;
        self.routes.retain(
            |r| !matches!(r.to, Dest::Sidechain { slot, channel } if slot == id && channel >= keys),
        );
        self.sync_sidechains();
        self.modified = true;
        self.commit();
        Ok(())
    }

    /// Put a copy of a plugin at a position, in its own chain or another:
    /// the same plugin with its complete state, bypass and snapshot safety,
    /// keyed from the same source where that is still allowed. Like a
    /// move, only onto a chain whose width it can run at. Returns the copy.
    pub fn copy_plugin(
        &mut self,
        id: SlotId,
        to_chain: ChainId,
        to_index: usize,
    ) -> Result<SlotId, EngineError> {
        let (ci, si) = self.slot_pos(id)?;
        let to_ci = self.chain_index(to_chain)?;
        // Like a move: only where it can run at the width of its place.
        let target = &self.chains[to_ci];
        let mut caps = self.chains[ci].slots[si].caps();
        caps.id = SlotId(u64::MAX);
        let point = Self::plan_insert(target, &caps, to_index).map_err(EngineError::Width)?;
        let source = &mut self.chains[ci].slots[si];
        let Some(instance) = source.instance.as_mut() else {
            return Err(EngineError::PluginMissing);
        };
        let state = instance.save_state()?;
        let descriptor = source.descriptor.clone();
        let (label, bypass, off, mute, snapshot_safe, midi_mute) = (
            source.label.clone(),
            source.bypass,
            source.off,
            source.mute,
            source.snapshot_safe,
            source.midi_mute,
        );
        let (snapshots, active) = (source.snapshots.clone(), source.active_snapshot);

        let mut instance = self.loader.instantiate(&descriptor)?;
        instance.load_state(&state)?;
        let copy = SlotId(self.alloc_id());
        let mut slot = Slot::new(copy, instance.descriptor().clone());
        slot.set_instance(instance);
        slot.label = label;
        slot.bypass = bypass;
        slot.off = off;
        slot.mute = mute;
        slot.snapshot_safe = snapshot_safe;
        slot.midi_mute = midi_mute;
        // Its snapshots come along, each with an id of its own.
        (slot.snapshots, slot.active_snapshot) = self.renumber_plugin_snapshots(snapshots, active);
        let keys: Vec<Route> = self
            .routes
            .iter()
            .filter_map(|r| match r.to {
                Dest::Sidechain { slot, channel } if slot == id => Some(Route {
                    to: Dest::Sidechain {
                        slot: copy,
                        channel,
                    },
                    ..*r
                }),
                _ => None,
            })
            .collect();

        self.begin_batch();
        let target = &mut self.chains[to_ci];
        let index = to_index.min(target.slots.len());
        target.slots.insert(index, slot);
        // The plan was made for a stand-in id; the stereo point it moved
        // to is the copy.
        target.stereo_from = point.map(|p| if p == SlotId(u64::MAX) { copy } else { p });
        let width = target.width_at(index);
        target.slots[index].probe_sidechain(width);
        // Its key comes along unless it would now feed back on itself.
        for route in keys {
            if self.validate_route(&route).is_ok() {
                self.routes.push(route);
            }
        }
        self.settle_chain(to_ci);
        self.file_new_plugin(copy);
        self.modified = true;
        self.commit_needed = true;
        self.end_batch();
        Ok(copy)
    }

    pub fn set_bypass(&mut self, id: SlotId, bypass: bool) -> Result<(), EngineError> {
        let (ci, si) = self.slot_pos(id)?;
        let slot = &mut self.chains[ci].slots[si];
        slot.bypass = bypass;
        if let Some(shared) = &slot.shared {
            shared.bypass.store(bypass, Ordering::Relaxed);
        }
        self.modified = true;
        Ok(())
    }

    /// Switch a plugin's processing off, or on again. Off, it is taken out
    /// of the signal path and stopped, so it uses nothing; the signal
    /// passes on unchanged. On again, it is started at its place.
    pub fn set_plugin_off(&mut self, id: SlotId, off: bool) -> Result<(), EngineError> {
        let (ci, si) = self.slot_pos(id)?;
        let slot = &mut self.chains[ci].slots[si];
        if slot.off == off {
            return Ok(());
        }
        slot.off = off;
        if off {
            Self::take_out_of_graph(slot, &mut self.retired);
        } else {
            self.settle_chain(ci);
        }
        self.modified = true;
        self.commit();
        Ok(())
    }

    /// Silence a plugin's output, or let it be heard again. It keeps
    /// running, so it comes back with its tails and state as they are.
    pub fn set_plugin_mute(&mut self, id: SlotId, mute: bool) -> Result<(), EngineError> {
        let (ci, si) = self.slot_pos(id)?;
        let slot = &mut self.chains[ci].slots[si];
        slot.mute = mute;
        if let Some(shared) = &slot.shared {
            shared.mute.store(mute, Ordering::Relaxed);
        }
        self.modified = true;
        Ok(())
    }

    /// Give a plugin a name of its own, or (`None`, or an empty name) go back
    /// to the plugin's.
    pub fn rename_plugin(&mut self, id: SlotId, label: Option<String>) -> Result<(), EngineError> {
        let (ci, si) = self.slot_pos(id)?;
        self.chains[ci].slots[si].label = label
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty());
        self.modified = true;
        Ok(())
    }

    pub fn set_slot_snapshot_safe(&mut self, id: SlotId, safe: bool) -> Result<(), EngineError> {
        let (ci, si) = self.slot_pos(id)?;
        self.chains[ci].slots[si].snapshot_safe = safe;
        self.modified = true;
        Ok(())
    }

    /// MIDI mute a plugin: its routes start no new notes on it, and the
    /// notes already sounding sound on until their keys are let go.
    pub fn set_slot_midi_mute(&mut self, id: SlotId, mute: bool) -> Result<(), EngineError> {
        let (ci, si) = self.slot_pos(id)?;
        let slot = &mut self.chains[ci].slots[si];
        if slot.midi_mute != mute {
            slot.midi_mute = mute;
            self.modified = true;
            self.commit();
        }
        Ok(())
    }

    /// MIDI mute every plugin of a chain, whatever their own setting.
    pub fn set_chain_midi_mute(&mut self, id: ChainId, mute: bool) -> Result<(), EngineError> {
        let index = self.chain_index(id)?;
        let chain = &mut self.chains[index];
        if chain.midi_mute != mute {
            chain.midi_mute = mute;
            self.modified = true;
            self.commit();
        }
        Ok(())
    }

    /// Whether MIDI routes start new notes on a plugin: neither it nor its
    /// chain is MIDI muted.
    pub fn midi_muted(&self, id: SlotId) -> bool {
        self.slot_pos(id)
            .is_ok_and(|(ci, si)| self.chains[ci].midi_mute || self.chains[ci].slots[si].midi_mute)
    }

    /// Deactivate and re-activate a plugin (applies latency or I/O changes).
    /// The chain keeps passing audio around it in the meantime.
    pub fn restart_plugin(&mut self, id: SlotId) -> Result<(), EngineError> {
        let (ci, si) = self.slot_pos(id)?;
        let config = self.config;
        let keyed = self.is_keyed(id);
        let chain = &mut self.chains[ci];
        let slot = &mut chain.slots[si];
        Self::take_out_of_graph(slot, &mut self.retired);
        if let (Some(config), false, true) = (config, slot.restarting, slot.shared.is_none()) {
            // It was not active (earlier activation failed): just try again.
            chain.activate_slot(si, &config, keyed);
        }
        self.commit();
        Ok(())
    }

    /// Detach an active slot from the audio path; it is re-activated by
    /// `finish_retired` once the audio thread has released it.
    fn take_out_of_graph(slot: &mut Slot, retired: &mut Vec<Retired>) {
        slot.place = None;
        if let Some(shared) = slot.shared.take() {
            slot.param_tx = None;
            // What has not been delivered yet waits for the next processor.
            slot.restarting = true;
            retired.push(Retired {
                shared,
                slot: slot.id,
                instance: None,
            });
        }
    }

    /// Hand a removed slot over for deactivation and destruction.
    fn retire_slot(&mut self, mut slot: Slot) {
        if let Some(instance) = slot.instance.as_mut() {
            instance.close_editor();
        }
        if slot.restarting {
            if let Some(entry) = self
                .retired
                .iter_mut()
                .find(|r| r.slot == slot.id && r.instance.is_none())
            {
                entry.instance = slot.instance.take();
            }
            return;
        }
        if let (Some(shared), Some(instance)) = (slot.shared.take(), slot.instance.take()) {
            self.retired.push(Retired {
                shared,
                slot: slot.id,
                instance: Some(instance),
            });
        }
    }

    /// Complete the retirement of every slot the audio thread no longer
    /// references. Returns true if a slot was re-activated (the graph must
    /// then be committed).
    fn finish_retired(&mut self, reactivate: bool) -> bool {
        let mut changed = false;
        let mut i = 0;
        while i < self.retired.len() {
            let Some(processor) = SlotShared::take_processor(&mut self.retired[i].shared) else {
                i += 1;
                continue;
            };
            let mut entry = self.retired.swap_remove(i);
            let undelivered = SlotShared::take_undelivered(&mut entry.shared);
            match entry.instance {
                Some(mut instance) => {
                    if let Some(processor) = processor {
                        instance.deactivate(processor);
                    }
                }
                None => {
                    let Ok((ci, si)) = self.slot_pos(entry.slot) else {
                        continue;
                    };
                    let keyed = self.is_keyed(entry.slot);
                    let chain = &mut self.chains[ci];
                    let slot = &mut chain.slots[si];
                    if let (Some(processor), Some(instance)) = (processor, slot.instance.as_mut()) {
                        instance.deactivate(processor);
                    }
                    // Changes the old processor never took go first, then
                    // those sent while it restarted.
                    for event in undelivered.into_iter().rev() {
                        slot.pending.push_front(event);
                    }
                    slot.restarting = false;
                    if let (true, Some(config)) = (reactivate, self.config) {
                        // At its place now, which may have changed meanwhile.
                        chain.activate_slot(si, &config, keyed);
                        self.events
                            .push(EngineEvent::PluginRestarted { slot: entry.slot });
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    // --- parameters -----------------------------------------------------------

    fn instance_of(&mut self, id: SlotId) -> Result<&mut Box<dyn PluginInstance>, EngineError> {
        let (ci, si) = self.slot_pos(id)?;
        self.chains[ci].slots[si]
            .instance
            .as_mut()
            .ok_or(EngineError::PluginMissing)
    }

    pub fn params(&mut self, id: SlotId) -> Result<Vec<ParamInfo>, EngineError> {
        Ok(self.instance_of(id)?.params())
    }

    pub fn param_value(&mut self, id: SlotId, param: u32) -> Option<f64> {
        self.instance_of(id).ok()?.param_value(param)
    }

    pub fn param_text(&mut self, id: SlotId, param: u32, value: f64) -> String {
        match self.instance_of(id) {
            Ok(instance) => instance.param_text(param, value),
            Err(_) => String::new(),
        }
    }

    /// Set a parameter to a normalized value.
    pub fn set_param(&mut self, id: SlotId, param: u32, value: f64) -> Result<(), EngineError> {
        let (ci, si) = self.slot_pos(id)?;
        let slot = &mut self.chains[ci].slots[si];
        let instance = slot.instance.as_mut().ok_or(EngineError::PluginMissing)?;
        let value = if value.is_finite() {
            value.clamp(0.0, 1.0)
        } else {
            0.0
        };
        instance.param_changed_by_host(param, value);
        slot.send(Event::param(param, value));
        self.modified = true;
        Ok(())
    }

    pub fn save_plugin_state(&mut self, id: SlotId) -> Result<Vec<u8>, EngineError> {
        Ok(self.instance_of(id)?.save_state()?)
    }

    pub fn load_plugin_state(&mut self, id: SlotId, data: &[u8]) -> Result<(), EngineError> {
        self.instance_of(id)?.load_state(data)?;
        self.modified = true;
        self.events.push(EngineEvent::ParamsChanged { slot: id });
        Ok(())
    }

    // --- routing --------------------------------------------------------------

    pub fn routes(&self) -> &[Route] {
        &self.routes
    }

    /// The chain a destination belongs to, if it is part of one.
    fn dest_chain(&self, dest: Dest) -> Option<ChainId> {
        match dest {
            Dest::Hardware { .. } => None,
            Dest::Chain { chain, .. } => Some(chain),
            Dest::Sidechain { slot, .. } => self.chain_of(slot),
        }
    }

    /// The chain-to-chain dependency a route creates, if any: the second
    /// chain cannot be processed before the first.
    fn dependency(&self, route: &Route) -> Option<(ChainId, ChainId)> {
        match route.from {
            Source::Chain { chain: from, .. } => Some((from, self.dest_chain(route.to)?)),
            Source::Hardware { .. } => None,
        }
    }

    fn validate_route(&self, route: &Route) -> Result<(), EngineError> {
        // A chain's output is its width; its input may be narrower (mono
        // in, stereo out).
        let check = |chain: ChainId, channel: u32, input: bool| -> Result<(), EngineError> {
            let c = self.chain(chain).ok_or_else(|| {
                EngineError::InvalidRoute(format!("chain {chain} does not exist"))
            })?;
            let channels = if input { c.input_channels } else { c.channels };
            if channel as usize >= channels {
                return Err(EngineError::InvalidRoute(format!(
                    "{} has no channel {}",
                    c.name,
                    u64::from(channel) + 1
                )));
            }
            Ok(())
        };
        if let Source::Chain { chain, channel } = route.from {
            check(chain, channel, false)?;
        }
        match route.to {
            Dest::Hardware { .. } => {}
            Dest::Chain { chain, channel } => check(chain, channel, true)?,
            Dest::Sidechain { slot, channel } => {
                let target = self.slot(slot).ok_or_else(|| {
                    EngineError::InvalidRoute(format!("plugin {slot} does not exist"))
                })?;
                // A plugin that is missing on this computer cannot be asked;
                // its connections are kept for when it is back.
                if target.is_loaded() && channel as usize >= target.sidechain_inputs {
                    let name = &target.descriptor.name;
                    return Err(EngineError::InvalidRoute(if target.sidechain_inputs == 0 {
                        format!("{name} has no sidechain input")
                    } else {
                        format!("{name} has no sidechain channel {}", u64::from(channel) + 1)
                    }));
                }
            }
        }
        if let Some((from, to)) = self.dependency(route) {
            if from == to || self.reaches(to, from) {
                return Err(EngineError::InvalidRoute(
                    "this connection would create a feedback loop".into(),
                ));
            }
        }
        if !route.gain_db.is_finite() {
            return Err(EngineError::InvalidRoute("gain is not a number".into()));
        }
        Ok(())
    }

    /// Is there a chain-to-chain path from `from` to `to`? Feeding a plugin's
    /// sidechain counts as feeding the chain the plugin is in.
    fn reaches(&self, from: ChainId, to: ChainId) -> bool {
        let mut stack = vec![from];
        let mut seen = vec![from];
        while let Some(current) = stack.pop() {
            for route in &self.routes {
                if let Some((a, b)) = self.dependency(route) {
                    if a == current {
                        if b == to {
                            return true;
                        }
                        if !seen.contains(&b) {
                            seen.push(b);
                            stack.push(b);
                        }
                    }
                }
            }
        }
        false
    }

    // --- sidechains -----------------------------------------------------------

    /// Slots that have something connected to their sidechain.
    fn keyed_slots(&self) -> HashSet<SlotId> {
        self.routes
            .iter()
            .filter_map(|r| match r.to {
                Dest::Sidechain { slot, .. } => Some(slot),
                _ => None,
            })
            .collect()
    }

    fn is_keyed(&self, id: SlotId) -> bool {
        self.routes
            .iter()
            .any(|r| matches!(r.to, Dest::Sidechain { slot, .. } if slot == id))
    }

    /// Restart every plugin whose sidechain has just been connected or
    /// disconnected: a plugin is only activated with a sidechain while
    /// something feeds it, so that it listens to its own input otherwise.
    fn sync_sidechains(&mut self) {
        let keyed = self.keyed_slots();
        let config = self.config;
        for chain in &mut self.chains {
            for index in 0..chain.slots.len() {
                let slot = &mut chain.slots[index];
                let wanted = keyed.contains(&slot.id) && slot.sidechain_inputs > 0;
                if slot.restarting || wanted == (slot.sidechain_width() > 0) {
                    continue;
                }
                match (slot.shared.is_some(), config) {
                    // Running: take it out; it comes back with the right
                    // buses once the audio thread has let go of it.
                    (true, _) => Self::take_out_of_graph(slot, &mut self.retired),
                    (false, Some(config)) if slot.error.is_some() => {
                        chain.activate_slot(index, &config, wanted);
                    }
                    _ => {}
                }
            }
        }
    }

    /// The routes that feed `width` sidechain channels of `slot` from one
    /// source. A mono source feeds every channel; a wider source feeds them
    /// one to one, or summed at -6 dB into a mono sidechain.
    fn sidechain_routes(&self, slot: SlotId, width: usize, source: SidechainSource) -> Vec<Route> {
        let to = |channel: usize| Dest::Sidechain {
            slot,
            channel: channel as u32,
        };
        match source {
            SidechainSource::Hardware(first) => (0..width)
                .map(|ch| {
                    Route::new(
                        Source::Hardware {
                            channel: first.saturating_add(ch as u32),
                        },
                        to(ch),
                    )
                })
                .collect(),
            SidechainSource::Chain(chain) => self.chain_routes(chain, width, to),
        }
    }

    /// The routes that carry a chain's output into `width` channels of
    /// something: a mono chain feeds every channel; a wider one feeds them
    /// one to one, or its first two summed at -6 dB into a single channel.
    fn chain_routes(&self, chain: ChainId, width: usize, to: impl Fn(usize) -> Dest) -> Vec<Route> {
        let channels = self.chain(chain).map_or(0, |c| c.channels);
        let from = |channel: usize| Source::Chain {
            chain,
            channel: channel as u32,
        };
        if channels == 0 {
            Vec::new()
        } else if channels == 1 {
            (0..width).map(|ch| Route::new(from(0), to(ch))).collect()
        } else if width == 1 {
            (0..2)
                .map(|ch| Route {
                    from: from(ch),
                    to: to(0),
                    gain_db: -6.0,
                })
                .collect()
        } else {
            (0..width.min(channels))
                .map(|ch| Route::new(from(ch), to(ch)))
                .collect()
        }
    }

    /// Feed a plugin's sidechain from one source, replacing whatever fed it
    /// before. `None` disconnects it, and the plugin goes back to listening
    /// to its own input.
    pub fn set_sidechain(
        &mut self,
        id: SlotId,
        source: Option<SidechainSource>,
    ) -> Result<(), EngineError> {
        let (ci, si) = self.slot_pos(id)?;
        let slot = &self.chains[ci].slots[si];
        let width = slot.sidechain_inputs;
        let wanted = match source {
            Some(source) => {
                if width == 0 {
                    return Err(EngineError::InvalidRoute(format!(
                        "{} has no sidechain input",
                        slot.descriptor.name
                    )));
                }
                self.sidechain_routes(id, width, source)
            }
            None => Vec::new(),
        };
        // Validate against the routes as they will be, not as they are.
        let previous = std::mem::take(&mut self.routes);
        self.routes = previous
            .iter()
            .copied()
            .filter(|r| !matches!(r.to, Dest::Sidechain { slot, .. } if slot == id))
            .collect();
        if let Some(err) = wanted.iter().find_map(|r| self.validate_route(r).err()) {
            self.routes = previous;
            return Err(err);
        }
        self.routes.extend(wanted);
        self.sync_sidechains();
        self.modified = true;
        self.commit();
        Ok(())
    }

    /// Whether a plugin on `chain` can be keyed from the chain `from`
    /// without closing a feedback loop.
    pub fn can_key(&self, chain: ChainId, from: ChainId) -> bool {
        chain != from
            && self.chain(chain).is_some()
            && self.chain(from).is_some()
            && !self.reaches(chain, from)
    }

    /// How a plugin's sidechain is fed.
    pub fn sidechain(&self, id: SlotId) -> SidechainPatch {
        let Some(slot) = self.slot(id) else {
            return SidechainPatch::None;
        };
        let mut actual: Vec<Route> = self
            .routes
            .iter()
            .copied()
            .filter(|r| matches!(r.to, Dest::Sidechain { slot, .. } if slot == id))
            .collect();
        let Some(first) = actual.first().copied() else {
            return SidechainPatch::None;
        };
        // What would `set_sidechain` have made of this route's source?
        let source = match first.from {
            Source::Chain { chain, .. } => SidechainSource::Chain(chain),
            Source::Hardware { .. } => {
                let lowest = actual
                    .iter()
                    .filter_map(|r| match r.from {
                        Source::Hardware { channel } => Some(channel),
                        Source::Chain { .. } => None,
                    })
                    .min()
                    .unwrap_or(0);
                SidechainSource::Hardware(lowest)
            }
        };
        let mut expected = self.sidechain_routes(id, slot.sidechain_inputs, source);
        let key = |r: &Route| (format!("{:?}", r.from), format!("{:?}", r.to));
        actual.sort_by_key(key);
        expected.sort_by_key(key);
        if actual == expected {
            SidechainPatch::From(source)
        } else {
            SidechainPatch::Custom
        }
    }

    /// Add a connection, or update its gain if it already exists.
    pub fn add_route(&mut self, route: Route) -> Result<(), EngineError> {
        self.validate_route(&route)?;
        match self
            .routes
            .iter_mut()
            .find(|r| r.from == route.from && r.to == route.to)
        {
            Some(existing) => existing.gain_db = route.gain_db,
            None => self.routes.push(route),
        }
        self.sync_sidechains();
        self.modified = true;
        self.commit();
        Ok(())
    }

    /// Remove a connection. Returns whether it existed.
    pub fn remove_route(&mut self, from: Source, to: Dest) -> bool {
        let before = self.routes.len();
        self.routes.retain(|r| !(r.from == from && r.to == to));
        let removed = self.routes.len() != before;
        if removed {
            self.sync_sidechains();
            self.modified = true;
            self.commit();
        }
        removed
    }

    pub fn has_route(&self, from: Source, to: Dest) -> bool {
        self.routes.iter().any(|r| r.from == from && r.to == to)
    }

    /// Patch a chain's inputs 1:1 to consecutive hardware inputs starting at
    /// `first`, replacing any existing hardware input routes. `None`
    /// disconnects it from hardware inputs.
    pub fn set_chain_input(&mut self, id: ChainId, first: Option<u32>) -> Result<(), EngineError> {
        let index = self.chain_index(id)?;
        let channels = self.chains[index].input_channels as u32;
        self.routes.retain(|r| {
            !(matches!(r.from, Source::Hardware { .. })
                && matches!(r.to, Dest::Chain { chain, .. } if chain == id))
        });
        if let Some(first) = first {
            for ch in 0..channels {
                self.routes.push(Route::new(
                    Source::Hardware {
                        channel: first.saturating_add(ch),
                    },
                    Dest::Chain {
                        chain: id,
                        channel: ch,
                    },
                ));
            }
        }
        self.modified = true;
        self.commit();
        Ok(())
    }

    /// Patch a chain's outputs 1:1 to consecutive hardware outputs starting
    /// at `first`, replacing any existing hardware output routes.
    pub fn set_chain_output(&mut self, id: ChainId, first: Option<u32>) -> Result<(), EngineError> {
        let index = self.chain_index(id)?;
        let channels = self.chains[index].channels as u32;
        self.routes.retain(|r| {
            !(matches!(r.from, Source::Chain { chain, .. } if chain == id)
                && matches!(r.to, Dest::Hardware { .. }))
        });
        if let Some(first) = first {
            for ch in 0..channels {
                self.routes.push(Route::new(
                    Source::Chain {
                        chain: id,
                        channel: ch,
                    },
                    Dest::Hardware {
                        channel: first.saturating_add(ch),
                    },
                ));
            }
        }
        self.modified = true;
        self.commit();
        Ok(())
    }

    /// Feed a chain's input from another chain's output, summed with
    /// whatever else feeds it, or stop. Channels go as for a sidechain: a
    /// mono chain feeds every channel, a stereo one feeding a mono chain is
    /// summed at -6 dB, otherwise one to one. Refused if it would feed back.
    pub fn set_chain_feed(
        &mut self,
        into: ChainId,
        from: ChainId,
        on: bool,
    ) -> Result<(), EngineError> {
        let into_index = self.chain_index(into)?;
        let from_index = self.chain_index(from)?;
        if on && !self.can_key(into, from) {
            return Err(EngineError::InvalidRoute(if into == from {
                format!("{} can't feed itself", self.chains[into_index].name)
            } else {
                format!(
                    "{} is fed from {}: feeding it back would make a loop",
                    self.chains[from_index].name, self.chains[into_index].name
                )
            }));
        }
        let feeds = |r: &Route| {
            matches!(
                (r.from, r.to),
                (Source::Chain { chain: f, .. }, Dest::Chain { chain: t, .. })
                    if f == from && t == into
            )
        };
        self.routes.retain(|r| !feeds(r));
        if on {
            let width = self.chains[into_index].input_channels;
            let routes = self.chain_routes(from, width, |channel| Dest::Chain {
                chain: into,
                channel: channel as u32,
            });
            self.routes.extend(routes);
        }
        self.modified = true;
        self.commit();
        Ok(())
    }

    /// The chains whose outputs feed a chain's input, in session order.
    pub fn chain_feeds(&self, id: ChainId) -> Vec<ChainId> {
        self.chains
            .iter()
            .map(|c| c.id)
            .filter(|from| {
                self.routes.iter().any(|r| {
                    matches!(
                        (r.from, r.to),
                        (Source::Chain { chain: f, .. }, Dest::Chain { chain: t, .. })
                            if f == *from && t == id
                    )
                })
            })
            .collect()
    }

    /// How a chain's inputs are patched to hardware.
    pub fn chain_input(&self, id: ChainId) -> HardwarePatch {
        let Some(chain) = self.chain(id) else {
            return HardwarePatch::None;
        };
        let pairs: Vec<(u32, u32)> = self
            .routes
            .iter()
            .filter_map(|r| match (r.from, r.to) {
                (Source::Hardware { channel: hw }, Dest::Chain { chain, channel })
                    if chain == id =>
                {
                    Some((channel, hw))
                }
                _ => None,
            })
            .collect();
        classify_patch(pairs, chain.input_channels as u32)
    }

    /// How a chain's outputs are patched to hardware.
    pub fn chain_output(&self, id: ChainId) -> HardwarePatch {
        let Some(chain) = self.chain(id) else {
            return HardwarePatch::None;
        };
        let pairs: Vec<(u32, u32)> = self
            .routes
            .iter()
            .filter_map(|r| match (r.from, r.to) {
                (Source::Chain { chain, channel }, Dest::Hardware { channel: hw })
                    if chain == id =>
                {
                    Some((channel, hw))
                }
                _ => None,
            })
            .collect();
        classify_patch(pairs, chain.channels as u32)
    }

    // --- graph ----------------------------------------------------------------

    /// Chain indices in an order where every chain comes after the chains
    /// it takes signal from. Stable with respect to the display order.
    fn processing_order(&self) -> Vec<usize> {
        let n = self.chains.len();
        let index_of: HashMap<ChainId, usize> = self
            .chains
            .iter()
            .enumerate()
            .map(|(i, c)| (c.id, i))
            .collect();
        let mut indegree = vec![0_usize; n];
        let mut edges: Vec<Vec<usize>> = vec![Vec::new(); n];
        for route in &self.routes {
            if let Some((a, b)) = self.dependency(route) {
                if let (Some(&ia), Some(&ib)) = (index_of.get(&a), index_of.get(&b)) {
                    if ia != ib && !edges[ia].contains(&ib) {
                        edges[ia].push(ib);
                        indegree[ib] += 1;
                    }
                }
            }
        }
        let mut order = Vec::with_capacity(n);
        let mut placed = vec![false; n];
        while let Some(next) = (0..n).find(|&i| !placed[i] && indegree[i] == 0) {
            placed[next] = true;
            order.push(next);
            for &to in &edges[next] {
                indegree[to] -= 1;
            }
        }
        // Routes are validated against loops, so nothing should be left; if
        // something is, it is still processed (its looping inputs are dropped
        // when the graph is built).
        order.extend((0..n).filter(|&i| !placed[i]));
        order
    }

    fn build_graph(&mut self) -> Graph {
        let config = self.config.expect("build_graph requires a configuration");
        let mut position: HashMap<ChainId, usize> = HashMap::new();
        let mut chains: Vec<GraphChain> = Vec::with_capacity(self.chains.len());

        // Latency compensation: every route's delay now and the one it had
        // in the previous graph, which it crossfades from. A source read
        // late by any route keeps a history; one kept already is carried
        // on, so its routes read on without a gap.
        let timing = self.timing();
        let delays: HashMap<(Source, Dest), (usize, usize)> = self
            .routes
            .iter()
            .map(|r| {
                let key = (r.from, r.to);
                let delay = timing.route_delay(r.from, r.to) as usize;
                let from = self.route_delays.get(&key).copied().unwrap_or(delay);
                (key, (delay, from))
            })
            .collect();
        let mut needed: HashMap<SourceKey, usize> = HashMap::new();
        for route in &self.routes {
            let (delay, from) = delays[&(route.from, route.to)];
            if delay.max(from) > 0 {
                let longest = needed.entry(SourceKey::of(route.from)).or_default();
                *longest = (*longest).max(delay.max(from));
            }
        }
        let mut histories: Vec<Arc<History>> = Vec::new();
        let mut history_index: HashMap<SourceKey, usize> = HashMap::new();
        let mut kept: HashMap<SourceKey, Arc<History>> = HashMap::new();
        for (key, longest) in needed {
            let channels = match key {
                SourceKey::Hardware(channel) => {
                    if channel as usize >= config.inputs {
                        continue;
                    }
                    1
                }
                SourceKey::Chain(id) => match self.chain(id) {
                    Some(chain) => chain.channels,
                    None => continue,
                },
            };
            let history = match self.histories.get(&key) {
                Some(h) if h.channels() == channels && h.max_delay() >= longest => h.clone(),
                // A new or wider one starts from silence.
                _ => History::new(
                    channels,
                    longest.max(crate::delay::MIN_CAPACITY),
                    config.max_block,
                ),
            };
            history_index.insert(key, histories.len());
            histories.push(history.clone());
            kept.insert(key, history);
        }
        // Histories no longer read are dropped, so a later one starts from
        // silence rather than from what it held back then.
        self.histories = kept;
        self.route_delays = delays.iter().map(|(k, (delay, _))| (*k, *delay)).collect();
        let source_for = |route: &Route, kind: MixSourceKind| -> MixSource {
            let (delay, from) = delays[&(route.from, route.to)];
            let history = history_index.get(&SourceKey::of(route.from)).copied();
            match history {
                Some(history) if delay.max(from) > 0 => MixSource {
                    kind,
                    gain: route_gain(route.gain_db),
                    delay,
                    from_delay: from,
                    history: Some(history),
                },
                _ => MixSource::direct(kind, route_gain(route.gain_db)),
            }
        };

        let resolve = |from: Source,
                       position: &HashMap<ChainId, usize>,
                       chains: &[GraphChain]|
         -> Option<MixSourceKind> {
            match from {
                Source::Hardware { channel } => ((channel as usize) < config.inputs)
                    .then_some(MixSourceKind::Hardware(channel as usize)),
                Source::Chain { chain, channel } => {
                    let index = *position.get(&chain)?;
                    ((channel as usize) < chains[index].shared.channels).then_some(
                        MixSourceKind::Chain {
                            index,
                            channel: channel as usize,
                        },
                    )
                }
            }
        };

        for ci in self.processing_order() {
            let chain = &self.chains[ci];
            let Some(shared) = chain.shared.clone() else {
                continue;
            };
            let mut inputs = vec![Vec::new(); chain.input_channels];
            for route in &self.routes {
                let Dest::Chain { chain: to, channel } = route.to else {
                    continue;
                };
                if to != chain.id || channel as usize >= chain.input_channels {
                    continue;
                }
                if let Some(kind) = resolve(route.from, &position, &chains) {
                    inputs[channel as usize].push(source_for(route, kind));
                }
            }
            // Sidechains are resolved before this chain gets a position, so
            // they can only read hardware inputs and earlier chains.
            let slots = chain
                .slots
                .iter()
                .filter_map(|slot| {
                    let shared = slot.shared.clone()?;
                    let mut sidechain = vec![Vec::new(); shared.sidechain];
                    for route in &self.routes {
                        let Dest::Sidechain { slot: to, channel } = route.to else {
                            continue;
                        };
                        if to != slot.id || channel as usize >= shared.sidechain {
                            continue;
                        }
                        if let Some(kind) = resolve(route.from, &position, &chains) {
                            sidechain[channel as usize].push(source_for(route, kind));
                        }
                    }
                    Some(GraphSlot { shared, sidechain })
                })
                .collect();
            // The plugins running before a mono-in chain's stereo point.
            let point = match chain.stereo_from() {
                Some(id) => chain.slots.iter().position(|s| s.id == id),
                None => None,
            }
            .unwrap_or(chain.slots.len());
            let mono_slots = chain.slots[..point]
                .iter()
                .filter(|s| s.shared.is_some())
                .count();
            position.insert(chain.id, chains.len());
            chains.push(GraphChain {
                shared,
                slots,
                mono_slots,
                inputs,
                history: history_index.get(&SourceKey::Chain(chain.id)).copied(),
            });
        }

        let mut outputs = vec![Vec::new(); config.outputs];
        for route in &self.routes {
            let Dest::Hardware { channel } = route.to else {
                continue;
            };
            if channel as usize >= config.outputs {
                continue;
            }
            if let Some(kind) = resolve(route.from, &position, &chains) {
                outputs[channel as usize].push(source_for(route, kind));
            }
        }

        let input_histories = history_index
            .iter()
            .filter_map(|(key, index)| match key {
                SourceKey::Hardware(channel) => Some((*channel as usize, *index)),
                SourceKey::Chain(_) => None,
            })
            .collect();
        // MIDI routes, to the plugins in this graph that take MIDI.
        let mut places: HashMap<SlotId, (usize, usize)> = HashMap::new();
        for (ci, chain) in chains.iter().enumerate() {
            for (si, slot) in chain.slots.iter().enumerate() {
                places.insert(slot.shared.id, (ci, si));
            }
        }
        let midi_routes = self
            .midi_routes
            .iter()
            .filter(|route| route.enabled)
            .filter_map(|route| {
                let (target, muted, skip_port) = match &route.to {
                    MidiDest::Plugin { slot: id } => {
                        if !self.takes_midi(*id) {
                            return None;
                        }
                        let &(chain, slot) = places.get(id)?;
                        let target = RouteTarget::Plugin {
                            id: *id,
                            chain,
                            slot,
                        };
                        (target, self.midi_muted(*id), None)
                    }
                    MidiDest::Port { name } => (
                        RouteTarget::Port(self.midi_output.port_number(name)),
                        false,
                        (route.from == MidiSource::AllInputs)
                            .then(|| self.midi_input.port_number(name)),
                    ),
                };
                let from_plugin = match &route.from {
                    MidiSource::Plugin { slot } => {
                        if !self.produces_midi(*slot) {
                            return None;
                        }
                        Some(*places.get(slot)?)
                    }
                    _ => None,
                };
                Some(GraphMidiRoute {
                    shared: self.midi_route_cells.get(&route.id)?.clone(),
                    port: match &route.from {
                        MidiSource::Port { name } => Some(self.midi_input.port_number(name)),
                        _ => None,
                    },
                    from_plugin,
                    skip_port,
                    filter: route.filter,
                    transform: route.transform,
                    muted,
                    target,
                })
            })
            .collect();

        let schedule = Schedule::new(&chains);
        let graph = Graph {
            chains,
            outputs,
            histories,
            input_histories,
            fade_len: (COMPENSATION_FADE_SECONDS * config.sample_rate).round() as usize,
            fade_done: AtomicUsize::new(0),
            schedule,
            midi_routes,
            midi_controls: self.mappings.iter().map(|m| m.trigger).collect(),
        };
        graph.validate(config.inputs, config.outputs, config.max_block);
        graph
    }

    /// Compile the current model and send it to the audio thread.
    fn commit(&mut self) {
        if self.batch > 0 {
            self.commit_needed = true;
            return;
        }
        self.commit_needed = false;
        if self.link.is_none() {
            return;
        }
        let graph = Box::new(self.build_graph());
        if let Some(link) = self.link.as_mut() {
            link.send_graph(graph);
        }
    }

    fn begin_batch(&mut self) {
        self.batch += 1;
    }

    fn end_batch(&mut self) {
        self.batch -= 1;
        if self.batch == 0 && self.commit_needed {
            self.commit();
        }
    }

    // --- MIDI routing ---------------------------------------------------------

    /// Where MIDI from the input ports enters the engine. Give each port's
    /// callback its own [`MidiInput::port`] sender.
    pub fn midi_input(&self) -> MidiInput {
        self.midi_input.clone()
    }

    pub fn midi_routes(&self) -> &[MidiRoute] {
        &self.midi_routes
    }

    pub fn midi_route(&self, id: MidiRouteId) -> Option<&MidiRoute> {
        self.midi_routes.iter().find(|r| r.id == id)
    }

    /// Whether the plugin in a slot takes MIDI. A plugin that is not
    /// loaded does not.
    pub fn takes_midi(&self, slot: SlotId) -> bool {
        self.slot(slot)
            .and_then(|s| s.instance.as_ref())
            .is_some_and(|instance| instance.accepts_midi())
    }

    /// Whether the plugin in a slot sends MIDI out.
    pub fn produces_midi(&self, slot: SlotId) -> bool {
        self.slot(slot)
            .and_then(|s| s.instance.as_ref())
            .is_some_and(|instance| instance.produces_midi())
    }

    /// Whether MIDI from plugin `from` would come back to it if it were
    /// routed to plugin `to`: `to` is `from`, or sends MIDI on to it.
    fn closes_midi_loop(&self, from: SlotId, to: SlotId, ignore: Option<MidiRouteId>) -> bool {
        let mut seen = vec![to];
        let mut next = vec![to];
        while let Some(at) = next.pop() {
            if at == from {
                return true;
            }
            for route in &self.midi_routes {
                if Some(route.id) == ignore || route.from.slot() != Some(at) {
                    continue;
                }
                if let Some(slot) = route.to.slot() {
                    if !seen.contains(&slot) {
                        seen.push(slot);
                        next.push(slot);
                    }
                }
            }
        }
        false
    }

    /// A route can go to any plugin that takes MIDI, and to one that is not
    /// loaded (it is kept for when the plugin is back).
    fn validate_midi_route(&self, route: &MidiRoute) -> Result<(), EngineError> {
        if let MidiSource::Plugin { slot: from } = route.from {
            let slot = self.slot(from).ok_or(EngineError::NoSuchSlot(from))?;
            if let Some(instance) = slot.instance.as_ref() {
                if !instance.produces_midi() {
                    return Err(EngineError::InvalidRoute(format!(
                        "{} sends no MIDI",
                        slot.descriptor.name
                    )));
                }
            }
            if let Some(to) = route.to.slot() {
                if self.closes_midi_loop(from, to, Some(route.id)) {
                    return Err(EngineError::InvalidRoute(format!(
                        "MIDI from {} would come back to it",
                        slot.descriptor.name
                    )));
                }
            }
        }
        match &route.to {
            MidiDest::Plugin { slot: id } => {
                let slot = self.slot(*id).ok_or(EngineError::NoSuchSlot(*id))?;
                match slot.instance.as_ref() {
                    Some(instance) if !instance.accepts_midi() => {
                        Err(EngineError::NoMidiInput(slot.descriptor.name.clone()))
                    }
                    _ => Ok(()),
                }
            }
            MidiDest::Port { name } if name.is_empty() => Err(EngineError::InvalidRoute(
                "a MIDI route needs an output to send to".into(),
            )),
            MidiDest::Port { name } => match &route.from {
                MidiSource::Port { name: from } if from == name => Err(EngineError::InvalidRoute(
                    format!("{name} would get its own MIDI back, round and round"),
                )),
                _ => Ok(()),
            },
        }
    }

    /// Where MIDI routed to the output ports leaves the engine, for the
    /// thread that sends to them.
    pub fn midi_output(&self) -> MidiOutput {
        self.midi_output.clone()
    }

    /// Route MIDI from `from` to a plugin, letting everything through
    /// unchanged until the route's filter and transform are set.
    pub fn add_midi_route(
        &mut self,
        from: MidiSource,
        to: MidiDest,
    ) -> Result<MidiRouteId, EngineError> {
        let mut route = MidiRoute::new(MidiRouteId(0), from, to);
        self.validate_midi_route(&route)?;
        let id = MidiRouteId(self.alloc_id());
        route.id = id;
        self.midi_route_cells.insert(id, MidiRouteShared::new());
        self.midi_routes.push(route);
        self.modified = true;
        self.commit();
        Ok(id)
    }

    /// Replace a route's settings (its id says which route).
    pub fn update_midi_route(&mut self, route: MidiRoute) -> Result<(), EngineError> {
        let route = route.normalized();
        let index = self
            .midi_routes
            .iter()
            .position(|r| r.id == route.id)
            .ok_or(EngineError::NoSuchMidiRoute(route.id))?;
        if self.midi_routes[index] == route {
            return Ok(());
        }
        self.validate_midi_route(&route)?;
        self.midi_routes[index] = route;
        self.modified = true;
        self.commit();
        Ok(())
    }

    pub fn set_midi_route_enabled(&mut self, id: MidiRouteId, on: bool) -> Result<(), EngineError> {
        let mut route = self
            .midi_route(id)
            .cloned()
            .ok_or(EngineError::NoSuchMidiRoute(id))?;
        route.enabled = on;
        self.update_midi_route(route)
    }

    /// Remove a route. Notes it was playing are stopped.
    pub fn remove_midi_route(&mut self, id: MidiRouteId) -> Result<(), EngineError> {
        let index = self
            .midi_routes
            .iter()
            .position(|r| r.id == id)
            .ok_or(EngineError::NoSuchMidiRoute(id))?;
        self.midi_routes.remove(index);
        self.midi_route_cells.remove(&id);
        self.modified = true;
        self.commit();
        Ok(())
    }

    /// Change the order of the routes: the order they are listed and
    /// merged in.
    pub fn move_midi_route(&mut self, id: MidiRouteId, to_index: usize) -> Result<(), EngineError> {
        let index = self
            .midi_routes
            .iter()
            .position(|r| r.id == id)
            .ok_or(EngineError::NoSuchMidiRoute(id))?;
        let route = self.midi_routes.remove(index);
        let to_index = to_index.min(self.midi_routes.len());
        self.midi_routes.insert(to_index, route);
        self.modified = true;
        self.commit();
        Ok(())
    }

    /// The name a MIDI device goes by: the one given to it, or its port's.
    pub fn midi_port_label<'a>(&'a self, port: &'a str) -> &'a str {
        self.midi_port_labels.get(port).map_or(port, String::as_str)
    }

    pub fn midi_port_labels(&self) -> &std::collections::BTreeMap<String, String> {
        &self.midi_port_labels
    }

    /// Give a MIDI device a name of its own (empty: its port's again).
    pub fn set_midi_port_label(&mut self, port: &str, label: &str) {
        let label = label.trim();
        let changed = if label.is_empty() || label == port {
            self.midi_port_labels.remove(port).is_some()
        } else {
            self.midi_port_labels
                .insert(port.to_string(), label.to_string())
                != Some(label.to_string())
        };
        if changed {
            self.modified = true;
        }
    }

    /// Move every route that takes MIDI from, or sends it to, the port
    /// `from` over to the port `to` (a device that is missing, replaced by
    /// one that is there), with its name. Returns how many routes moved; a
    /// route that would then send MIDI back to where it came from stays.
    pub fn move_midi_port(&mut self, from: &str, to: &str) -> usize {
        if from == to {
            return 0;
        }
        let mut moved = 0;
        for index in 0..self.midi_routes.len() {
            let mut route = self.midi_routes[index].clone();
            if matches!(&route.from, MidiSource::Port { name } if name == from) {
                route.from = MidiSource::Port { name: to.into() };
            }
            if matches!(&route.to, MidiDest::Port { name } if name == from) {
                route.to = MidiDest::Port { name: to.into() };
            }
            if route != self.midi_routes[index] && self.validate_midi_route(&route).is_ok() {
                self.midi_routes[index] = route;
                moved += 1;
            }
        }
        if let Some(label) = self.midi_port_labels.remove(from) {
            self.midi_port_labels.entry(to.to_string()).or_insert(label);
        }
        if moved > 0 {
            self.modified = true;
            self.commit();
        }
        moved
    }

    /// How many messages a route has passed on since it was made: when the
    /// count moves, MIDI is getting through.
    pub fn midi_route_activity(&self, id: MidiRouteId) -> u64 {
        self.midi_route_cells
            .get(&id)
            .map_or(0, |cell| cell.passed.load(Ordering::Relaxed))
    }

    /// Stop every note the MIDI routes are playing, and tell every plugin
    /// they play to stop all notes and lift the sustain pedal.
    pub fn stop_all_notes(&mut self) {
        if let Some(link) = self.link.as_mut() {
            // A full queue means the audio thread is not running blocks, so
            // nothing is sounding through it either.
            let _ = link.commands.push(RtCommand::StopNotes);
        }
    }

    /// Forget the routes that play plugins which are gone.
    fn drop_midi_routes_to(&mut self, slots: &[SlotId]) {
        let cells = &mut self.midi_route_cells;
        self.midi_routes.retain(|r| {
            let gone = |slot: Option<SlotId>| slot.is_some_and(|slot| slots.contains(&slot));
            let keep = !gone(r.to.slot()) && !gone(r.from.slot());
            if !keep {
                cells.remove(&r.id);
            }
            keep
        });
    }

    // --- MIDI control ---------------------------------------------------------

    pub fn mappings(&self) -> &[MidiMapping] {
        &self.mappings
    }

    /// Assign a controller to a target, replacing the target's previous
    /// assignment. A target learned again from the same kind of control (a
    /// knob for a knob, a key for a key) keeps its transform.
    pub fn set_mapping(&mut self, trigger: MidiTrigger, target: ControlTarget) {
        let mut mapping = MidiMapping::new(trigger, target);
        if let Some(old) = self.mappings.iter().find(|m| m.target == target) {
            if std::mem::discriminant(&old.trigger) == std::mem::discriminant(&trigger) {
                mapping.transform = old.transform;
            }
        }
        self.mapping_state.retain(|(_, t), _| *t != target);
        self.mappings.retain(|m| m.target != target);
        self.mappings.push(mapping);
        // MIDI that drives a control no longer plays plugins.
        self.commit();
        self.modified = true;
    }

    /// Change how a mapping's value is transformed on its way to what it
    /// drives.
    pub fn set_mapping_transform(
        &mut self,
        target: ControlTarget,
        transform: crate::controllers::Transform,
    ) -> Result<(), EngineError> {
        let mut mapping = *self
            .mappings
            .iter()
            .find(|m| m.target == target)
            .ok_or(EngineError::NoSuchMapping)?;
        mapping.transform = transform;
        self.update_mapping(target, mapping)
    }

    /// Change a mapping: its message, what it drives, how it transforms.
    /// Something else learned to the new target is no longer.
    pub fn update_mapping(
        &mut self,
        target: ControlTarget,
        mapping: MidiMapping,
    ) -> Result<(), EngineError> {
        let old = *self
            .mappings
            .iter()
            .find(|m| m.target == target)
            .ok_or(EngineError::NoSuchMapping)?;
        if old == mapping {
            return Ok(());
        }
        if mapping.target != target {
            self.mappings.retain(|m| m.target != mapping.target);
        }
        // In its place, so lists of mappings keep their order.
        if let Some(place) = self.mappings.iter_mut().find(|m| m.target == target) {
            *place = mapping;
        }
        let trigger_changed = old.trigger != mapping.trigger;
        self.mapping_state
            .retain(|(_, t), _| *t != target && *t != mapping.target);
        if trigger_changed {
            // MIDI that drives a control no longer plays plugins.
            self.commit();
        }
        self.modified = true;
        Ok(())
    }

    pub fn remove_mapping(&mut self, target: ControlTarget) {
        self.mappings.retain(|m| m.target != target);
        self.commit();
        self.modified = true;
    }

    pub fn mapping_for(&self, target: ControlTarget) -> Option<MidiTrigger> {
        self.mappings
            .iter()
            .find(|m| m.target == target)
            .map(|m| m.trigger)
    }

    /// Arm MIDI learn: the next controller, note or program change received
    /// is assigned to `target`.
    pub fn start_midi_learn(&mut self, target: ControlTarget) {
        self.learn = Some(target);
    }

    pub fn cancel_midi_learn(&mut self) {
        self.learn = None;
    }

    pub fn midi_learn_target(&self) -> Option<ControlTarget> {
        self.learn
    }

    /// Feed one incoming MIDI message through learn and the mappings.
    pub fn handle_midi(&mut self, bytes: &[u8]) {
        let Some(message) = MidiMessage::parse(bytes) else {
            return;
        };
        if let Some(target) = self.learn {
            if let Some(trigger) = MidiTrigger::from_message(&message) {
                self.learn = None;
                self.set_mapping(trigger, target);
                let mapping = self
                    .mappings
                    .iter()
                    .find(|m| m.target == target)
                    .copied()
                    .expect("just set");
                self.events.push(EngineEvent::MidiLearned { mapping });
            }
            return;
        }
        let hits: Vec<(MidiMapping, TriggerValue)> = self
            .mappings
            .iter()
            .filter_map(|m| m.trigger.matches(&message).map(|v| (*m, v)))
            .collect();
        for (mapping, value) in hits {
            let (trigger, target) = (mapping.trigger, mapping.target);
            // A controller's control already drove it from this message.
            if self.driven.contains(&target) {
                continue;
            }
            // As learned, a mapping does what mappings always have.
            let value = if mapping.as_learned() {
                value
            } else {
                match self.transformed(&mapping, &message, value) {
                    Some(value) => value,
                    None => continue,
                }
            };
            // A pedal or fader on a GO, a recall or a tap: once per push
            // past the middle.
            if let TriggerValue::Continuous(v) = value {
                if controller_runtime::is_one_shot(target)
                    && !self.one_shot_rises(OneShotSource::Mapping(trigger), target, v)
                {
                    continue;
                }
            }
            if let Err(err) = self.apply_control(target, value) {
                log::debug!("MIDI mapping target unavailable: {err}");
            }
        }
    }

    /// What a mapping's transform makes of a value, as a hardware
    /// controller's control and its assignment would: a knob or fader
    /// scaled, reversed, limited and curved, or a relative encoder moving
    /// what it drives from where it is; a key, a button or (with Toggle) a
    /// pedal held or toggled between the ends of the output range. `None`:
    /// nothing to do (a release of a toggle, a pedal that has not crossed
    /// its middle).
    fn transformed(
        &mut self,
        mapping: &MidiMapping,
        message: &MidiMessage,
        value: TriggerValue,
    ) -> Option<TriggerValue> {
        let transform = mapping.transform;
        let key = (mapping.trigger, mapping.target);
        if controller_runtime::is_one_shot(mapping.target) {
            // A GO or a recall fires; only where it fires can change.
            return Some(match value {
                TriggerValue::Continuous(v) => TriggerValue::Continuous(transform.shape(v)),
                other => other,
            });
        }
        // Pressed or not, for a key, a button, a program change, or (with
        // Toggle) a pedal treated as a switch: past the middle of its input
        // range. Reverse is for what it gives, below.
        let down = match value {
            TriggerValue::Press => Some(true),
            TriggerValue::Release => Some(false),
            TriggerValue::Continuous(v) if transform.toggle => {
                Some(transform.pressed(v) != transform.reverse)
            }
            TriggerValue::Continuous(_) => None,
        };
        if let Some(down) = down {
            // A pedal sends many values past the middle; only crossing it
            // is a press. Keys and program changes are one message a press.
            let pressed = match value {
                TriggerValue::Continuous(_) => {
                    let state = self.mapping_state.entry(key).or_default();
                    let was = std::mem::replace(&mut state.held, down);
                    down && !was
                }
                _ => down,
            };
            // What gives "on" and "off", Reverse taken in.
            let on_value = transform.button_value(!transform.reverse);
            let off_value = transform.button_value(transform.reverse);
            let on = if transform.toggle {
                // Each press switches it from where it is now, which the
                // screen or a snapshot may have changed; releases do
                // nothing.
                if !pressed {
                    return None;
                }
                let was_on = match self.position(mapping.target) {
                    Some(now) => (now - on_value).abs() <= (now - off_value).abs(),
                    None => self.mapping_state.get(&key).is_some_and(|s| s.on),
                };
                !was_on
            } else {
                down
            };
            self.mapping_state.entry(key).or_default().on = on;
            return Some(TriggerValue::Continuous(if on {
                on_value
            } else {
                off_value
            }));
        }
        let TriggerValue::Continuous(v) = value else {
            return None;
        };
        match (transform.relative, message) {
            // A relative encoder moves what it drives from where it is,
            // within the output range.
            (Some(mode), MidiMessage::ControlChange { value: raw, .. }) => {
                let mut delta = mode.steps(*raw) as f32 * crate::controllers::RELATIVE_STEP;
                if transform.reverse {
                    delta = -delta;
                }
                let now = self.position(mapping.target).filter(|v| v.is_finite())?;
                let low = transform.output_min.min(transform.output_max);
                let high = transform.output_min.max(transform.output_max);
                Some(TriggerValue::Continuous((now + delta).max(low).min(high)))
            }
            _ => Some(TriggerValue::Continuous(transform.shape(v))),
        }
    }

    /// Where a target is now, 0..=1, asking the plugin for a parameter.
    fn position(&mut self, target: ControlTarget) -> Option<f32> {
        match target {
            ControlTarget::Param { slot, param } => self.param_value(slot, param).map(|v| v as f32),
            _ => self.control_value(target),
        }
    }

    /// Whether a continuous value driving a one-shot target crosses the
    /// middle on its way up: one press, one fire.
    pub(super) fn one_shot_rises(
        &mut self,
        source: OneShotSource,
        target: ControlTarget,
        value: f32,
    ) -> bool {
        let high = value >= 0.5;
        let was = self
            .one_shot_high
            .insert((source, target), high)
            .unwrap_or(false);
        high && !was
    }

    fn apply_control(
        &mut self,
        target: ControlTarget,
        value: TriggerValue,
    ) -> Result<(), EngineError> {
        match target {
            ControlTarget::ChainInputGain { chain } => {
                if let TriggerValue::Continuous(v) = value {
                    self.set_chain_input_gain_db(chain, position_to_gain_db(v))?;
                }
            }
            ControlTarget::ChainOutputGain { chain } => {
                if let TriggerValue::Continuous(v) = value {
                    self.set_chain_output_gain_db(chain, position_to_gain_db(v))?;
                }
            }
            ControlTarget::ChainMute { chain } => {
                let current = self
                    .chain(chain)
                    .ok_or(EngineError::NoSuchChain(chain))?
                    .mute;
                if let Some(mute) = midi::switch_state(value, current) {
                    self.set_chain_mute(chain, mute)?;
                }
            }
            ControlTarget::ChainBypass { chain } => {
                let current = self
                    .chain(chain)
                    .ok_or(EngineError::NoSuchChain(chain))?
                    .bypass;
                if let Some(bypass) = midi::switch_state(value, current) {
                    self.set_chain_bypass(chain, bypass)?;
                }
            }
            ControlTarget::ChainMidiMute { chain } => {
                let current = self
                    .chain(chain)
                    .ok_or(EngineError::NoSuchChain(chain))?
                    .midi_mute;
                if let Some(mute) = midi::switch_state(value, current) {
                    self.set_chain_midi_mute(chain, mute)?;
                }
            }
            ControlTarget::SlotMidiMute { slot } => {
                let current = self
                    .slot(slot)
                    .ok_or(EngineError::NoSuchSlot(slot))?
                    .midi_mute;
                if let Some(mute) = midi::switch_state(value, current) {
                    self.set_slot_midi_mute(slot, mute)?;
                }
            }
            ControlTarget::SlotBypass { slot } => {
                let current = self.slot(slot).ok_or(EngineError::NoSuchSlot(slot))?.bypass;
                if let Some(bypass) = midi::switch_state(value, current) {
                    self.set_bypass(slot, bypass)?;
                }
            }
            ControlTarget::SlotOff { slot } => {
                // The control says "on": lit while it processes.
                let on = !self.slot(slot).ok_or(EngineError::NoSuchSlot(slot))?.off;
                if let Some(on) = midi::switch_state(value, on) {
                    self.set_plugin_off(slot, !on)?;
                }
            }
            ControlTarget::SlotMute { slot } => {
                let current = self.slot(slot).ok_or(EngineError::NoSuchSlot(slot))?.mute;
                if let Some(mute) = midi::switch_state(value, current) {
                    self.set_plugin_mute(slot, mute)?;
                }
            }
            ControlTarget::Param { slot, param } => match value {
                TriggerValue::Continuous(v) => self.set_param(slot, param, v as f64)?,
                TriggerValue::Press => {
                    let current = self.param_value(slot, param).unwrap_or(0.0);
                    let next = if current >= 0.5 { 0.0 } else { 1.0 };
                    self.set_param(slot, param, next)?;
                }
                TriggerValue::Release => {}
            },
            ControlTarget::RecallSnapshot { snapshot } => {
                if midi::fires(value) {
                    self.recall_snapshot(snapshot)?;
                }
            }
            ControlTarget::NextSnapshot => {
                if midi::fires(value) {
                    self.recall_next_snapshot();
                }
            }
            ControlTarget::PreviousSnapshot => {
                if midi::fires(value) {
                    self.recall_previous_snapshot();
                }
            }
            ControlTarget::UpdateSnapshot => {
                if midi::fires(value) {
                    self.update_last_snapshot();
                }
            }
            ControlTarget::GoCue { cue } => {
                if midi::fires(value) && self.trigger_allowed(cue) {
                    self.fire_cue(cue)?;
                }
            }
            ControlTarget::NextCue => {
                if midi::fires(value) {
                    self.go()?;
                }
            }
            ControlTarget::PreviousCue => {
                if midi::fires(value) {
                    self.go_back()?;
                }
            }
            ControlTarget::CueStepUp => {
                if midi::fires(value) {
                    self.step_cue(-1);
                }
            }
            ControlTarget::CueStepDown => {
                if midi::fires(value) {
                    self.step_cue(1);
                }
            }
            ControlTarget::CueGoToTop => {
                if midi::fires(value) {
                    self.go_to_top();
                }
            }
            ControlTarget::StopAllCues => {
                if midi::fires(value) {
                    self.stop_all_cues();
                }
            }
            ControlTarget::StopAllNotes => {
                if midi::fires(value) {
                    self.stop_all_notes();
                }
            }
            ControlTarget::TapTempo => {
                if midi::fires(value) {
                    self.tap_tempo();
                }
            }
            ControlTarget::TransportPlay => {
                if midi::fires(value) {
                    self.toggle_transport();
                }
            }
            ControlTarget::TransportStop => {
                if midi::fires(value) {
                    self.stop_transport();
                }
            }
            ControlTarget::ReturnToZero => {
                if midi::fires(value) {
                    self.return_to_zero();
                }
            }
            ControlTarget::ClockSync => {
                if midi::fires(value) {
                    self.toggle_clock_sync();
                }
            }
        }
        Ok(())
    }

    // --- sessions -------------------------------------------------------------

    /// Capture the complete session, including the state of every plugin.
    /// A chain as a session stores it: its settings, and each plugin with
    /// its complete state.
    fn chain_state(chain: &mut Chain) -> ChainState {
        ChainState {
            id: chain.id,
            name: chain.name.clone(),
            color: chain.color,
            channels: chain.channels as u32,
            input_channels: chain
                .shape()
                .widens()
                .then_some(chain.input_channels as u32),
            stereo_from: chain.stereo_from(),
            input_gain_db: chain.input_gain_db,
            output_gain_db: chain.output_gain_db,
            mute: chain.mute,
            bypass: chain.bypass,
            snapshot_safe: chain.snapshot_safe,
            midi_mute: chain.midi_mute,
            slots: chain
                .slots
                .iter_mut()
                .map(|slot| {
                    let state = match slot.instance.as_mut() {
                        Some(instance) => match instance.save_state() {
                            // Never restored and not touched since: what
                            // the file had, not the plugin's defaults.
                            Ok(data) if slot.unrestored.as_ref() == Some(&data) => {
                                slot.saved_state.clone()
                            }
                            Ok(data) => {
                                slot.unrestored = None;
                                slot.saved_state = Some(data.clone());
                                Some(data)
                            }
                            Err(err) => {
                                log::warn!(
                                    "{}: state not saved, the last one kept: {err}",
                                    slot.descriptor.name
                                );
                                slot.saved_state.clone()
                            }
                        },
                        None => slot.saved_state.clone(),
                    };
                    SlotState {
                        id: slot.id,
                        plugin: slot.descriptor.clone(),
                        label: slot.label.clone(),
                        bypass: slot.bypass,
                        off: slot.off,
                        mute: slot.mute,
                        snapshot_safe: slot.snapshot_safe,
                        midi_mute: slot.midi_mute,
                        state: state.map(Blob),
                        snapshots: slot.snapshots.clone(),
                        active_snapshot: slot.active_snapshot,
                    }
                })
                .collect(),
        }
    }

    pub fn to_session(&mut self) -> Session {
        let chains = self.chains.iter_mut().map(Self::chain_state).collect();
        Session {
            version: SESSION_VERSION,
            name: self.name.clone(),
            tempo_bpm: self.tempo(),
            time_signature: self.time_signature,
            midi_clock: self.midi_clock.clone(),
            tap: self.tap,
            recall_mode: self.recall_mode,
            latency_compensation: self.latency_compensation,
            chains,
            routes: self.routes.clone(),
            snapshots: self.snapshots.clone(),
            snapshot_folders: self.snapshot_folders.clone(),
            default_snapshot_filter: self.default_snapshot_filter.clone(),
            snapshot_options: self.snapshot_options,
            cues: Vec::new(),
            cue_lists: self.cue_lists.clone(),
            armed_cue_list: self.armed_list,
            midi_mappings: self.mappings.clone(),
            midi_routes: self.midi_routes.clone(),
            midi_port_labels: self.midi_port_labels.clone(),
            osc: self.osc_settings.clone(),
            controllers: self.controllers.clone(),
            controller_maps: self.controller_maps.clone(),
            active_controller_map: self.active_map,
            touch_and_turn: self.touch_turn,
            pinned_chain: self.pinned_chain,
            next_id: self.next_id,
        }
    }

    /// Make a chain from its stored state: its plugins are instantiated,
    /// given their saved state and, while audio runs, activated (with their
    /// sidechain if `keyed` lists them). A plugin that cannot be loaded keeps
    /// its saved state for when it can.
    fn build_chain(
        &mut self,
        cs: ChainState,
        keyed: &HashSet<SlotId>,
        warnings: &mut Vec<String>,
    ) -> Chain {
        let channels = (cs.channels as usize).clamp(1, MAX_CHAIN_CHANNELS);
        // As wide in as out, or mono in.
        let input_channels = match cs.input_channels {
            Some(1) if channels > 1 => 1,
            _ => channels,
        };
        let mut chain = Chain {
            id: cs.id,
            name: cs.name,
            color: cs.color,
            channels,
            input_channels,
            stereo_from: cs.stereo_from,
            input_gain_db: if cs.input_gain_db.is_finite() {
                clamp_gain_db(cs.input_gain_db)
            } else {
                0.0
            },
            output_gain_db: if cs.output_gain_db.is_finite() {
                clamp_gain_db(cs.output_gain_db)
            } else {
                0.0
            },
            mute: cs.mute,
            bypass: cs.bypass,
            snapshot_safe: cs.snapshot_safe,
            midi_mute: cs.midi_mute,
            slots: Vec::with_capacity(cs.slots.len()),
            shared: None,
        };
        if let Some(config) = self.config {
            chain.make_shared(&config);
        }
        for ss in cs.slots {
            let mut slot = Slot::new(ss.id, ss.plugin.clone());
            slot.label = ss.label.clone();
            slot.bypass = ss.bypass;
            slot.off = ss.off;
            slot.mute = ss.mute;
            slot.snapshot_safe = ss.snapshot_safe;
            slot.midi_mute = ss.midi_mute;
            slot.snapshots = ss.snapshots.clone();
            slot.active_snapshot = ss
                .active_snapshot
                .filter(|id| ss.snapshots.iter().any(|s| s.id == *id));
            // Kept whatever happens: the fallback when the plugin cannot give
            // its state at save time.
            slot.saved_state = ss.state.as_ref().map(|b| b.0.clone());
            match self.loader.instantiate(&ss.plugin) {
                Ok(mut instance) => {
                    if let Some(state) = &ss.state {
                        if let Err(err) = instance.load_state(&state.0) {
                            warnings.push(format!(
                                "{}: saved settings could not be restored ({err}); they are \
                                 kept in the session until the plugin is changed",
                                ss.plugin.name
                            ));
                            slot.unrestored = instance.save_state().ok();
                        }
                    }
                    slot.set_instance(instance);
                }
                Err(err) => {
                    warnings.push(format!("{}: {err}", ss.plugin.name));
                    slot.error = Some(err.to_string());
                    slot.saved_state = ss.state.map(|b| b.0);
                }
            }
            chain.slots.push(slot);
        }
        // A stereo point that names a plugin no longer there is the output.
        if !chain.slots.iter().any(|s| Some(s.id) == chain.stereo_from) {
            chain.stereo_from = None;
        }
        // Each plugin runs at its place, or stays in the session, not
        // running, saying why.
        let plan = chain.plan();
        for (index, place) in plan.into_iter().enumerate() {
            if chain.slots[index].instance.is_none() {
                continue;
            }
            let width = place.as_ref().map_or(chain.channels, |p| p.output);
            chain.slots[index].probe_sidechain(width);
            match place {
                Err(problem) => {
                    let slot = &mut chain.slots[index];
                    warnings.push(format!(
                        "{} on {} is not running: it {problem}",
                        slot.descriptor.name, chain.name
                    ));
                    slot.error = Some(format!("Not running: it {problem}"));
                }
                Ok(_) => {
                    if let Some(config) = self.config {
                        let id = chain.slots[index].id;
                        chain.activate_slot(index, &config, keyed.contains(&id));
                        let slot = &chain.slots[index];
                        if let Some(err) = &slot.error {
                            warnings.push(format!("{}: {err}", slot.descriptor.name));
                        }
                    }
                }
            }
        }
        chain
    }

    /// Make a copy of a chain, right after it: the same width, gains and
    /// bypass, the same plugins with their complete state, fed from the same
    /// places and playing to the same places, its plugins keyed from the same
    /// sources. The copy starts **muted**, so making one never changes what
    /// is heard. Snapshots and MIDI controls leave it alone until they are
    /// told about it. Returns the copy and anything that did not copy
    /// cleanly.
    pub fn duplicate_chain(&mut self, id: ChainId) -> Result<(ChainId, Vec<String>), EngineError> {
        let index = self.chain_index(id)?;
        let mut state = Self::chain_state(&mut self.chains[index]);
        let copy = ChainId(self.alloc_id());
        state.id = copy;
        state.name = self.copy_name(&state.name);
        state.mute = true;
        let mut slots: HashMap<SlotId, SlotId> = HashMap::new();
        for slot in &mut state.slots {
            let new = SlotId(self.alloc_id());
            slots.insert(slot.id, new);
            slot.id = new;
            let snapshots = std::mem::take(&mut slot.snapshots);
            (slot.snapshots, slot.active_snapshot) =
                self.renumber_plugin_snapshots(snapshots, slot.active_snapshot);
        }
        // Its stereo point is on the copy of the same plugin.
        state.stereo_from = state.stereo_from.and_then(|id| slots.get(&id).copied());

        // Every route that touches the chain, or one of its plugins'
        // sidechains, again for the copy; but not the original keying
        // plugins elsewhere.
        let routes: Vec<Route> = self
            .routes
            .iter()
            .filter_map(|r| {
                let from = match r.from {
                    Source::Chain { chain, channel } if chain == id => Source::Chain {
                        chain: copy,
                        channel,
                    },
                    other => other,
                };
                let to = match r.to {
                    Dest::Chain { chain, channel } if chain == id => Dest::Chain {
                        chain: copy,
                        channel,
                    },
                    Dest::Sidechain { slot, channel } => match slots.get(&slot) {
                        Some(new) => Dest::Sidechain {
                            slot: *new,
                            channel,
                        },
                        // The original keying a plugin elsewhere: that
                        // plugin keeps its one key.
                        None => return None,
                    },
                    other => other,
                };
                ((from, to) != (r.from, r.to)).then_some(Route { from, to, ..*r })
            })
            .collect();
        let keyed: HashSet<SlotId> = routes
            .iter()
            .filter_map(|r| match r.to {
                Dest::Sidechain { slot, .. } => Some(slot),
                _ => None,
            })
            .collect();

        // MIDI routes to its plugins play their copies too.
        let midi_routes: Vec<MidiRoute> = self
            .midi_routes
            .iter()
            .filter_map(|r| {
                // Only routes into the chain's plugins: one from a copied
                // plugin to anything outside would be heard twice.
                let slot = *slots.get(&r.to.slot()?)?;
                let from = match &r.from {
                    MidiSource::Plugin { slot } => MidiSource::Plugin {
                        slot: slots.get(slot).copied().unwrap_or(*slot),
                    },
                    other => other.clone(),
                };
                Some(MidiRoute {
                    from,
                    to: MidiDest::Plugin { slot },
                    ..r.clone()
                })
            })
            .collect();

        self.begin_batch();
        let mut warnings = Vec::new();
        let chain = self.build_chain(state, &keyed, &mut warnings);
        self.chains.insert(index + 1, chain);
        for route in routes {
            match self.validate_route(&route) {
                Ok(()) => self.routes.push(route),
                Err(err) => warnings.push(format!("a connection was not copied: {err}")),
            }
        }
        for mut route in midi_routes {
            route.id = MidiRouteId(self.alloc_id());
            self.midi_route_cells
                .insert(route.id, MidiRouteShared::new());
            self.midi_routes.push(route);
        }
        self.sync_sidechains();
        for slot in slots.into_values() {
            self.file_new_plugin(slot);
        }
        self.modified = true;
        self.commit_needed = true;
        self.end_batch();
        Ok((copy, warnings))
    }

    /// `Lead Vox copy`, or `Lead Vox copy 2` if that is taken.
    fn copy_name(&self, name: &str) -> String {
        let taken = |candidate: &str| self.chains.iter().any(|c| c.name == candidate);
        let first = format!("{name} copy");
        if !taken(&first) {
            return first;
        }
        (2..)
            .map(|n| format!("{name} copy {n}"))
            .find(|candidate| !taken(candidate))
            .unwrap_or(first)
    }

    /// Remove everything and start an empty session.
    pub fn new_session(&mut self) {
        self.load_session(Session::default());
    }

    /// Replace the current session. Plugins that cannot be loaded become
    /// placeholders that keep their saved state; the returned list describes
    /// everything that did not load cleanly.
    pub fn load_session(&mut self, session: Session) -> Vec<String> {
        let mut warnings = Vec::new();
        self.begin_batch();

        let old = std::mem::take(&mut self.chains);
        for chain in old {
            for slot in chain.slots {
                self.retire_slot(slot);
            }
        }
        self.routes.clear();
        self.midi_routes.clear();
        self.midi_route_cells.clear();
        self.learn = None;
        self.cue_state.clear();
        self.player = cue_runtime::CuePlayer::default();
        self.last_recalled = None;

        // No show comes near 2^63 ids: a counter that high is damage, and
        // would leave new chains, cues and snapshots sharing one id.
        let from_file = if session.next_id > u64::MAX / 2 {
            0
        } else {
            session.next_id
        };
        self.next_id = from_file.max(session.max_id().saturating_add(1)).max(1);
        self.name = session.name;
        self.shared
            .tempo_bpm
            .set(session.tempo_bpm.clamp(20.0, 400.0));
        self.recall_mode = session.recall_mode;
        self.latency_compensation = session.latency_compensation;
        self.set_time_signature(session.time_signature);
        self.midi_clock = session.midi_clock;
        self.clock_state = Default::default();
        self.tap = session.tap;
        self.update_beat_offset();

        // Plugins with a sidechain connection in the file are activated with
        // their sidechain from the start.
        let keyed: HashSet<SlotId> = session
            .routes
            .iter()
            .filter_map(|r| match r.to {
                Dest::Sidechain { slot, .. } => Some(slot),
                _ => None,
            })
            .collect();

        // Ids are how everything else finds a chain or a plugin: two with
        // the same id (a file merged or edited by hand) would make every
        // gain, mute, snapshot and cue meant for one act on the other. A
        // repeated id gets a new one; the chain or plugin still plays.
        let mut chain_ids = HashSet::new();
        let mut slot_ids = HashSet::new();
        for mut cs in session.chains {
            if !chain_ids.insert(cs.id) {
                let fresh = ChainId(self.alloc_id());
                warnings.push(format!(
                    "chain “{}” had the same id as another chain in the file; it was given a new one",
                    cs.name
                ));
                cs.id = fresh;
                chain_ids.insert(fresh);
            }
            for ss in &mut cs.slots {
                if !slot_ids.insert(ss.id) {
                    let fresh = SlotId(self.alloc_id());
                    warnings.push(format!(
                        "{} on “{}” had the same id as another plugin in the file; it was given a new one",
                        ss.plugin.name, cs.name
                    ));
                    if cs.stereo_from == Some(ss.id) {
                        cs.stereo_from = Some(fresh);
                    }
                    ss.id = fresh;
                    slot_ids.insert(fresh);
                }
            }
            let chain = self.build_chain(cs, &keyed, &mut warnings);
            self.chains.push(chain);
        }

        for route in session.routes {
            match self.validate_route(&route) {
                Ok(()) => self.routes.push(route),
                Err(err) => warnings.push(format!("a route was dropped: {err}")),
            }
        }
        // A sidechain connection that was dropped leaves its plugin without.
        self.sync_sidechains();
        for route in session.midi_routes {
            let route = route.normalized();
            match self.validate_midi_route(&route) {
                Ok(()) if !self.midi_route_cells.contains_key(&route.id) => {
                    self.midi_route_cells
                        .insert(route.id, MidiRouteShared::new());
                    self.midi_routes.push(route);
                }
                Ok(()) => warnings.push(format!("MIDI route {} is in the file twice", route.id)),
                Err(err) => warnings.push(format!("a MIDI route was dropped: {err}")),
            }
        }
        self.midi_port_labels = session.midi_port_labels;
        self.osc_settings = session.osc;
        self.osc_out.clear();
        self.controllers = session.controllers;
        self.controller_maps = session.controller_maps;
        self.active_map = session
            .active_controller_map
            .filter(|id| self.controller_maps.iter().any(|m| m.id == *id));
        self.touch_turn = session.touch_and_turn;
        self.pinned_chain = session.pinned_chain;
        self.control_runtime = Default::default();
        self.snapshots = session.snapshots;
        self.snapshot_folders = session.snapshot_folders;
        crate::snapshots::group_snapshots(&mut self.snapshots, &self.snapshot_folders);
        self.default_snapshot_filter = session.default_snapshot_filter;
        self.snapshot_options = session.snapshot_options;
        self.cue_lists = session
            .cue_lists
            .into_iter()
            .map(|mut list| {
                list.cues = list.cues.into_iter().map(Cue::normalized).collect();
                list
            })
            .collect();
        // The one cue list of older sessions becomes a list of groups, each
        // recalling its snapshot (the group keeps the cue's id, so MIDI
        // controls that fired it still do).
        if self.cue_lists.is_empty() && !session.cues.is_empty() {
            let id = CueListId(self.alloc_id());
            let mut cues = Vec::new();
            for old in session.cues {
                let recall = Cue::new(
                    CueId(self.alloc_id()),
                    "",
                    CueAction::Snapshot {
                        snapshot: old.snapshot,
                    },
                );
                cues.push(Cue::new(
                    old.id,
                    old.name,
                    CueAction::Group {
                        mode: GroupMode::FireAll,
                        cues: vec![recall],
                    },
                ));
            }
            self.cue_lists.push(CueList {
                id,
                name: "Cues".into(),
                number: 1,
                triggers_when_armed: false,
                cues,
            });
        }
        self.armed_list = session
            .armed_cue_list
            .filter(|id| self.cue_lists.iter().any(|l| l.id == *id))
            .or_else(|| self.cue_lists.first().map(|l| l.id));
        self.mappings = session.midi_mappings;
        self.renumber_repeats(&mut warnings);

        self.commit_needed = true;
        self.end_batch();
        self.modified = false;
        warnings
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        if self.stop().is_err() {
            // The audio callback still owns processors that belong to these
            // plugins. Destroying the plugins now would leave it with
            // dangling state, so leak them instead: a leak at shutdown is
            // harmless, a crash on the audio thread is not.
            log::error!("engine dropped while audio is running; leaking plugin instances");
            std::mem::forget(std::mem::take(&mut self.chains));
            std::mem::forget(std::mem::take(&mut self.retired));
        }
    }
}

/// Classify `(chain channel, hardware channel)` pairs.
fn classify_patch(mut pairs: Vec<(u32, u32)>, channels: u32) -> HardwarePatch {
    if pairs.is_empty() {
        return HardwarePatch::None;
    }
    pairs.sort_unstable();
    let first = pairs[0].1;
    let consecutive = pairs.len() == channels as usize
        && pairs
            .iter()
            .enumerate()
            .all(|(i, (ch, hw))| *ch == i as u32 && first.checked_add(i as u32) == Some(*hw));
    if consecutive {
        HardwarePatch::Consecutive(first)
    } else {
        HardwarePatch::Custom
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin::BuiltinLoader;

    #[test]
    fn tap_tempo_follows_the_taps() {
        let mut engine = Engine::new(Box::new(BuiltinLoader));
        let start = Instant::now();
        engine.tap_tempo_at(start);
        assert_eq!(engine.tempo(), 120.0, "one tap changes nothing");
        engine.tap_tempo_at(start + Duration::from_millis(600));
        assert!((engine.tempo() - 100.0).abs() < 1e-6);
        engine.tap_tempo_at(start + Duration::from_millis(1200));
        engine.tap_tempo_at(start + Duration::from_millis(1800));
        assert!((engine.tempo() - 100.0).abs() < 1e-6);
        // After a long pause the next tap starts a new measurement.
        engine.tap_tempo_at(start + Duration::from_secs(10));
        assert!((engine.tempo() - 100.0).abs() < 1e-6);
        engine.tap_tempo_at(start + Duration::from_millis(10_500));
        assert!((engine.tempo() - 120.0).abs() < 1e-6);
    }

    #[test]
    fn patch_classification() {
        assert_eq!(classify_patch(vec![], 2), HardwarePatch::None);
        assert_eq!(
            classify_patch(vec![(1, 5), (0, 4)], 2),
            HardwarePatch::Consecutive(4)
        );
        assert_eq!(classify_patch(vec![(0, 4)], 2), HardwarePatch::Custom);
        assert_eq!(
            classify_patch(vec![(0, 4), (1, 4)], 2),
            HardwarePatch::Custom
        );
        assert_eq!(
            classify_patch(vec![(0, 4), (0, 5)], 2),
            HardwarePatch::Custom
        );
    }
}
