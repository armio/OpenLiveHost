//! # olh-core
//!
//! The format-independent heart of OpenLiveHost:
//!
//! * [`plugin`] — the abstraction every plugin format is adapted to
//! * [`engine`] — the control-thread [`Engine`]: chains, routing,
//!   snapshots, cues, MIDI mappings and routes, sessions
//! * [`graph`] — the audio-thread [`RtProcessor`] the engine feeds
//! * [`parallel`] — chains processed on several cores at once
//! * [`layout`] — how wide the signal is at each plugin of a chain
//! * [`cues`] — cue lists: groups, waits, fades and stepping
//! * [`load`] — the recorded timeline of DSP load
//! * [`midi_route`] — MIDI from the inputs to plugins, filtered and scaled
//! * [`osc`] and [`remote`] — Open Sound Control, and control from a network
//! * [`session`] — the serializable show file model
//! * [`snapshots`] — what a snapshot recalls, and snapshot folders
//! * [`builtin`] — utility plugins (trim, alignment delay, test tone)
//! * [`control`] — everything a person does in the app, as commands an
//!   agent or a script sends
//!
//! This crate has no audio device, GUI or plugin-format dependencies and is
//! fully testable on any platform.

pub mod buffer;
pub mod builtin;
pub mod control;
pub mod controllers;
pub mod cues;
pub mod delay;
pub mod engine;
pub mod graph;
pub mod layout;
pub mod load;
pub mod midi;
pub mod midi_route;
pub mod osc;
pub mod parallel;
pub mod plugin;
pub mod remote;
pub mod session;
pub mod snapshots;
pub mod transport;
pub mod util;

pub use buffer::AudioBuffer;
pub use cues::{Cue, CueAction, CueList, CueTarget, GroupMode, PatchChange, Step};
pub use engine::{
    Chain, ChainLinks, ChainMeters, ChainTiming, Engine, EngineError, EngineEvent, EngineStats,
    HardwarePatch, PluginMeters, SidechainPatch, SidechainSource, Slot, Timing, MAX_CHAIN_CHANNELS,
};
pub use graph::{AudioConfig, RtProcessor};
pub use load::{CoreKind, CoreProbe, LoadHistory, LoadMarker, LoadPoint, LoadSummary, MarkerKind};
pub use midi::{ControlTarget, MidiMapping, MidiMessage, MidiTrigger};
pub use midi_route::{note_name, parse_note};
pub use midi_route::{
    Channels, Controllers, Kinds, MessageKind, MidiDest, MidiFilter, MidiInput, MidiOutput,
    MidiPortInput, MidiRoute, MidiSource, MidiTransform, ValueRange,
};
pub use parallel::{HelperSetup, MAX_HELPERS};
pub use plugin::{
    ActivateConfig, Event, EventKind, EventQueue, ParamInfo, ParentWindow, PluginDescriptor,
    PluginError, PluginEvent, PluginFormat, PluginInstance, PluginLoader, PluginProcessor,
    PortBuffers, ProcessContext, Transport, Widths, MAX_WIDTH,
};
pub use session::{
    ChainColor, ChainId, CueId, CueListId, Dest, MidiRouteId, RecallMode, Route, Session,
    SessionError, SlotId, Snapshot, SnapshotFolderId, SnapshotId, Source,
};
pub use session::{PluginSettings, PluginSnapshot, PluginSnapshotId};
pub use snapshots::{
    NewPluginFilter, SnapshotFilter, SnapshotFolder, SnapshotItem, SnapshotOptions, SnapshotPart,
    UnknownPlugins,
};
