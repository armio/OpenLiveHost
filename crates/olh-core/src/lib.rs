//! # olh-core
//!
//! The format-independent heart of OpenLiveHost:
//!
//! * [`plugin`] — the abstraction every plugin format is adapted to
//! * [`engine`] — the control-thread [`Engine`]: chains, routing,
//!   snapshots, cues, MIDI mappings, sessions
//! * [`graph`] — the audio-thread [`RtProcessor`] the engine feeds
//! * [`parallel`] — chains processed on several cores at once
//! * [`layout`] — how wide the signal is at each plugin of a chain
//! * [`load`] — the recorded timeline of DSP load
//! * [`session`] — the serializable show file model
//! * [`builtin`] — utility plugins (trim, alignment delay, test tone)
//!
//! This crate has no audio device, GUI or plugin-format dependencies and is
//! fully testable on any platform.

pub mod buffer;
pub mod builtin;
pub mod delay;
pub mod engine;
pub mod graph;
pub mod layout;
pub mod load;
pub mod midi;
pub mod parallel;
pub mod plugin;
pub mod session;
pub mod util;

pub use buffer::AudioBuffer;
pub use engine::{
    Chain, ChainMeters, ChainTiming, Engine, EngineError, EngineEvent, EngineStats, HardwarePatch,
    PluginMeters, SidechainPatch, SidechainSource, Slot, Timing, MAX_CHAIN_CHANNELS,
};
pub use graph::{AudioConfig, RtProcessor};
pub use load::{CoreKind, CoreProbe, LoadHistory, LoadMarker, LoadPoint, LoadSummary, MarkerKind};
pub use midi::{ControlTarget, MidiMapping, MidiMessage, MidiTrigger};
pub use parallel::{HelperSetup, MAX_HELPERS};
pub use plugin::{
    ActivateConfig, Event, EventKind, EventQueue, ParamInfo, ParentWindow, PluginDescriptor,
    PluginError, PluginEvent, PluginFormat, PluginInstance, PluginLoader, PluginProcessor,
    PortBuffers, ProcessContext, Transport, Widths, MAX_WIDTH,
};
pub use session::{
    ChainId, Cue, CueId, Dest, RecallMode, Route, Session, SessionError, SlotId, Snapshot,
    SnapshotId, Source,
};
