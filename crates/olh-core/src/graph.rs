//! The real-time side of the engine.
//!
//! # Ownership model
//!
//! The control thread compiles the session into an immutable [`Graph`]: an
//! ordered list of chains with pre-resolved routing. The audio thread owns
//! exactly one graph at a time and swaps to a new one when it arrives over a
//! lock-free queue; the old graph travels back on a second queue so that it
//! is always freed on the control thread.
//!
//! Chains and plugin slots outlive individual graphs, so their real-time
//! state lives in reference-counted cells ([`ChainShared`], [`SlotShared`])
//! that successive graphs share. Two rules make that sound:
//!
//! 1. The mutable part of a cell (`rt`) is only ever touched by the thread
//!    that is processing it in the current block, and only one graph is
//!    processed at a time. A chain's cells (its own, its plugins' and the
//!    history of its output) belong to the thread that claimed the chain;
//!    chains that do not feed each other can be processed by different
//!    threads at once (see [`crate::parallel`]), and a chain is only read
//!    by the chains after it once it is done.
//! 2. The control thread only touches `rt` once it holds the *last*
//!    reference to the cell (`Arc::get_mut`), which proves no graph on the
//!    audio thread can still reach it.
//!
//! Everything else in a cell is atomics, written by one side and read by the
//! other.
//!
//! The recent past of a source, kept for latency compensation
//! ([`History`]), is a cell of the same kind: written by the thread that
//! processes its source (the device's thread, for a hardware input), and
//! read by the chains that read that source, once it is done.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

use rtrb::{Consumer, Producer, PushError, RingBuffer};

use crate::buffer::{add_scaled, apply_gain_ramp, AudioBuffer};
use crate::delay::DelayLine;
use crate::load::{CoreKind, CoreProbe, LoadMeter, LoadSample};
use crate::midi::{message_len, MidiMessage, MidiTrigger};
use crate::midi_route::{MidiFilter, MidiPacket, MidiTransform, RouteState, MIDI_QUEUE_CAPACITY};

/// Where a route's MIDI goes in one graph.
#[derive(Clone, Copy, Debug)]
pub(crate) enum RouteTarget {
    /// A plugin: its id, and where it is in this graph.
    Plugin {
        id: SlotId,
        chain: usize,
        slot: usize,
    },
    /// A MIDI output port, by number.
    Port(u16),
}

impl RouteTarget {
    /// The same plugin or port, wherever it sits in either graph.
    fn same_place(&self, other: &RouteTarget) -> bool {
        match (self, other) {
            (RouteTarget::Plugin { id: a, .. }, RouteTarget::Plugin { id: b, .. }) => a == b,
            (RouteTarget::Port(a), RouteTarget::Port(b)) => a == b,
            _ => false,
        }
    }
}
use crate::parallel::{CoresSeen, HelperSetup, Helpers, Job, Schedule};
use crate::plugin::{Event, EventKind, EventQueue, PluginProcessor, ProcessContext, Transport};
use crate::session::SlotId;
use crate::util::{AtomicF32, AtomicF64, NoDenormals};

/// Parameter events that can be queued for one plugin between two blocks.
/// Anything beyond this waits on the control thread and is sent later.
pub(crate) const PARAM_QUEUE_CAPACITY: usize = 4096;
/// Parameter events delivered to one plugin in a single block.
const MAX_EVENTS_PER_BLOCK: usize = 1024;
/// MIDI messages delivered to one plugin in a single block; more than
/// anyone plays in one.
const MAX_MIDI_PER_BLOCK: usize = 1024;
/// Length of the bypass crossfade.
const BYPASS_FADE_SECONDS: f32 = 0.010;
/// How long a bypassed plugin's output must have been silent, while it is
/// fed silence, before it is no longer processed: longer than the gap
/// between a long delay's echoes, so a tail that has not died is never
/// frozen in it.
const BYPASS_REST_SECONDS: f64 = 5.0;
/// Quieter than this (−100 dBFS) is silence, for a bypassed plugin's tail.
const BYPASS_SILENCE: f32 = 1e-5;

/// What every plugin is handed for one block: the graph being processed and
/// what came in from the hardware, for its sidechain, and the transport.
#[derive(Clone, Copy)]
struct Block<'a> {
    graph: &'a Graph,
    hw_in: &'a AudioBuffer,
    transport: &'a Transport,
}

/// Real-time state of one plugin slot, shared by every graph that contains it.
pub(crate) struct SlotShared {
    pub id: SlotId,
    /// Written by the control thread, read by the audio thread.
    pub bypass: AtomicBool,
    /// The plugin's output is silenced (it keeps running).
    pub mute: AtomicBool,
    /// Channels of sidechain signal the plugin was activated with.
    pub sidechain: usize,
    /// Peak level per chain channel of what the plugin is given and of what
    /// leaves it (after the bypass crossfade), since the meters were last
    /// read. Written by the audio thread, read and reset by the control
    /// thread.
    pub input_peaks: Vec<AtomicF32>,
    pub output_peaks: Vec<AtomicF32>,
    rt: UnsafeCell<SlotRt>,
}

// SAFETY: see the module documentation. `rt` is only accessed by the thread
// processing the owning graph, or through `Arc::get_mut`.
unsafe impl Sync for SlotShared {}

struct SlotRt {
    processor: Option<Box<dyn PluginProcessor>>,
    params: Consumer<Event>,
    /// MIDI the routes sent the plugin since its last block.
    midi: Vec<Event>,
    events_in: Vec<Event>,
    events_out: EventQueue,
    /// Copy of the unprocessed signal, for the bypass crossfade.
    dry: AudioBuffer,
    /// The plugin's latency, and the unprocessed signal delayed by as much:
    /// bypassed, the plugin passes its input on exactly as late as it
    /// passes on its own output, so bypassing never shifts the timing.
    latency: usize,
    dry_line: Option<DelayLine>,
    /// Samples the plugin still has to be fed, coming back from a full
    /// bypass (in which it was fed silence, or rested), before its output
    /// is valid again and the crossfade back to it starts.
    warmup: usize,
    /// Whether the previous block was bypassed.
    was_bypassed: bool,
    /// Samples of silence the plugin has given back in a row, fed silence
    /// while fully bypassed; from `rest_after` on its tail has died, and it
    /// is no longer processed.
    quiet: usize,
    rest_after: usize,
    /// The sidechain signal, mixed afresh for every block.
    key: AudioBuffer,
    /// 0 = fully processed, 1 = fully bypassed.
    bypass_mix: f32,
    fade_step: f32,
    /// What the output is multiplied by: 0 muted, 1 heard, in between while
    /// a mute ramps.
    mute_gain: f32,
}

/// How an activated plugin sits in its chain.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SlotLayout {
    /// Channels of the chain.
    pub channels: usize,
    /// Channels of sidechain signal it was activated with.
    pub sidechain: usize,
    /// The latency it reported, in samples.
    pub latency: usize,
}

impl SlotShared {
    /// Wrap an activated processor. Returns the shared cell and the sending
    /// end of its parameter queue.
    pub fn new(
        id: SlotId,
        processor: Box<dyn PluginProcessor>,
        layout: SlotLayout,
        config: &AudioConfig,
        bypass: bool,
        mute: bool,
    ) -> (Arc<Self>, Producer<Event>) {
        let SlotLayout {
            channels,
            sidechain,
            latency,
        } = layout;
        let (max_block, sample_rate) = (config.max_block, config.sample_rate);
        let rest_after = (BYPASS_REST_SECONDS * sample_rate).max(1.0) as usize;
        let (tx, rx) = RingBuffer::new(PARAM_QUEUE_CAPACITY);
        let shared = Arc::new(Self {
            id,
            bypass: AtomicBool::new(bypass),
            mute: AtomicBool::new(mute),
            sidechain,
            input_peaks: (0..channels).map(|_| AtomicF32::new(0.0)).collect(),
            output_peaks: (0..channels).map(|_| AtomicF32::new(0.0)).collect(),
            rt: UnsafeCell::new(SlotRt {
                processor: Some(processor),
                params: rx,
                midi: Vec::with_capacity(MAX_MIDI_PER_BLOCK),
                events_in: Vec::with_capacity(MAX_EVENTS_PER_BLOCK + MAX_MIDI_PER_BLOCK),
                events_out: EventQueue::with_capacity(MAX_EVENTS_PER_BLOCK),
                dry: AudioBuffer::new(channels, max_block),
                latency,
                dry_line: (latency > 0).then(|| DelayLine::new(channels, latency, max_block)),
                warmup: 0,
                was_bypassed: bypass,
                // Just activated, it holds nothing: bypassed from the
                // start, it rests from the start.
                quiet: rest_after,
                rest_after,
                key: AudioBuffer::new(sidechain, max_block),
                bypass_mix: if bypass { 1.0 } else { 0.0 },
                fade_step: 1.0 / (BYPASS_FADE_SECONDS * sample_rate as f32).max(1.0),
                mute_gain: if mute { 0.0 } else { 1.0 },
            }),
        });
        (shared, tx)
    }

    /// Silence the output while the plugin is muted, ramping in and out as
    /// a bypass does.
    fn apply_mute(&self, rt: &mut SlotRt, audio: &mut AudioBuffer) {
        let target = if self.mute.load(Ordering::Relaxed) {
            0.0
        } else {
            1.0
        };
        let start = rt.mute_gain;
        if start == target {
            if target == 0.0 {
                audio.clear();
            }
            return;
        }
        let length = audio.frames() as f32 * rt.fade_step;
        let end = if target > start {
            (start + length).min(1.0)
        } else {
            (start - length).max(0.0)
        };
        for samples in audio.iter_mut() {
            crate::buffer::apply_gain_ramp(samples, start, end);
        }
        rt.mute_gain = end;
    }

    fn meter_output(&self, audio: &AudioBuffer) {
        for (peak, samples) in self.output_peaks.iter().zip(audio.iter()) {
            peak.raise(crate::buffer::peak(samples));
        }
    }

    /// Give the plugin a MIDI message in its next block. Dropped if it has
    /// had more than it can be given in one block already.
    ///
    /// # Safety
    /// Only by the device's thread, while no chain of a block is being
    /// processed (before the chains of a block, or between blocks).
    unsafe fn push_midi(&self, data: [u8; 3]) {
        let rt = &mut *self.rt.get();
        if rt.midi.len() < MAX_MIDI_PER_BLOCK {
            rt.midi.push(Event::midi(0, data));
        }
    }

    /// Take the processor back for deactivation. Fails (returning `None`)
    /// while any graph still references this slot.
    pub fn take_processor(this: &mut Arc<Self>) -> Option<Option<Box<dyn PluginProcessor>>> {
        Arc::get_mut(this).map(|shared| shared.rt.get_mut().processor.take())
    }

    /// The parameter changes the audio thread had not taken yet, once it
    /// has let go of the slot (empty before): for the slot's next
    /// processor, so a restart does not lose them.
    pub fn take_undelivered(this: &mut Arc<Self>) -> Vec<Event> {
        let Some(shared) = Arc::get_mut(this) else {
            return Vec::new();
        };
        let rt = shared.rt.get_mut();
        let mut out = Vec::new();
        while let Ok(event) = rt.params.pop() {
            out.push(event);
        }
        out
    }

    /// # Safety
    /// Must only be called by the thread processing this slot's chain in
    /// `block.graph` (see module documentation), and `key_sources` must be
    /// the slot's own, as checked by [`Graph::validate`].
    unsafe fn process(
        &self,
        audio: &mut AudioBuffer,
        key_sources: &[Vec<MixSource>],
        chain_bypass: bool,
        block: &Block<'_>,
    ) {
        let Block {
            graph,
            hw_in,
            transport,
        } = *block;
        let rt = &mut *self.rt.get();
        let Some(processor) = rt.processor.as_mut() else {
            rt.midi.clear();
            return;
        };
        for (peak, samples) in self.input_peaks.iter().zip(audio.iter()) {
            peak.raise(crate::buffer::peak(samples));
        }

        rt.events_in.clear();
        // What does not fit this block stays queued for the next one: a
        // recall of a thousand parameters lands over a few blocks, whole.
        let limit = MAX_EVENTS_PER_BLOCK.min(processor.max_param_events());
        while rt.events_in.len() < limit {
            match rt.params.pop() {
                Ok(event) => rt.events_in.push(event),
                Err(_) => break,
            }
        }
        // Everything arrives at the start of the block: parameters first,
        // then MIDI in the order it was played.
        rt.events_in.append(&mut rt.midi);

        // The sidechain is mixed like a chain's input, from hardware inputs
        // and from chains that have already been processed in this block.
        // It is mixed even while the plugin is skipped, so the history of a
        // compensated key never has a gap in it.
        let keyed = rt.key.channels() > 0;
        if keyed {
            rt.key.set_frames(audio.frames());
            for ch in 0..rt.key.channels() {
                let dst = rt.key.channel_mut(ch);
                dst.fill(0.0);
                for source in key_sources.get(ch).into_iter().flatten() {
                    graph.mix(dst, source, hw_in);
                }
            }
        }

        // The unprocessed signal, as late as the plugin makes its own.
        if let Some(line) = rt.dry_line.as_mut() {
            line.push(audio);
        }

        let bypass = chain_bypass || self.bypass.load(Ordering::Relaxed);
        let target = if bypass { 1.0 } else { 0.0 };
        // Coming back from a full bypass, a plugin with latency is fed for
        // as long as its latency before it is heard again: until then its
        // output is what it held before it was skipped.
        if bypass {
            rt.warmup = 0;
        } else if rt.was_bypassed && rt.bypass_mix >= 1.0 {
            rt.warmup = rt.latency;
        }
        rt.was_bypassed = bypass;
        let warming = rt.warmup > 0;
        let fading = rt.bypass_mix != target && !warming;

        if !bypass {
            rt.quiet = 0;
        }
        if bypass && !fading {
            // Fully bypassed: what is heard is the dry signal. The plugin is
            // fed silence, not the signal, so its tail (a delay's echoes, a
            // reverb) dies away where nobody hears it, and it comes back
            // empty, the way a pedal switched on hears only what comes
            // after. Once it has been silent long enough it is not
            // processed at all, unless it has parameter changes or MIDI
            // waiting (a snapshot recall must still reach it, and so must
            // the end of a note), or edits made in its own editor, which
            // reach it now rather than as a stale burst when it is engaged.
            let rested = rt.quiet >= rt.rest_after;
            if rested && rt.events_in.is_empty() && !processor.has_waiting_input() {
                if let Some(line) = rt.dry_line.as_ref() {
                    for ch in 0..audio.channels() {
                        line.read(ch, audio.channel_mut(ch), rt.latency);
                    }
                }
                self.apply_mute(rt, audio);
                self.meter_output(audio);
                return;
            }
            match rt.dry_line.as_ref() {
                Some(line) => {
                    rt.dry.set_frames(audio.frames());
                    for ch in 0..audio.channels() {
                        line.read(ch, rt.dry.channel_mut(ch), rt.latency);
                    }
                }
                None => rt.dry.copy_from(audio),
            }
            audio.clear();
            rt.events_out.clear();
            processor.process(&mut ProcessContext {
                audio,
                sidechain: keyed.then_some(&rt.key),
                events_in: &rt.events_in,
                events_out: &mut rt.events_out,
                transport,
            });
            // Garbage (NaN) is not silence: it keeps being fed until it is.
            let quiet = audio.iter().flatten().all(|s| s.abs() < BYPASS_SILENCE);
            rt.quiet = if quiet {
                rt.quiet.saturating_add(audio.frames())
            } else {
                0
            };
            audio.copy_from(&rt.dry);
            self.apply_mute(rt, audio);
            self.meter_output(audio);
            return;
        }

        let keep_dry = bypass || fading || warming;
        if keep_dry {
            match rt.dry_line.as_ref() {
                Some(line) => {
                    rt.dry.set_frames(audio.frames());
                    for ch in 0..audio.channels() {
                        line.read(ch, rt.dry.channel_mut(ch), rt.latency);
                    }
                }
                None => rt.dry.copy_from(audio),
            }
        }

        rt.events_out.clear();
        processor.process(&mut ProcessContext {
            audio,
            sidechain: keyed.then_some(&rt.key),
            events_in: &rt.events_in,
            events_out: &mut rt.events_out,
            transport,
        });

        if warming {
            audio.copy_from(&rt.dry);
            rt.warmup = rt.warmup.saturating_sub(audio.frames());
        } else if keep_dry {
            let start = rt.bypass_mix;
            let step = if target > start {
                rt.fade_step
            } else {
                -rt.fade_step
            };
            let mut end = start;
            for (wet, dry) in audio.iter_mut().zip(rt.dry.iter()) {
                let mut mix = start;
                for (w, d) in wet.iter_mut().zip(dry) {
                    if mix != target {
                        mix = (mix + step).clamp(0.0, 1.0);
                    }
                    *w += (*d - *w) * mix;
                }
                end = mix;
            }
            if audio.channels() == 0 {
                end = target;
            }
            rt.bypass_mix = end;
        }
        self.apply_mute(rt, audio);
        self.meter_output(audio);
    }

    /// The MIDI the plugin sent out in this block.
    ///
    /// # Safety
    /// Only by the device's thread, once every chain of the block is done.
    unsafe fn midi_sent(&self) -> impl Iterator<Item = [u8; 3]> + '_ {
        let rt = &*self.rt.get();
        rt.events_out.iter().filter_map(|event| match event.kind {
            EventKind::Midi(data) => Some(data),
            _ => None,
        })
    }

    /// Pass on what the plugin reported in this block (not the MIDI it
    /// sent, which only the routes take).
    ///
    /// # Safety
    /// Only by the device's thread, once every chain of the block is done.
    unsafe fn send_events(&self, messages: &mut Producer<RtMessage>) {
        let rt = &mut *self.rt.get();
        for event in rt.events_out.iter() {
            if matches!(event.kind, EventKind::Midi(_)) {
                continue;
            }
            // If the control thread is not keeping up these are dropped; they
            // are notifications, not state.
            let _ = messages.push(RtMessage::PluginEvent {
                slot: self.id,
                event: *event,
            });
        }
        rt.events_out.clear();
    }
}

/// Real-time state of one chain, shared by every graph that contains it.
pub(crate) struct ChainShared {
    /// Channels of its output, and of its plugins from the stereo point on.
    pub channels: usize,
    /// Channels of its input: as many, or one for a mono-in chain, whose
    /// plugins before the stereo point work on a one-channel buffer.
    pub input_channels: usize,
    /// Linear gain applied before the first plugin. Written by the control
    /// thread.
    pub input_gain: AtomicF32,
    /// Linear gain applied after the last plugin.
    pub output_gain: AtomicF32,
    pub mute: AtomicBool,
    /// Every plugin of the chain is bypassed, whatever its own setting.
    pub bypass: AtomicBool,
    /// Peak per channel since the control thread last read it.
    pub input_peaks: Vec<AtomicF32>,
    pub output_peaks: Vec<AtomicF32>,
    /// Blocks in which a plugin produced NaN/infinity and the chain was
    /// silenced to protect the PA.
    pub faults: AtomicU32,
    rt: UnsafeCell<ChainRt>,
}

// SAFETY: see the module documentation.
unsafe impl Sync for ChainShared {}

struct ChainRt {
    buffer: AudioBuffer,
    /// A mono-in chain's signal up to its stereo point; empty otherwise.
    mono: AudioBuffer,
    /// Gains reached at the end of the previous block; each block ramps
    /// from these to the current targets.
    input_gain: f32,
    output_gain: f32,
}

impl ChainShared {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        channels: usize,
        input_channels: usize,
        max_block: usize,
        input_gain: f32,
        output_gain: f32,
        mute: bool,
        bypass: bool,
    ) -> Arc<Self> {
        let input_channels = input_channels.clamp(1, channels.max(1));
        let narrow = input_channels < channels;
        Arc::new(Self {
            channels,
            input_channels,
            input_gain: AtomicF32::new(input_gain),
            output_gain: AtomicF32::new(output_gain),
            mute: AtomicBool::new(mute),
            bypass: AtomicBool::new(bypass),
            input_peaks: (0..input_channels).map(|_| AtomicF32::new(0.0)).collect(),
            output_peaks: (0..channels).map(|_| AtomicF32::new(0.0)).collect(),
            faults: AtomicU32::new(0),
            rt: UnsafeCell::new(ChainRt {
                buffer: AudioBuffer::new(channels, max_block),
                mono: AudioBuffer::new(if narrow { input_channels } else { 0 }, max_block),
                input_gain,
                output_gain: if mute { 0.0 } else { output_gain },
            }),
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum MixSourceKind {
    Hardware(usize),
    /// A channel of a chain that sits *earlier* in the graph's order.
    Chain {
        index: usize,
        channel: usize,
    },
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct MixSource {
    pub kind: MixSourceKind,
    pub gain: f32,
    /// Latency compensation: read the source this many samples late, from
    /// its history (an index into [`Graph::histories`]). While a graph is
    /// new, a route whose delay changed crossfades from `from_delay`.
    pub delay: usize,
    pub from_delay: usize,
    pub history: Option<usize>,
}

impl MixSource {
    /// A source read as it is, without compensation.
    pub fn direct(kind: MixSourceKind, gain: f32) -> Self {
        Self {
            kind,
            gain,
            delay: 0,
            from_delay: 0,
            history: None,
        }
    }
}

/// The recent past of one source (a hardware input or a chain's output),
/// for routes that read it late. Shared by successive graphs, so it carries
/// on across edits.
pub(crate) struct History {
    rt: UnsafeCell<DelayLine>,
    channels: usize,
    max_delay: usize,
}

// SAFETY: see the module documentation. `rt` is only touched by the thread
// processing a graph that contains it.
unsafe impl Sync for History {}

impl History {
    pub fn new(channels: usize, max_delay: usize, max_block: usize) -> Arc<Self> {
        let line = DelayLine::new(channels, max_delay, max_block);
        let max_delay = line.max_delay(max_block);
        Arc::new(Self {
            rt: UnsafeCell::new(line),
            channels,
            max_delay,
        })
    }

    /// The longest delay it can be read at.
    pub fn max_delay(&self) -> usize {
        self.max_delay
    }

    pub fn channels(&self) -> usize {
        self.channels
    }
}

/// A MIDI route's state on the audio thread, shared by every graph that has
/// the route, so a note it started is stopped however the route changes.
///
/// `state` is only ever touched by the device's thread, while no chain is
/// being processed: when MIDI is routed before the chains of a block, when
/// a graph is swapped in, and when every note is stopped.
pub(crate) struct MidiRouteShared {
    /// Messages the route has passed on, counted by the audio thread.
    pub passed: AtomicU64,
    state: UnsafeCell<RouteState>,
}

// SAFETY: see above; `passed` is atomic.
unsafe impl Sync for MidiRouteShared {}

impl MidiRouteShared {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            passed: AtomicU64::new(0),
            state: UnsafeCell::new(RouteState::new()),
        })
    }
}

/// A MIDI route as one graph sees it.
pub(crate) struct GraphMidiRoute {
    pub shared: Arc<MidiRouteShared>,
    /// The input port it takes MIDI from; every port when `None`, unless it
    /// takes MIDI from a plugin.
    pub port: Option<u16>,
    /// The plugin it takes MIDI from, where it is in this graph.
    pub from_plugin: Option<(usize, usize)>,
    /// An input it does not take MIDI from although it takes from every
    /// input: the one named like the output it sends to, which would send
    /// its own MIDI round in a loop.
    pub skip_port: Option<u16>,
    pub filter: MidiFilter,
    pub transform: MidiTransform,
    /// Its plugin, or that plugin's chain, is MIDI muted: only what lets
    /// go of notes it started gets through.
    pub muted: bool,
    pub target: RouteTarget,
}

/// A plugin as one graph sees it.
pub(crate) struct GraphSlot {
    pub shared: Arc<SlotShared>,
    /// Sources summed into each sidechain channel. Chain sources sit
    /// *earlier* in the graph's order than the chain this slot is in.
    pub sidechain: Vec<Vec<MixSource>>,
}

pub(crate) struct GraphChain {
    pub shared: Arc<ChainShared>,
    pub slots: Vec<GraphSlot>,
    /// For a mono-in chain: how many of `slots` come before its stereo
    /// point and run on its mono buffer. The signal is copied to every side
    /// before the next one (or after the last).
    pub mono_slots: usize,
    /// Sources summed into each chain input channel.
    pub inputs: Vec<Vec<MixSource>>,
    /// Where its output is kept for compensated routes, if anywhere: an
    /// index into [`Graph::histories`].
    pub history: Option<usize>,
}

/// A compiled, immutable snapshot of the session's signal flow.
pub(crate) struct Graph {
    /// Chains in processing order: a chain only reads from chains before it.
    pub chains: Vec<GraphChain>,
    /// Sources summed into each hardware output channel.
    pub outputs: Vec<Vec<MixSource>>,
    /// Every history a source of this graph is read from.
    pub histories: Vec<Arc<History>>,
    /// Hardware input channels that keep a history, and which.
    pub input_histories: Vec<(usize, usize)>,
    /// How long a change of compensation crossfades, and how far into it
    /// this graph is. Only the device's thread moves `fade_done` on, between
    /// blocks.
    pub fade_len: usize,
    pub fade_done: AtomicUsize,
    /// The order its chains may be processed in, by several threads.
    pub schedule: Schedule,
    /// Where the MIDI from the inputs goes, in the order routes were made.
    pub midi_routes: Vec<GraphMidiRoute>,
    /// MIDI that drives a control (MIDI learn) and so goes to no plugin.
    pub midi_controls: Vec<MidiTrigger>,
}

impl Graph {
    /// Check the invariants `process` relies on for memory safety.
    pub fn validate(&self, hardware_inputs: usize, hardware_outputs: usize, max_block: usize) {
        assert_eq!(self.outputs.len(), hardware_outputs);
        let history_of = |kind: MixSourceKind| -> Option<usize> {
            match kind {
                MixSourceKind::Hardware(ch) => self
                    .input_histories
                    .iter()
                    .find(|(input, _)| *input == ch)
                    .map(|(_, index)| *index),
                MixSourceKind::Chain { index, .. } => self.chains[index].history,
            }
        };
        let check = |source: &MixSource, limit: usize| {
            match source.kind {
                MixSourceKind::Hardware(ch) => assert!(ch < hardware_inputs),
                MixSourceKind::Chain { index, channel } => {
                    assert!(index < limit, "chain reads from a later chain");
                    assert!(channel < self.chains[index].shared.channels);
                }
            }
            match source.history {
                // A late read must come from the history that source writes.
                Some(index) => {
                    assert_eq!(Some(index), history_of(source.kind));
                    let history = &self.histories[index];
                    assert!(source.delay.max(source.from_delay) <= history.max_delay);
                    let channel = match source.kind {
                        MixSourceKind::Hardware(_) => 0,
                        MixSourceKind::Chain { channel, .. } => channel,
                    };
                    assert!(channel < history.channels);
                }
                None => assert!(source.delay == 0 && source.from_delay == 0),
            }
        };
        for (ch, index) in &self.input_histories {
            assert!(*ch < hardware_inputs);
            assert_eq!(self.histories[*index].channels, 1);
        }
        for chain in &self.chains {
            if let Some(index) = chain.history {
                assert_eq!(self.histories[index].channels, chain.shared.channels);
            }
        }
        // A history is written by one source only, once a block.
        let mut writers = vec![0_u8; self.histories.len()];
        for index in self
            .input_histories
            .iter()
            .map(|(_, index)| *index)
            .chain(self.chains.iter().filter_map(|c| c.history))
        {
            writers[index] += 1;
        }
        assert!(writers.iter().all(|w| *w <= 1));
        // Each chain and each plugin is in the graph once, so that the
        // thread processing a chain is the only one touching them.
        let mut cells = std::collections::HashSet::new();
        for chain in &self.chains {
            assert!(cells.insert(Arc::as_ptr(&chain.shared) as usize));
            for slot in &chain.slots {
                assert!(cells.insert(Arc::as_ptr(&slot.shared) as usize));
            }
        }
        assert_eq!(self.schedule.len(), self.chains.len());
        for (index, chain) in self.chains.iter().enumerate() {
            let shared = &chain.shared;
            assert_eq!(chain.inputs.len(), shared.input_channels);
            // SAFETY: the graph has not been handed to the audio thread yet
            // and chain buffers are only resized at construction.
            let rt = unsafe { &*shared.rt.get() };
            assert!(rt.buffer.capacity() >= max_block);
            let narrow = shared.input_channels < shared.channels;
            if narrow {
                assert_eq!(rt.mono.channels(), shared.input_channels);
                assert!(rt.mono.capacity() >= max_block);
            }
            // Each plugin works on the buffer of its part of the chain.
            assert!(chain.mono_slots <= chain.slots.len());
            for (position, slot) in chain.slots.iter().enumerate() {
                let width = if narrow && position < chain.mono_slots {
                    shared.input_channels
                } else {
                    shared.channels
                };
                assert_eq!(slot.shared.input_peaks.len(), width);
            }
            chain.inputs.iter().flatten().for_each(|s| check(s, index));
            for slot in &chain.slots {
                assert!(slot.sidechain.len() <= slot.shared.sidechain);
                slot.sidechain
                    .iter()
                    .flatten()
                    .for_each(|s| check(s, index));
            }
        }
        self.outputs
            .iter()
            .flatten()
            .for_each(|s| check(s, self.chains.len()));
        // A route plays a plugin of this graph, and each route's state is
        // in it once.
        let mut routes = std::collections::HashSet::new();
        for route in &self.midi_routes {
            if let RouteTarget::Plugin { id, chain, slot } = route.target {
                assert_eq!(self.chains[chain].slots[slot].shared.id, id);
            }
            assert!(routes.insert(Arc::as_ptr(&route.shared) as usize));
        }
    }

    /// Hand a message to where a route sends it: a plugin's next block, or
    /// the queue to the output ports (dropped if that is full).
    ///
    /// # Safety
    /// As [`SlotShared::push_midi`].
    unsafe fn deliver(&self, target: RouteTarget, out: &mut Producer<MidiPacket>, data: [u8; 3]) {
        match target {
            RouteTarget::Plugin { chain, slot, .. } => {
                self.chains[chain].slots[slot].shared.push_midi(data)
            }
            RouteTarget::Port(port) => {
                let _ = out.push(MidiPacket { port, data });
            }
        }
    }

    /// Run the MIDI that arrived since the last block through the routes,
    /// into the plugins they play.
    ///
    /// # Safety
    /// Only by the device's thread, before the chains of a block.
    unsafe fn route_midi(&self, packets: &[MidiPacket], out: &mut Producer<MidiPacket>) {
        if self.midi_routes.is_empty() {
            return;
        }
        for packet in packets {
            if self.drives_a_control(packet.data) {
                continue;
            }
            for route in &self.midi_routes {
                if route.from_plugin.is_some()
                    || route.port.is_some_and(|port| port != packet.port)
                    || route.skip_port == Some(packet.port)
                {
                    continue;
                }
                let state = &mut *route.shared.state.get();
                let mut passed = 0;
                let send = |data| {
                    self.deliver(route.target, out, data);
                    passed += 1;
                };
                if route.muted {
                    state.process_muted(&route.transform, packet.data, send);
                } else {
                    state.process(&route.filter, &route.transform, packet.data, send);
                }
                if passed > 0 {
                    route.shared.passed.fetch_add(passed, Ordering::Relaxed);
                }
            }
        }
    }

    /// Run what plugins sent out in this block through the routes that take
    /// MIDI from them. It reaches the plugins it goes to in their next
    /// block.
    ///
    /// # Safety
    /// Only by the device's thread, once every chain of the block is done.
    unsafe fn route_plugin_midi(&self, out: &mut Producer<MidiPacket>) {
        for route in &self.midi_routes {
            let Some((chain, slot)) = route.from_plugin else {
                continue;
            };
            let from = &self.chains[chain].slots[slot].shared;
            let state = &mut *route.shared.state.get();
            let mut passed = 0;
            for data in from.midi_sent() {
                let send = |msg| {
                    self.deliver(route.target, out, msg);
                    passed += 1;
                };
                if route.muted {
                    state.process_muted(&route.transform, data, send);
                } else {
                    state.process(&route.filter, &route.transform, data, send);
                }
            }
            if passed > 0 {
                route.shared.passed.fetch_add(passed, Ordering::Relaxed);
            }
        }
    }

    /// Whether a message is one MIDI learn assigned to a control. A note
    /// off never is: it only stops what a route started, and a note that
    /// drives a control started nothing.
    fn drives_a_control(&self, data: [u8; 3]) -> bool {
        if self.midi_controls.is_empty() {
            return false;
        }
        let Some(message) = MidiMessage::parse(&data[..message_len(data[0])]) else {
            return false;
        };
        if matches!(message, MidiMessage::NoteOff { .. }) {
            return false;
        }
        self.midi_controls
            .iter()
            .any(|trigger| trigger.matches(&message).is_some())
    }

    fn slot_by_id(&self, id: SlotId) -> Option<&SlotShared> {
        self.chains
            .iter()
            .flat_map(|c| &c.slots)
            .map(|s| &*s.shared)
            .find(|s| s.id == id)
    }

    /// Stop, through this graph, what the routes of `old` left sounding
    /// that this graph no longer plays the same way: routes removed,
    /// switched off, or sent to another plugin.
    ///
    /// # Safety
    /// Only by the device's thread, between blocks.
    unsafe fn release_routes_left(&self, old: &Graph, out: &mut Producer<MidiPacket>) {
        for route in &old.midi_routes {
            let kept = self.midi_routes.iter().any(|r| {
                Arc::ptr_eq(&r.shared, &route.shared) && r.target.same_place(&route.target)
            });
            let state = &mut *route.shared.state.get();
            if kept || !state.holding() {
                continue;
            }
            match route.target {
                RouteTarget::Plugin { id, .. } => {
                    let slot = self.slot_by_id(id);
                    state.release_all(|msg| {
                        if let Some(slot) = slot {
                            slot.push_midi(msg);
                        }
                    });
                }
                RouteTarget::Port(port) => state.release_all(|data| {
                    let _ = out.push(MidiPacket { port, data });
                }),
            }
        }
    }

    /// Stop every note: the routes let go of what they started, and every
    /// plugin they play is told to stop all notes on every channel.
    ///
    /// # Safety
    /// Only by the device's thread, between blocks.
    unsafe fn stop_notes(&self, out: &mut Producer<MidiPacket>) {
        for (index, route) in self.midi_routes.iter().enumerate() {
            (*route.shared.state.get()).release_all(|msg| self.deliver(route.target, out, msg));
            if self.midi_routes[..index]
                .iter()
                .any(|other| other.target.same_place(&route.target))
            {
                continue;
            }
            for channel in 0..16 {
                self.deliver(route.target, out, [0xB0 | channel, 64, 0]);
                self.deliver(route.target, out, [0xB0 | channel, 123, 0]);
            }
        }
    }

    /// Process one block, with the help of `helpers` if there are any and
    /// some chains can be processed at the same time. Returns the kind of
    /// core the work ran on, if `probe` can tell.
    ///
    /// # Safety
    /// Only the device's thread may call this, and no other graph sharing
    /// cells with this one may be processed concurrently.
    #[allow(clippy::too_many_arguments)]
    unsafe fn process(
        &self,
        hw_in: &AudioBuffer,
        hw_out: &mut AudioBuffer,
        midi: (&[MidiPacket], &mut Producer<MidiPacket>),
        transport: &Transport,
        messages: &mut Producer<RtMessage>,
        helpers: Option<&Helpers>,
        probe: Option<CoreProbe>,
    ) -> Option<CoreKind> {
        let frames = hw_out.frames();

        let (midi_in, midi_out) = midi;
        self.route_midi(midi_in, midi_out);

        for (ch, index) in &self.input_histories {
            (*self.histories[*index].rt.get()).push_channel(hw_in.channel(*ch));
        }

        // More threads than chains that can be processed at once would only
        // wait.
        let wake = helpers.map_or(0, |h| {
            h.count().min(self.schedule.width().saturating_sub(1))
        });
        let mut seen = CoresSeen::default();
        match helpers {
            Some(helpers) if wake > 0 => {
                self.schedule.reset();
                helpers.open(
                    Job {
                        graph: self,
                        hw_in,
                        transport,
                        probe,
                    },
                    wake,
                );
                seen = self.help(hw_in, transport, probe);
                while !self.schedule.all_done() {
                    std::hint::spin_loop();
                }
                seen = seen.merge(helpers.close());
            }
            _ => {
                for chain in &self.chains {
                    self.process_chain(chain, hw_in, transport);
                }
                seen.note(probe);
            }
        }

        for (ch, sources) in self.outputs.iter().enumerate() {
            let dst = hw_out.channel_mut(ch);
            dst.fill(0.0);
            for source in sources {
                self.mix(dst, source, hw_in);
            }
        }

        self.route_plugin_midi(midi_out);
        for chain in &self.chains {
            for slot in &chain.slots {
                slot.shared.send_events(messages);
            }
        }

        // Every crossfade of compensation in this graph moves on together.
        let done = self.fade_done.load(Ordering::Relaxed);
        if done < self.fade_len {
            self.fade_done.store(done + frames, Ordering::Relaxed);
        }
        seen.kind()
    }

    /// Claim and process chains of the open block until all are claimed.
    ///
    /// # Safety
    /// The block must be open: the schedule reset, hardware input histories
    /// written, and the caller the device's thread or a helper inside it.
    pub(crate) unsafe fn help(
        &self,
        hw_in: &AudioBuffer,
        transport: &Transport,
        probe: Option<CoreProbe>,
    ) -> CoresSeen {
        self.schedule.work(probe, |index| {
            self.process_chain(&self.chains[index], hw_in, transport)
        })
    }

    /// # Safety
    /// The caller must be the only thread processing `chain` in this block,
    /// and every chain it reads from must be done.
    unsafe fn process_chain(&self, chain: &GraphChain, hw_in: &AudioBuffer, transport: &Transport) {
        let frames = hw_in.frames();
        let shared = &*chain.shared;
        let rt = &mut *shared.rt.get();
        rt.buffer.set_frames(frames);
        // A mono-in chain is one channel wide up to its stereo point.
        let narrow = shared.input_channels < shared.channels;
        if narrow {
            rt.mono.set_frames(frames);
        }

        // The input gain comes before the meter: the meter shows what the
        // first plugin is given.
        let input_from = rt.input_gain;
        let input_to = shared.input_gain.get();
        rt.input_gain = input_to;
        let input = if narrow { &mut rt.mono } else { &mut rt.buffer };
        for (ch, sources) in chain.inputs.iter().enumerate() {
            let dst = input.channel_mut(ch);
            dst.fill(0.0);
            for source in sources {
                self.mix(dst, source, hw_in);
            }
            apply_gain_ramp(dst, input_from, input_to);
            shared.input_peaks[ch].raise(crate::buffer::peak(dst));
        }

        // A chain bypass bypasses each plugin the way its own bypass would,
        // crossfade included, and leaves its own setting alone.
        let chain_bypass = shared.bypass.load(Ordering::Relaxed);
        let block = Block {
            graph: self,
            hw_in,
            transport,
        };
        let mut widened = !narrow;
        for (position, slot) in chain.slots.iter().enumerate() {
            if !widened && position >= chain.mono_slots {
                widen(&rt.mono, &mut rt.buffer);
                widened = true;
            }
            let buffer = if widened {
                &mut rt.buffer
            } else {
                &mut rt.mono
            };
            slot.shared
                .process(buffer, &slot.sidechain, chain_bypass, &block);
        }
        if !widened {
            widen(&rt.mono, &mut rt.buffer);
        }

        let target = if shared.mute.load(Ordering::Relaxed) {
            0.0
        } else {
            shared.output_gain.get()
        };
        let from = rt.output_gain;
        rt.output_gain = target;

        let mut fault = false;
        for (ch, samples) in rt.buffer.iter_mut().enumerate() {
            apply_gain_ramp(samples, from, target);
            let mut peak = 0.0_f32;
            for s in samples.iter() {
                let a = s.abs();
                if a > peak {
                    peak = a;
                }
                fault |= !a.is_finite();
            }
            if !fault {
                shared.output_peaks[ch].raise(peak);
            }
        }
        if fault {
            // A plugin produced NaN or infinity. Never pass that on.
            rt.buffer.clear();
            shared.faults.fetch_add(1, Ordering::Relaxed);
        }
        if let Some(index) = chain.history {
            (*self.histories[index].rt.get()).push(&rt.buffer);
        }
    }

    /// # Safety
    /// Same contract as [`process`](Self::process); additionally a
    /// `MixSourceKind::Chain` source must not refer to the chain whose buffer
    /// `dst` belongs to (guaranteed by [`validate`](Self::validate)).
    #[inline]
    unsafe fn mix(&self, dst: &mut [f32], source: &MixSource, hw_in: &AudioBuffer) {
        if let Some(index) = source.history {
            // Compensated: read the source's history, as late as asked. The
            // source has written this block to it already: hardware inputs
            // at the start of the block, chains as soon as they are done.
            let history = &*self.histories[index].rt.get();
            let channel = match source.kind {
                MixSourceKind::Hardware(_) => 0,
                MixSourceKind::Chain { channel, .. } => channel,
            };
            let done = self.fade_done.load(Ordering::Relaxed);
            if source.from_delay != source.delay && done < self.fade_len {
                history.add_crossfaded(
                    channel,
                    dst,
                    source.from_delay,
                    source.delay,
                    source.gain,
                    done,
                    self.fade_len,
                );
            } else {
                history.add_scaled(channel, dst, source.delay, source.gain);
            }
            return;
        }
        match source.kind {
            MixSourceKind::Hardware(ch) => add_scaled(dst, hw_in.channel(ch), source.gain),
            MixSourceKind::Chain { index, channel } => {
                let other = &*self.chains[index].shared.rt.get();
                add_scaled(dst, other.buffer.channel(channel), source.gain);
            }
        }
    }
}

/// The stereo point of a mono-in chain: the mono signal on every side.
fn widen(mono: &AudioBuffer, wide: &mut AudioBuffer) {
    for ch in 0..wide.channels() {
        wide.channel_mut(ch).copy_from_slice(mono.channel(0));
    }
}

/// Control → audio messages.
pub(crate) enum RtCommand {
    SwapGraph(Box<Graph>),
    /// Stop every note the MIDI routes are playing.
    StopNotes,
}

/// Audio → control messages.
pub(crate) enum RtMessage {
    /// A replaced graph, returned so it is dropped off the audio thread.
    GraphRetired(Box<Graph>),
    PluginEvent {
        slot: SlotId,
        event: Event,
    },
}

/// Time constant of the smoothed load and processing-time figures.
const SMOOTHING_SECONDS: f64 = 0.25;

/// Counters shared between the engine, the audio thread and the UI.
#[derive(Debug)]
pub struct EngineShared {
    pub(crate) tempo_bpm: AtomicF64,
    /// Smoothed fraction of the available time spent processing (0..1+).
    pub(crate) load: AtomicF32,
    /// Worst block since the control thread last read it.
    pub(crate) load_peak: AtomicF32,
    /// Smoothed time spent processing one block, in seconds.
    pub(crate) block_time: AtomicF32,
    /// Slowest block since the control thread last read it, in seconds.
    pub(crate) block_time_peak: AtomicF32,
    /// How much audio the latest block held, in seconds: the time there was
    /// to process it.
    pub(crate) block_budget: AtomicF32,
    pub(crate) sample_pos: AtomicU64,
    /// The transport: playing or not, where it is (in quarter notes,
    /// written by the audio thread), a position to jump to (NaN: none),
    /// the time signature (numerator << 16 | denominator), and how far
    /// ahead plugins are told it is (a MIDI clock offset), in quarter notes.
    pub(crate) playing: AtomicBool,
    pub(crate) beats: AtomicF64,
    pub(crate) seek: AtomicF64,
    pub(crate) time_sig: AtomicU32,
    pub(crate) beat_offset: AtomicF64,
    /// True while an [`RtProcessor`] created by the engine is alive.
    pub(crate) rt_alive: AtomicBool,
    /// Threads processing audio: the device's own and its helpers.
    pub(crate) threads: AtomicUsize,
}

impl Default for EngineShared {
    fn default() -> Self {
        Self {
            tempo_bpm: AtomicF64::new(120.0),
            load: AtomicF32::new(0.0),
            load_peak: AtomicF32::new(0.0),
            block_time: AtomicF32::new(0.0),
            block_time_peak: AtomicF32::new(0.0),
            block_budget: AtomicF32::new(0.0),
            sample_pos: AtomicU64::new(0),
            playing: AtomicBool::new(false),
            beats: AtomicF64::new(0.0),
            seek: AtomicF64::new(f64::NAN),
            time_sig: AtomicU32::new((4 << 16) | 4),
            beat_offset: AtomicF64::new(0.0),
            rt_alive: AtomicBool::new(false),
            threads: AtomicUsize::new(1),
        }
    }
}

/// Hardware configuration the engine is running with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioConfig {
    pub sample_rate: f64,
    /// Largest block the engine processes at once. Device callbacks larger
    /// than this are split.
    pub max_block: usize,
    pub inputs: usize,
    pub outputs: usize,
}

/// The audio-thread half of the engine. Create it with
/// [`Engine::start`](crate::engine::Engine::start), move it into the audio
/// callback and call one of the `process_*` methods for every block.
pub struct RtProcessor {
    /// Threads that process chains alongside this one. Declared first so
    /// they stop before anything they might have touched is dropped.
    helpers: Option<Helpers>,
    /// Says which kind of core a thread is on, where the platform can.
    core_probe: Option<CoreProbe>,
    graph: Box<Graph>,
    /// A replaced graph that could not be sent back yet.
    retiring: Option<Box<Graph>>,
    commands: Consumer<RtCommand>,
    messages: Producer<RtMessage>,
    /// MIDI from the input ports, and what arrived for the current block.
    midi_in: Consumer<MidiPacket>,
    midi: Vec<MidiPacket>,
    /// MIDI the routes send to the output ports.
    midi_out: Producer<MidiPacket>,
    hw_in: AudioBuffer,
    hw_out: AudioBuffer,
    shared: Arc<EngineShared>,
    config: AudioConfig,
    transport: Transport,
    /// Where the transport is, in quarter notes from zero.
    beats: f64,
    /// Folds block timings into the load timeline.
    load: LoadMeter,
    /// Declared last so it is dropped last: by the time the engine sees the
    /// processor as gone, the graph above has already been released.
    _alive: AliveGuard,
}

/// Clears [`EngineShared::rt_alive`] when the processor has been torn down.
struct AliveGuard(Arc<EngineShared>);

impl Drop for AliveGuard {
    fn drop(&mut self) {
        self.0.rt_alive.store(false, Ordering::Release);
    }
}

impl RtProcessor {
    pub(crate) fn new(
        graph: Box<Graph>,
        commands: Consumer<RtCommand>,
        messages: Producer<RtMessage>,
        (midi_in, midi_out): (Consumer<MidiPacket>, Producer<MidiPacket>),
        load_samples: Producer<LoadSample>,
        shared: Arc<EngineShared>,
        config: AudioConfig,
    ) -> Self {
        shared.rt_alive.store(true, Ordering::Release);
        shared.threads.store(1, Ordering::Relaxed);
        Self {
            helpers: None,
            core_probe: None,
            graph,
            retiring: None,
            commands,
            messages,
            midi_in,
            midi: Vec::with_capacity(MIDI_QUEUE_CAPACITY),
            midi_out,
            hw_in: AudioBuffer::new(config.inputs, config.max_block),
            hw_out: AudioBuffer::new(config.outputs, config.max_block),
            _alive: AliveGuard(shared.clone()),
            shared,
            config,
            transport: Transport {
                sample_rate: config.sample_rate,
                ..Transport::default()
            },
            beats: 0.0,
            load: LoadMeter::new(load_samples),
        }
    }

    pub fn config(&self) -> &AudioConfig {
        &self.config
    }

    /// Bring the transport plugins are given up to date with the control
    /// thread: tempo, playing, a jump, the time signature.
    fn update_transport(&mut self) {
        let shared = &self.shared;
        let transport = &mut self.transport;
        transport.tempo_bpm = shared.tempo_bpm.get();
        transport.playing = shared.playing.load(Ordering::Relaxed);
        // Taken in one step: a jump asked for meanwhile is not lost.
        let seek = shared.seek.swap(f64::NAN);
        if !seek.is_nan() {
            self.beats = seek.max(0.0);
            transport.song_samples =
                (self.beats * 60.0 / transport.tempo_bpm * self.config.sample_rate) as u64;
        }
        let sig = shared.time_sig.load(Ordering::Relaxed);
        transport.time_sig_num = (sig >> 16) as u16;
        transport.time_sig_den = (sig & 0xFFFF) as u16;
        let beats = self.beats + shared.beat_offset.get();
        let bar = Transport::bar_length(transport.time_sig_num, transport.time_sig_den);
        transport.beats = beats;
        transport.bar_start = (beats / bar).floor() * bar;
    }

    /// Process chains that do not feed each other at the same time, on
    /// `count` helper threads besides the one calling `process_*` (at most
    /// [`MAX_HELPERS`](crate::parallel::MAX_HELPERS); 0 processes every
    /// chain on the calling thread). `setup` prepares each helper before it
    /// starts. Call it before the processor is moved to the audio thread.
    pub fn start_helpers(&mut self, count: usize, setup: Option<HelperSetup>) {
        self.helpers = None;
        if count > 0 {
            self.helpers = Some(Helpers::start(count, setup));
        }
        self.shared
            .threads
            .store(1 + self.helpers(), Ordering::Relaxed);
    }

    /// Helper threads running.
    pub fn helpers(&self) -> usize {
        self.helpers.as_ref().map_or(0, Helpers::count)
    }

    /// Record which kind of core every block ran on, as `probe` tells. It
    /// is called on the audio threads, so it must not block or allocate.
    pub fn set_core_probe(&mut self, probe: Option<CoreProbe>) {
        self.core_probe = probe;
    }

    /// Begin a block of `frames` (≤ `max_block`) and return the hardware
    /// input buffer for the caller to fill.
    #[inline]
    pub fn begin_block(&mut self, frames: usize) -> &mut AudioBuffer {
        self.hw_in.set_frames(frames);
        self.hw_out.set_frames(frames);
        &mut self.hw_in
    }

    /// Process the block started with [`begin_block`](Self::begin_block).
    /// The result is available from [`output`](Self::output).
    pub fn process_block(&mut self) {
        let _no_denormals = NoDenormals::enter();
        let started = Instant::now();
        let frames = self.hw_out.frames();

        self.apply_commands();

        // The MIDI played since the last block.
        self.midi.clear();
        while self.midi.len() < MIDI_QUEUE_CAPACITY {
            match self.midi_in.pop() {
                Ok(packet) => self.midi.push(packet),
                Err(_) => break,
            }
        }

        self.update_transport();
        // SAFETY: this processor is the unique owner of `graph`, and
        // `&mut self` guarantees a single processing thread.
        let core = unsafe {
            self.graph.process(
                &self.hw_in,
                &mut self.hw_out,
                (&self.midi, &mut self.midi_out),
                &self.transport,
                &mut self.messages,
                self.helpers.as_ref(),
                self.core_probe,
            )
        };
        self.transport.sample_pos += frames as u64;
        self.shared
            .sample_pos
            .store(self.transport.sample_pos, Ordering::Relaxed);
        if self.transport.playing {
            self.transport.song_samples = self.transport.song_samples.saturating_add(frames as u64);
            self.beats += frames as f64 * self.transport.tempo_bpm / 60.0 / self.config.sample_rate;
        }
        self.shared.beats.set(self.beats);

        if frames > 0 {
            let budget = frames as f64 / self.config.sample_rate;
            let elapsed = started.elapsed();
            let busy = elapsed.as_secs_f64();
            let load = (busy / budget) as f32;
            // Smooth over a stretch of time rather than a number of blocks,
            // so the figures settle the same way at any buffer size.
            let weight = (budget / SMOOTHING_SECONDS).min(1.0) as f32;
            let shared = &self.shared;
            let smoothed = shared.load.get();
            shared.load.set(smoothed + (load - smoothed) * weight);
            shared.load_peak.raise(load);
            let smoothed = shared.block_time.get();
            shared
                .block_time
                .set(smoothed + (busy as f32 - smoothed) * weight);
            shared.block_time_peak.raise(busy as f32);
            shared.block_budget.set(budget as f32);
            self.load.record(busy, budget, started + elapsed, core);
        }
    }

    /// Hardware output of the last processed block.
    #[inline]
    pub fn output(&self) -> &AudioBuffer {
        &self.hw_out
    }

    fn apply_commands(&mut self) {
        if let Some(old) = self.retiring.take() {
            self.retire(old);
        }
        // Only take a new graph once the previous one is on its way back, so
        // that at most one retired graph is ever parked here.
        while self.retiring.is_none() {
            match self.commands.pop() {
                Ok(RtCommand::SwapGraph(graph)) => {
                    let old = std::mem::replace(&mut self.graph, graph);
                    // SAFETY: between blocks, on the device's thread.
                    unsafe { self.graph.release_routes_left(&old, &mut self.midi_out) };
                    self.retire(old);
                }
                // SAFETY: between blocks, on the device's thread.
                Ok(RtCommand::StopNotes) => unsafe { self.graph.stop_notes(&mut self.midi_out) },
                Err(_) => break,
            }
        }
    }

    fn retire(&mut self, graph: Box<Graph>) {
        if let Err(PushError::Full(RtMessage::GraphRetired(graph))) =
            self.messages.push(RtMessage::GraphRetired(graph))
        {
            self.retiring = Some(graph);
        }
    }

    /// Process interleaved device buffers of any length, splitting into
    /// engine blocks as needed.
    ///
    /// `input` holds `in_channels` interleaved channels and `output`
    /// `out_channels`; device channels beyond what the engine was configured
    /// for are ignored (inputs) or silenced (outputs). The number of frames
    /// is taken from `output`, or from `input` if there are no outputs.
    pub fn process_interleaved(
        &mut self,
        input: &[f32],
        in_channels: usize,
        output: &mut [f32],
        out_channels: usize,
    ) {
        let in_frames = input.len().checked_div(in_channels).unwrap_or(0);
        let total = output.len().checked_div(out_channels).unwrap_or(in_frames);
        let max_block = self.config.max_block.max(1);
        let mut done = 0;
        while done < total {
            let frames = (total - done).min(max_block);
            let hw_in = self.begin_block(frames);
            let usable = hw_in.channels().min(in_channels);
            for ch in 0..hw_in.channels() {
                let dst = hw_in.channel_mut(ch);
                if ch < usable {
                    for (i, d) in dst.iter_mut().enumerate() {
                        let frame = done + i;
                        *d = if frame < in_frames {
                            input[frame * in_channels + ch]
                        } else {
                            0.0
                        };
                    }
                } else {
                    dst.fill(0.0);
                }
            }

            self.process_block();

            let engine_out = self.hw_out.channels();
            for ch in 0..out_channels {
                if ch < engine_out {
                    let src = self.hw_out.channel(ch);
                    for (i, s) in src.iter().enumerate() {
                        output[(done + i) * out_channels + ch] = *s;
                    }
                } else {
                    for i in 0..frames {
                        output[(done + i) * out_channels + ch] = 0.0;
                    }
                }
            }
            done += frames;
        }
    }

    /// Process planar buffers of any length. Mostly useful for tests and
    /// offline rendering.
    pub fn process_planar(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]]) {
        let total = outputs
            .first()
            .map(|o| o.len())
            .or_else(|| inputs.first().map(|i| i.len()))
            .unwrap_or(0);
        let max_block = self.config.max_block.max(1);
        let mut done = 0;
        while done < total {
            let frames = (total - done).min(max_block);
            let hw_in = self.begin_block(frames);
            for ch in 0..hw_in.channels() {
                let dst = hw_in.channel_mut(ch);
                match inputs.get(ch) {
                    Some(src) if src.len() >= done + frames => {
                        dst.copy_from_slice(&src[done..done + frames])
                    }
                    _ => dst.fill(0.0),
                }
            }
            self.process_block();
            for (ch, out) in outputs.iter_mut().enumerate() {
                let dst = &mut out[done..done + frames];
                if ch < self.hw_out.channels() {
                    dst.copy_from_slice(self.hw_out.channel(ch));
                } else {
                    dst.fill(0.0);
                }
            }
            done += frames;
        }
    }
}
