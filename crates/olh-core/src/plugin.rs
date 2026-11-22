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
    /// The chain widths it can run at, if they are known: found by a scan,
    /// or when the plugin was last loaded. `None` until then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub widths: Option<Widths>,
    /// Whether it can take one channel in and give two out, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub widens: Option<bool>,
}

fn path_is_empty(path: &Path) -> bool {
    path.as_os_str().is_empty()
}

/// The widest chain there is, and so the widest a plugin is asked to be.
pub const MAX_WIDTH: usize = 64;

/// The chain widths a plugin can run at: the channel counts its main input
/// and its main output can both have (only its output, for a plugin with no
/// input), from 1 to [`MAX_WIDTH`].
///
/// A plugin only ever runs at the width of its chain. Nothing is summed,
/// spread or passed around it: a stereo plugin does not go on an 8-channel
/// chain, and a mono one does not go on a stereo chain.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Widths(u64);

impl Widths {
    pub const NONE: Self = Self(0);
    /// Every width from 1 to [`MAX_WIDTH`].
    pub const ANY: Self = Self(u64::MAX);

    /// Exactly these widths; anything outside 1..=[`MAX_WIDTH`] is ignored.
    pub fn of(widths: impl IntoIterator<Item = usize>) -> Self {
        widths
            .into_iter()
            .filter(|n| (1..=MAX_WIDTH).contains(n))
            .fold(Self::NONE, |set, n| Self(set.0 | 1 << (n - 1)))
    }

    /// The widths for which `fits` says yes, asked for each in turn.
    pub fn probe(mut fits: impl FnMut(usize) -> bool) -> Self {
        Self::of((1..=MAX_WIDTH).filter(|n| fits(*n)))
    }

    pub fn contains(self, channels: usize) -> bool {
        (1..=MAX_WIDTH).contains(&channels) && self.0 & (1 << (channels - 1)) != 0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn iter(self) -> impl Iterator<Item = usize> {
        (1..=MAX_WIDTH).filter(move |n| self.contains(*n))
    }

    /// Runs of consecutive widths, as (first, last).
    fn runs(self) -> Vec<(usize, usize)> {
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for n in self.iter() {
            match runs.last_mut() {
                Some((_, last)) if *last + 1 == n => *last = n,
                _ => runs.push((n, n)),
            }
        }
        runs
    }

    /// What it takes, in a few words for a list: *Stereo only*, *Mono or
    /// stereo*, *Up to 8 channels*, *2 or 6 channels*, *Any width*.
    pub fn describe(self) -> String {
        if self == Self::ANY {
            return "Any width".into();
        }
        match self.runs().as_slice() {
            [] => "No usable width".into(),
            [(1, 1)] => "Mono only".into(),
            [(2, 2)] => "Stereo only".into(),
            [(1, 2)] => "Mono or stereo".into(),
            [(1, last)] => format!("Up to {last} channels"),
            runs => {
                let parts: Vec<String> = runs
                    .iter()
                    .map(|(first, last)| match last - first {
                        0 => first.to_string(),
                        1 => format!("{first}, {last}"),
                        _ => format!("{first}–{last}"),
                    })
                    .collect();
                let (last, rest) = parts.split_last().expect("not empty");
                if rest.is_empty() {
                    format!("{last} channels")
                } else {
                    format!("{} or {last} channels", rest.join(", "))
                }
            }
        }
    }

    /// The same as a statement about the plugin: *is stereo only*, *is mono
    /// or stereo*, *takes up to 8 channels*, *takes 2 or 6 channels*.
    pub fn sentence(self) -> String {
        let description = self.describe();
        let lower = description[..1].to_lowercase() + &description[1..];
        if self == Self::ANY {
            "runs at any width".into()
        } else if self.is_empty() {
            "has no width it can run at".into()
        } else if lower.starts_with("mono") || lower.starts_with("stereo") {
            format!("is {lower}")
        } else {
            format!("takes {lower}")
        }
    }
}

impl std::fmt::Debug for Widths {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Widths({})", self.to_text())
    }
}

impl Widths {
    /// `any`, or the widths as runs: `1-2`, `2,6-8`; empty for none.
    fn to_text(self) -> String {
        if self == Self::ANY {
            return "any".into();
        }
        self.runs()
            .iter()
            .map(|(first, last)| {
                if first == last {
                    first.to_string()
                } else {
                    format!("{first}-{last}")
                }
            })
            .collect::<Vec<_>>()
            .join(",")
    }

    fn from_text(text: &str) -> Option<Self> {
        let text = text.trim();
        if text == "any" {
            return Some(Self::ANY);
        }
        let mut widths = Self::NONE;
        for part in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            let (first, last) = match part.split_once('-') {
                Some((a, b)) => (a.trim().parse().ok()?, b.trim().parse().ok()?),
                None => {
                    let n: usize = part.parse().ok()?;
                    (n, n)
                }
            };
            if first == 0 || first > last || last > MAX_WIDTH {
                return None;
            }
            widths = Self(widths.0 | Self::of(first..=last).0);
        }
        Some(widths)
    }
}

impl Serialize for Widths {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_text())
    }
}

impl<'de> Deserialize<'de> for Widths {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::from_text(&text)
            .ok_or_else(|| serde::de::Error::custom(format!("not a list of widths: {text}")))
    }
}

/// How wide a chain is, as the end of a sentence: *is mono*, *is stereo*,
/// *has 8 channels*.
pub fn chain_width_words(channels: usize) -> String {
    match channels {
        1 => "is mono".into(),
        2 => "is stereo".into(),
        n => format!("has {n} channels"),
    }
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
    /// Channel count of the chain where the plugin sits: its main output
    /// must be this wide; an adapter that cannot set that up refuses to
    /// activate.
    pub channels: usize,
    /// Channels of its main input: as many as `channels`, or one for a
    /// plugin that widens a mono-in chain to stereo (see
    /// [`crate::layout`]). A plugin with no input ignores it.
    pub input_channels: usize,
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
    /// Whether the transport is playing (for drum machines, arpeggiators
    /// and loopers that start and stop with it).
    pub playing: bool,
    /// Samples played since the transport was last at zero.
    pub song_samples: u64,
    /// Where the transport is, in quarter notes from zero.
    pub beats: f64,
    /// Where the current bar started, in quarter notes from zero.
    pub bar_start: f64,
}

impl Default for Transport {
    fn default() -> Self {
        Self {
            sample_rate: 48_000.0,
            tempo_bpm: 120.0,
            sample_pos: 0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: false,
            song_samples: 0,
            beats: 0.0,
            bar_start: 0.0,
        }
    }
}

impl Transport {
    /// The length of a bar in quarter notes.
    pub fn bar_length(num: u16, den: u16) -> f64 {
        num.max(1) as f64 * 4.0 / den.max(1) as f64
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

    /// The most parameter changes it can take in one block. Changes beyond
    /// that wait for the next block instead of being lost (a format whose
    /// per-block tables are fixed in size, like VST3's).
    fn max_param_events(&self) -> usize {
        usize::MAX
    }

    /// Whether changes made in its own editor are waiting to reach its
    /// processing (VST3's separate controller): a bypassed plugin is then
    /// still processed, so they are not held back until it is engaged.
    fn has_waiting_input(&self) -> bool {
        false
    }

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

    /// The chain widths it can run at, worked out without activating it;
    /// `None` if that cannot be known before trying. [`activate`]
    /// (Self::activate) must refuse any other width.
    fn channel_widths(&mut self) -> Option<Widths> {
        None
    }

    /// Whether it takes MIDI: an instrument, or an effect that is played or
    /// controlled with MIDI. Only these are offered as destinations of MIDI
    /// routes.
    fn accepts_midi(&self) -> bool {
        false
    }

    /// Whether it sends MIDI out (an arpeggiator, a sequencer, a MIDI
    /// effect): such a plugin can be where a MIDI route takes its MIDI
    /// from. What it sends comes out of `process` as [`EventKind::Midi`]
    /// events.
    fn produces_midi(&self) -> bool {
        false
    }

    /// Whether it can take one channel in and give two out: the plugin that
    /// widens a mono-in chain to stereo, then activated with one input
    /// channel. `None` if that cannot be known before trying.
    fn widens(&mut self) -> Option<bool> {
        None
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

    /// The presets the plugin comes with, by name, in order.
    fn factory_presets(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// Choose one of the presets it comes with. Returns a parameter the
    /// host must set to choose it (a VST3 program change), if any; the host
    /// sends it like any parameter change.
    fn load_factory_preset(&mut self, _index: usize) -> Result<Option<(u32, f64)>, PluginError> {
        Err(PluginError::Unsupported("presets".into()))
    }

    /// Load a preset file in its format's own form: `.aupreset` for an
    /// Audio Unit, `.vstpreset` for a VST3 plugin.
    fn load_preset_file(&mut self, _data: &[u8]) -> Result<(), PluginError> {
        Err(PluginError::Unsupported("preset files".into()))
    }

    /// What it is set to now, as a preset file of its format.
    fn save_preset_file(&mut self) -> Result<Vec<u8>, PluginError> {
        Err(PluginError::Unsupported("preset files".into()))
    }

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

/// The plugin's own input and output buffers, filled from the chain's and
/// copied back.
///
/// A plugin runs at the width of its chain (see [`Widths`]), so channels
/// map one to one: nothing is summed, spread or left to pass around the
/// plugin. A plugin with no input (an instrument, a generator) has only
/// outputs. Format adapters own one of these, point the plugin at
/// [`inputs`](Self::inputs) / [`outputs`](Self::outputs), and call
/// [`load`](Self::load) before and [`store`](Self::store) after processing.
#[derive(Debug)]
pub struct PortBuffers {
    pub inputs: AudioBuffer,
    pub outputs: AudioBuffer,
}

impl PortBuffers {
    /// Buffers for a plugin with `plugin_inputs` and `plugin_outputs` on its
    /// main buses: each the chain's width, no inputs at all, or one input
    /// for the plugin that widens a mono-in chain. (A sidechain key has
    /// inputs only.)
    pub fn new(plugin_inputs: usize, plugin_outputs: usize, max_block: usize) -> Self {
        debug_assert!(plugin_inputs <= 1 || plugin_outputs == 0 || plugin_inputs == plugin_outputs);
        Self {
            inputs: AudioBuffer::new(plugin_inputs, max_block),
            outputs: AudioBuffer::new(plugin_outputs, max_block),
        }
    }

    /// Copy the chain's channels to the plugin's inputs. A widening plugin's
    /// one input gets the first channel, which holds the mono signal.
    pub fn load(&mut self, chain: &AudioBuffer) {
        let frames = chain.frames();
        self.inputs.set_frames(frames);
        self.outputs.set_frames(frames);
        debug_assert!(self.inputs.channels() <= 1 || self.inputs.channels() == chain.channels());
        for ch in 0..self.inputs.channels().min(chain.channels()) {
            self.inputs
                .channel_mut(ch)
                .copy_from_slice(chain.channel(ch));
        }
    }

    /// Copy the plugin's outputs back over the chain's channels.
    pub fn store(&self, chain: &mut AudioBuffer) {
        debug_assert_eq!(self.outputs.channels(), chain.channels());
        for ch in 0..self.outputs.channels().min(chain.channels()) {
            chain
                .channel_mut(ch)
                .copy_from_slice(self.outputs.channel(ch));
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
    fn channels_go_through_one_to_one() {
        let mut c = chain(2, &[1.0, 0.25]);
        let mut ports = PortBuffers::new(2, 2, 4);
        ports.load(&c);
        assert_eq!(ports.inputs.channel(0), &[1.0; 4]);
        assert_eq!(ports.inputs.channel(1), &[0.25; 4]);
        ports.outputs.channel_mut(0).fill(0.5);
        ports.outputs.channel_mut(1).fill(0.75);
        ports.store(&mut c);
        assert_eq!(c.channel(0), &[0.5; 4]);
        assert_eq!(c.channel(1), &[0.75; 4]);
    }

    #[test]
    fn an_instrument_has_outputs_only() {
        let mut c = chain(2, &[0.3, 0.3]);
        let mut ports = PortBuffers::new(0, 2, 4);
        ports.load(&c);
        ports.outputs.channel_mut(0).fill(0.1);
        ports.outputs.channel_mut(1).fill(0.2);
        ports.store(&mut c);
        assert_eq!(c.channel(0), &[0.1; 4]);
        assert_eq!(c.channel(1), &[0.2; 4]);
    }

    #[test]
    fn widths_read_naturally() {
        assert_eq!(Widths::of([1]).describe(), "Mono only");
        assert_eq!(Widths::of([2]).describe(), "Stereo only");
        assert_eq!(Widths::of([1, 2]).describe(), "Mono or stereo");
        assert_eq!(Widths::of(1..=8).describe(), "Up to 8 channels");
        assert_eq!(Widths::of([2, 6]).describe(), "2 or 6 channels");
        assert_eq!(Widths::of([2, 6, 7, 8]).describe(), "2 or 6–8 channels");
        assert_eq!(Widths::of([4]).describe(), "4 channels");
        assert_eq!(Widths::ANY.describe(), "Any width");
        assert_eq!(Widths::NONE.describe(), "No usable width");
        assert_eq!(Widths::of([2]).sentence(), "is stereo only");
        assert_eq!(Widths::of([1, 2]).sentence(), "is mono or stereo");
        assert_eq!(Widths::of(1..=8).sentence(), "takes up to 8 channels");
        assert_eq!(Widths::ANY.sentence(), "runs at any width");
        assert_eq!(chain_width_words(1), "is mono");
        assert_eq!(chain_width_words(8), "has 8 channels");
    }

    #[test]
    fn widths_hold_one_to_sixty_four_and_round_trip_as_text() {
        let set = Widths::of([0, 1, 2, 64, 65]);
        assert_eq!(set.iter().collect::<Vec<_>>(), vec![1, 2, 64]);
        assert!(set.contains(64) && !set.contains(0) && !set.contains(65));
        assert_eq!(Widths::probe(|n| n % 2 == 0).iter().count(), 32);
        for widths in [
            Widths::ANY,
            Widths::of([2]),
            Widths::of([1, 2, 6, 7, 8]),
            Widths::NONE,
        ] {
            let json = serde_json::to_string(&widths).unwrap();
            assert_eq!(
                serde_json::from_str::<Widths>(&json).unwrap(),
                widths,
                "{json}"
            );
        }
        assert_eq!(
            serde_json::to_string(&Widths::of([1, 2, 6, 7, 8])).unwrap(),
            "\"1-2,6-8\""
        );
        assert!(serde_json::from_str::<Widths>("\"0-2\"").is_err());
        assert!(serde_json::from_str::<Widths>("\"stereo\"").is_err());
        // A descriptor saved before widths were known reads as not known.
        let old = r#"{"format":"vst3","id":"X","name":"Y"}"#;
        assert_eq!(
            serde_json::from_str::<PluginDescriptor>(old)
                .unwrap()
                .widths,
            None
        );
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
