//! The format-independent plugin abstraction.
//!
//! Every plugin format (CLAP, VST3, Audio Unit, built-in) is adapted to two
//! objects with very different threading rules:
//!
//! * [`PluginInstance`] lives on the **main thread**. It owns the plugin,
//!   its parameters, state and editor. It is deliberately not `Send`: Cocoa
//!   views, VST3 edit controllers and most plugin GUIs must stay on the thread
//!   that created them.
//! * [`PluginProcessor`] is handed out by [`PluginInstance::activate`] and is
//!   moved to the **audio thread**, where its `process` is called once per
//!   block. It must never block, allocate or take locks.
//!
//! Parameter values crossing this API are always **normalized** (`0.0..=1.0`).

use std::any::Any;
use std::ffi::c_void;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::buffer::AudioBuffer;

/// The plugin formats OpenLiveHost can host.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
#[serde(rename_all = "lowercase")]
pub enum PluginFormat {
    Builtin,
    #[serde(rename = "au")]
    AudioUnit,
    Vst3,
    Clap,
}

impl PluginFormat {
    pub fn label(self) -> &'static str {
        match self {
            PluginFormat::Builtin => "Built-in",
            PluginFormat::AudioUnit => "AU",
            PluginFormat::Vst3 => "VST3",
            PluginFormat::Clap => "CLAP",
        }
    }
}

/// Everything needed to find and re-instantiate a plugin.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PluginDescriptor {
    pub format: PluginFormat,
    /// Format-specific stable identifier:
    /// * CLAP: the plugin id (`com.vendor.plugin`)
    /// * VST3: the 32 hex digit class id
    /// * Audio Unit: `type:subtype:manufacturer` four-char codes
    /// * Built-in: the built-in's name
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub vendor: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub category: String,
    /// Bundle or library path. Empty for Audio Units (found through the
    /// system component registry) and built-ins.
    #[serde(default, skip_serializing_if = "path_is_empty")]
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_instrument: bool,
}

fn path_is_empty(path: &Path) -> bool {
    path.as_os_str().is_empty()
}

impl PluginDescriptor {
    /// True if `other` refers to the same plugin (same format and id),
    /// regardless of where it is installed or which version it is.
    pub fn same_plugin(&self, other: &PluginDescriptor) -> bool {
        self.format == other.format && self.id == other.id
    }
}

/// Static description of one plugin parameter.
#[derive(Clone, Debug, PartialEq)]
pub struct ParamInfo {
    pub id: u32,
    pub name: String,
    /// Unit label, e.g. `dB` or `ms`.
    pub unit: String,
    /// Group / module path, e.g. `Band 1`.
    pub group: String,
    /// Normalized default value.
    pub default: f64,
    /// Number of discrete steps: 0 = continuous, 1 = on/off, n = n + 1 states.
    pub steps: u32,
    pub automatable: bool,
    pub read_only: bool,
    pub hidden: bool,
    /// This parameter is the plugin's own bypass switch.
    pub is_bypass: bool,
}

impl ParamInfo {
    pub fn new(id: u32, name: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            unit: String::new(),
            group: String::new(),
            default: 0.0,
            steps: 0,
            automatable: true,
            read_only: false,
            hidden: false,
            is_bypass: false,
        }
    }

    /// Should this parameter be stored in snapshots and offered for mapping?
    pub fn is_recallable(&self) -> bool {
        self.automatable && !self.read_only
    }
}

/// Audio configuration a plugin is activated with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActivateConfig {
    pub sample_rate: f64,
    /// Largest block `process` will ever be called with.
    pub max_block: usize,
    /// Channel count of the chain the plugin sits in. Adapters try to
    /// configure the plugin's main buses to match and convert if they cannot.
    pub channels: usize,
    /// Channels of sidechain (key) signal the host will supply with every
    /// block, or 0 if nothing is connected to the plugin's sidechain. Never
    /// more than [`PluginInstance::sidechain_channels`] reported.
    pub sidechain_channels: usize,
}

/// Musical time handed to plugins with every block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transport {
    pub sample_rate: f64,
    pub tempo_bpm: f64,
    /// Samples processed since the engine started.
    pub sample_pos: u64,
    pub time_sig_num: u16,
    pub time_sig_den: u16,
}

impl Default for Transport {
    fn default() -> Self {
        Self {
            sample_rate: 48_000.0,
            tempo_bpm: 120.0,
            sample_pos: 0,
            time_sig_num: 4,
            time_sig_den: 4,
        }
    }
}

/// A timestamped event travelling to or from a plugin on the audio thread.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event {
    /// Frame offset within the current block.
    pub offset: u32,
    pub kind: EventKind,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EventKind {
    /// Set a parameter to a normalized value.
    Param { id: u32, value: f64 },
    /// The user grabbed a control in the plugin's editor (plugin → host).
    ParamGestureBegin { id: u32 },
    /// The user released a control in the plugin's editor (plugin → host).
    ParamGestureEnd { id: u32 },
    /// A short (channel voice) MIDI message.
    Midi([u8; 3]),
}

impl Event {
    pub fn param(id: u32, value: f64) -> Self {
        Self {
            offset: 0,
            kind: EventKind::Param { id, value },
        }
    }

    pub fn midi(offset: u32, data: [u8; 3]) -> Self {
        Self {
            offset,
            kind: EventKind::Midi(data),
        }
    }
}

/// A fixed-capacity event list that never reallocates on the audio thread.
#[derive(Debug)]
pub struct EventQueue {
    events: Vec<Event>,
    capacity: usize,
    overflowed: bool,
}

impl EventQueue {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            events: Vec::with_capacity(capacity),
            capacity,
            overflowed: false,
        }
    }

    /// Append an event. Returns `false` (and drops the event) when full.
    #[inline]
    pub fn push(&mut self, event: Event) -> bool {
        if self.events.len() < self.capacity {
            self.events.push(event);
            true
        } else {
            self.overflowed = true;
            false
        }
    }

    #[inline]
    pub fn clear(&mut self) {
        self.events.clear();
        self.overflowed = false;
    }

    #[inline]
    pub fn is_full(&self) -> bool {
        self.events.len() >= self.capacity
    }

    /// True if an event was dropped since the last `clear`.
    pub fn overflowed(&self) -> bool {
        self.overflowed
    }

    #[inline]
    pub fn as_slice(&self) -> &[Event] {
        &self.events
    }
}

impl std::ops::Deref for EventQueue {
    type Target = [Event];
    fn deref(&self) -> &[Event] {
        &self.events
    }
}

/// Everything a plugin gets for one block.
pub struct ProcessContext<'a> {
    /// The chain's audio, processed **in place**. Its channel count is the
    /// `channels` the plugin was activated with.
    pub audio: &'a mut AudioBuffer,
    /// The sidechain (key) signal for this block, if the plugin was
    /// activated with one. As many channels as it was activated with and as
    /// many frames as `audio`.
    pub sidechain: Option<&'a AudioBuffer>,
    /// Host → plugin events for this block, ordered by offset.
    pub events_in: &'a [Event],
    /// Plugin → host events produced during this block.
    pub events_out: &'a mut EventQueue,
    pub transport: &'a Transport,
}

/// The real-time half of a plugin. Lives on the audio thread.
pub trait PluginProcessor: Send {
    /// Process one block in place. Must be real-time safe.
    fn process(&mut self, ctx: &mut ProcessContext<'_>);

    /// Clear delay lines, envelopes and other processing state.
    fn reset(&mut self) {}

    /// Used by adapters to get their concrete processor back in
    /// [`PluginInstance::deactivate`].
    fn into_any(self: Box<Self>) -> Box<dyn Any + Send>;
}

/// Native window a plugin editor is embedded into.
#[derive(Clone, Copy, Debug)]
pub enum ParentWindow {
    /// `NSView*`
    Cocoa(*mut c_void),
    /// `HWND`
    Win32(*mut c_void),
    /// X11 window id
    X11(u32),
}

/// Notifications a plugin raises for its host, collected by
/// [`PluginInstance::idle`].
#[derive(Clone, Debug, PartialEq)]
pub enum PluginEvent {
    /// A parameter was changed from the plugin's own editor.
    ParamChanged { id: u32, value: f64 },
    /// The parameter list or the values of many parameters changed.
    ParamsChanged,
    /// The processing latency changed; a restart applies it.
    LatencyChanged,
    /// The plugin asks to be deactivated and activated again.
    RestartRequested,
    /// The editor wants its window resized.
    EditorResized { width: u32, height: u32 },
    /// The plugin closed its own editor.
    EditorClosed,
}

#[derive(Debug, thiserror::Error)]
pub enum PluginError {
    #[error("plugin not found: {0}")]
    NotFound(String),
    #[error("failed to load plugin: {0}")]
    Load(String),
    #[error("plugin does not support this: {0}")]
    Unsupported(String),
    #[error("plugin state error: {0}")]
    State(String),
    #[error("{0}")]
    Failed(String),
}

impl PluginError {
    pub fn failed(msg: impl Into<String>) -> Self {
        PluginError::Failed(msg.into())
    }
}

/// The main-thread half of a plugin.
pub trait PluginInstance {
    fn descriptor(&self) -> &PluginDescriptor;

    /// Prepare for processing and hand out the real-time half.
    fn activate(
        &mut self,
        config: &ActivateConfig,
    ) -> Result<Box<dyn PluginProcessor>, PluginError>;

    /// Take the real-time half back and release processing resources.
    /// Called on the main thread once the audio thread no longer uses it.
    fn deactivate(&mut self, processor: Box<dyn PluginProcessor>);

    /// Processing latency in samples (valid while activated).
    fn latency_samples(&mut self) -> u32 {
        0
    }

    /// How many channels of sidechain (key) signal the plugin can take when
    /// it sits on a chain `channels` wide. 0 means it has no sidechain input.
    fn sidechain_channels(&mut self, _channels: usize) -> usize {
        0
    }

    fn params(&mut self) -> Vec<ParamInfo>;

    /// Current normalized value of a parameter.
    fn param_value(&mut self, id: u32) -> Option<f64>;

    /// Human-readable text for a normalized value, without the unit.
    fn param_text(&mut self, id: u32, value: f64) -> String;

    /// Tell the main-thread side that the host changed a parameter. The
    /// engine *also* delivers the change to the processor as an event; this
    /// call keeps the plugin's controller/editor in sync and makes the change
    /// stick while the plugin is not being processed.
    fn param_changed_by_host(&mut self, id: u32, value: f64);

    fn save_state(&mut self) -> Result<Vec<u8>, PluginError>;

    fn load_state(&mut self, data: &[u8]) -> Result<(), PluginError>;

    fn has_editor(&mut self) -> bool {
        false
    }

    /// Create the editor inside `parent` and return its size in logical pixels.
    fn open_editor(&mut self, _parent: ParentWindow) -> Result<(u32, u32), PluginError> {
        Err(PluginError::Unsupported("no editor".into()))
    }

    fn close_editor(&mut self) {}

    fn editor_is_open(&self) -> bool {
        false
    }

    fn editor_can_resize(&mut self) -> bool {
        false
    }

    /// Ask the editor to take a new size (the user resized the window).
    /// Returns the size the plugin actually accepted.
    fn resize_editor(&mut self, width: u32, height: u32) -> (u32, u32) {
        (width, height)
    }

    /// Called regularly on the main thread. Adapters run plugin main-thread
    /// callbacks here and report anything the host should react to.
    fn idle(&mut self, _events: &mut Vec<PluginEvent>) {}
}

/// Creates plugin instances from descriptors. Implemented by the format
/// hosts; the engine only ever sees this trait.
pub trait PluginLoader {
    fn instantiate(
        &mut self,
        descriptor: &PluginDescriptor,
    ) -> Result<Box<dyn PluginInstance>, PluginError>;
}

/// Scratch buffers that adapt a chain's channel count to a plugin's main
/// input and output buses.
///
/// Format adapters own one of these, point the plugin at
/// [`inputs`](Self::inputs) / [`outputs`](Self::outputs), and call
/// [`load`](Self::load) before and [`store`](Self::store) after processing.
#[derive(Debug)]
pub struct PortBuffers {
    pub inputs: AudioBuffer,
    pub outputs: AudioBuffer,
}

impl PortBuffers {
    pub fn new(plugin_inputs: usize, plugin_outputs: usize, max_block: usize) -> Self {
        Self {
            inputs: AudioBuffer::new(plugin_inputs, max_block),
            outputs: AudioBuffer::new(plugin_outputs, max_block),
        }
    }

    /// Fill the plugin's input channels from the chain buffer.
    ///
    /// * Matching channels are copied 1:1.
    /// * A mono chain feeds every plugin input.
    /// * A mono plugin on a wider chain receives the average of the first two
    ///   chain channels.
    /// * Extra plugin inputs are silent.
    pub fn load(&mut self, chain: &AudioBuffer) {
        let frames = chain.frames();
        let chain_ch = chain.channels();
        let plug_ch = self.inputs.channels();
        self.inputs.set_frames(frames);
        self.outputs.set_frames(frames);

        if plug_ch == 1 && chain_ch >= 2 {
            let (a, b) = (chain.channel(0), chain.channel(1));
            for ((dst, a), b) in self.inputs.channel_mut(0).iter_mut().zip(a).zip(b) {
                *dst = 0.5 * (*a + *b);
            }
            return;
        }

        for ch in 0..plug_ch {
            if ch < chain_ch {
                self.inputs
                    .channel_mut(ch)
                    .copy_from_slice(chain.channel(ch));
            } else if chain_ch == 1 {
                self.inputs
                    .channel_mut(ch)
                    .copy_from_slice(chain.channel(0));
            } else {
                self.inputs.clear_channel(ch);
            }
        }
    }

    /// Write the plugin's output channels back to the chain buffer.
    ///
    /// * Matching channels are copied 1:1.
    /// * A mono plugin output feeds every chain channel.
    /// * Chain channels the plugin has no output for pass through untouched.
    pub fn store(&self, chain: &mut AudioBuffer) {
        let chain_ch = chain.channels();
        let plug_ch = self.outputs.channels();
        if plug_ch == 0 {
            return;
        }
        for ch in 0..chain_ch {
            if ch < plug_ch {
                chain
                    .channel_mut(ch)
                    .copy_from_slice(self.outputs.channel(ch));
            } else if plug_ch == 1 {
                chain
                    .channel_mut(ch)
                    .copy_from_slice(self.outputs.channel(0));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chain(channels: usize, values: &[f32]) -> AudioBuffer {
        let mut buf = AudioBuffer::new(channels, 4);
        for (ch, v) in values.iter().enumerate() {
            buf.channel_mut(ch).fill(*v);
        }
        buf
    }

    #[test]
    fn stereo_chain_into_mono_plugin_and_back() {
        let mut c = chain(2, &[1.0, 0.0]);
        let mut ports = PortBuffers::new(1, 1, 4);
        ports.load(&c);
        assert_eq!(ports.inputs.channel(0), &[0.5; 4]);
        ports.outputs.channel_mut(0).fill(0.25);
        ports.store(&mut c);
        assert_eq!(c.channel(0), &[0.25; 4]);
        assert_eq!(c.channel(1), &[0.25; 4]);
    }

    #[test]
    fn mono_chain_into_stereo_plugin() {
        let mut c = chain(1, &[0.5]);
        let mut ports = PortBuffers::new(2, 2, 4);
        ports.load(&c);
        assert_eq!(ports.inputs.channel(0), &[0.5; 4]);
        assert_eq!(ports.inputs.channel(1), &[0.5; 4]);
        ports.outputs.channel_mut(0).fill(0.1);
        ports.outputs.channel_mut(1).fill(0.9);
        ports.store(&mut c);
        assert_eq!(c.channel(0), &[0.1; 4]);
    }

    #[test]
    fn extra_chain_channels_pass_through() {
        let mut c = chain(4, &[1.0, 2.0, 3.0, 4.0]);
        let mut ports = PortBuffers::new(2, 2, 4);
        ports.load(&c);
        ports.outputs.clear();
        ports.store(&mut c);
        assert_eq!(c.channel(0), &[0.0; 4]);
        assert_eq!(c.channel(1), &[0.0; 4]);
        assert_eq!(c.channel(2), &[3.0; 4]);
        assert_eq!(c.channel(3), &[4.0; 4]);
    }

    #[test]
    fn event_queue_never_grows() {
        let mut q = EventQueue::with_capacity(2);
        assert!(q.push(Event::param(1, 0.5)));
        assert!(q.push(Event::param(2, 0.5)));
        assert!(!q.push(Event::param(3, 0.5)));
        assert!(q.overflowed());
        assert_eq!(q.len(), 2);
        q.clear();
        assert!(!q.overflowed());
        assert!(q.is_empty());
    }
}
