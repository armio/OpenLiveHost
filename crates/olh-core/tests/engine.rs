//! End-to-end tests of the engine: a control thread and an audio "thread"
//! (driven by hand here) exchanging graphs, parameters and events.

use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use olh_core::builtin::{self, ducker, gain, BuiltinLoader};
use olh_core::engine::{
    Engine, EngineError, EngineEvent, HardwarePatch, SidechainPatch, SidechainSource,
};
use olh_core::layout::Shape;
use olh_core::midi::{ControlTarget, MidiTrigger};
use olh_core::plugin::{
    ActivateConfig, EventKind, ParamInfo, PluginDescriptor, PluginError, PluginEvent, PluginFormat,
    PluginInstance, PluginLoader, PluginProcessor, ProcessContext,
};
use olh_core::session::{Dest, RecallMode, Route, Session, Source};
use olh_core::util::db_to_gain;
use olh_core::{AudioConfig, ChainId, RtProcessor, Widths};

const BLOCK: usize = 64;

fn config(inputs: usize, outputs: usize) -> AudioConfig {
    AudioConfig {
        sample_rate: 48_000.0,
        max_block: BLOCK,
        inputs,
        outputs,
    }
}

/// Shared observation points of the probe plugin.
#[derive(Default)]
struct Probe {
    /// Latency the next probe reports; 0 means the default of 32.
    latency: AtomicUsize,
    activations: AtomicUsize,
    deactivations: AtomicUsize,
    dropped: AtomicUsize,
    processed_blocks: AtomicUsize,
    last_channels: AtomicUsize,
    emit_nan: AtomicBool,
    request_restart: AtomicBool,
    fail_activation: AtomicBool,
    /// Last value received for parameter 0, in 1/1000.
    last_param: AtomicUsize,
    /// Microseconds of work the processor does in every block.
    work_micros: AtomicUsize,
    /// Sidechain channels the plugin says it has.
    sidechain_inputs: AtomicUsize,
    /// Sidechain channels it was last activated with.
    last_sidechain: AtomicUsize,
    /// Peak of each of the first two sidechain channels in the last block,
    /// in 1/1000; `usize::MAX` when the block came without a sidechain.
    key_peaks: [AtomicUsize; 2],
    /// While set, every block is traced: which thread processed it, from
    /// when until when.
    trace: AtomicBool,
    traces: Mutex<Vec<(std::thread::ThreadId, Instant, Instant)>>,
    /// The widths the next probe says it can run at; `None`: it does not say.
    widths: Mutex<Option<Widths>>,
    /// Every activation of a shape plugin: its name, channels in and out.
    shapes: Mutex<Vec<(String, usize, usize)>>,
}

struct ProbeInstance {
    descriptor: PluginDescriptor,
    probe: Arc<Probe>,
    value: f64,
}

struct ProbeProcessor {
    probe: Arc<Probe>,
}

impl PluginInstance for ProbeInstance {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }

    fn activate(
        &mut self,
        config: &ActivateConfig,
    ) -> Result<Box<dyn PluginProcessor>, PluginError> {
        if self.probe.fail_activation.load(Ordering::SeqCst) {
            return Err(PluginError::failed("probe refuses to activate"));
        }
        // Like every adapter, it refuses a width it said it cannot run at.
        if let Some(widths) = *self.probe.widths.lock().unwrap() {
            assert!(
                widths.contains(config.channels),
                "activated at {} channels, which it said it cannot take",
                config.channels
            );
        }
        self.probe.activations.fetch_add(1, Ordering::SeqCst);
        self.probe
            .last_channels
            .store(config.channels, Ordering::SeqCst);
        self.probe
            .last_sidechain
            .store(config.sidechain_channels, Ordering::SeqCst);
        Ok(Box::new(ProbeProcessor {
            probe: self.probe.clone(),
        }))
    }

    fn channel_widths(&mut self) -> Option<Widths> {
        *self.probe.widths.lock().unwrap()
    }

    fn deactivate(&mut self, processor: Box<dyn PluginProcessor>) {
        // Adapters rely on getting their own processor type back.
        let any: Box<dyn Any + Send> = processor.into_any();
        assert!(any.downcast::<ProbeProcessor>().is_ok());
        self.probe.deactivations.fetch_add(1, Ordering::SeqCst);
    }

    fn latency_samples(&mut self) -> u32 {
        match self.probe.latency.load(Ordering::SeqCst) {
            0 => 32,
            samples => samples as u32,
        }
    }

    fn sidechain_channels(&mut self, _channels: usize) -> usize {
        self.probe.sidechain_inputs.load(Ordering::SeqCst)
    }

    fn params(&mut self) -> Vec<ParamInfo> {
        vec![ParamInfo::new(0, "Value")]
    }

    fn param_value(&mut self, id: u32) -> Option<f64> {
        (id == 0).then_some(self.value)
    }

    fn param_text(&mut self, _id: u32, value: f64) -> String {
        format!("{value:.3}")
    }

    fn param_changed_by_host(&mut self, id: u32, value: f64) {
        if id == 0 {
            self.value = value;
        }
    }

    fn save_state(&mut self) -> Result<Vec<u8>, PluginError> {
        Ok(self.value.to_le_bytes().to_vec())
    }

    fn load_state(&mut self, data: &[u8]) -> Result<(), PluginError> {
        let bytes: [u8; 8] = data
            .try_into()
            .map_err(|_| PluginError::State("bad length".into()))?;
        self.value = f64::from_le_bytes(bytes);
        Ok(())
    }

    fn idle(&mut self, events: &mut Vec<PluginEvent>) {
        if self.probe.request_restart.swap(false, Ordering::SeqCst) {
            events.push(PluginEvent::RestartRequested);
        }
    }
}

impl Drop for ProbeInstance {
    fn drop(&mut self) {
        self.probe.dropped.fetch_add(1, Ordering::SeqCst);
    }
}

impl PluginProcessor for ProbeProcessor {
    fn process(&mut self, ctx: &mut ProcessContext<'_>) {
        let started = Instant::now();
        self.probe.processed_blocks.fetch_add(1, Ordering::SeqCst);
        for (ch, seen) in self.probe.key_peaks.iter().enumerate() {
            let peak = match ctx.sidechain {
                Some(key) if ch < key.channels() => {
                    assert_eq!(key.frames(), ctx.audio.frames());
                    let peak = key.channel(ch).iter().fold(0.0_f32, |m, s| m.max(s.abs()));
                    (peak * 1000.0).round() as usize
                }
                Some(_) => 0,
                None => usize::MAX,
            };
            seen.store(peak, Ordering::SeqCst);
        }
        for event in ctx.events_in {
            if let EventKind::Param { id: 0, value } = event.kind {
                self.probe
                    .last_param
                    .store((value * 1000.0).round() as usize, Ordering::SeqCst);
            }
        }
        if self.probe.emit_nan.load(Ordering::SeqCst) {
            for ch in ctx.audio.iter_mut() {
                ch.fill(f32::NAN);
            }
        }
        let work = self.probe.work_micros.load(Ordering::SeqCst) as u64;
        if work > 0 {
            let until = Instant::now() + Duration::from_micros(work);
            while Instant::now() < until {
                std::hint::spin_loop();
            }
        }
        if self.probe.trace.load(Ordering::SeqCst) {
            self.probe.traces.lock().unwrap().push((
                std::thread::current().id(),
                started,
                Instant::now(),
            ));
        }
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any + Send> {
        self
    }
}

fn probe_descriptor() -> PluginDescriptor {
    PluginDescriptor {
        format: PluginFormat::Clap,
        id: "test.probe".into(),
        name: "Probe".into(),
        vendor: String::new(),
        version: String::new(),
        category: String::new(),
        path: Default::default(),
        is_instrument: false,
        widths: None,
        widens: None,
    }
}

/// A plugin that delays its input by exactly the latency it reports, the
/// way a look-ahead or linear-phase plugin does. Its id says how far:
/// `test.lag.16`.
struct LagInstance {
    descriptor: PluginDescriptor,
    lag: usize,
}

struct LagProcessor {
    lag: usize,
    /// One ring per channel, `lag` long.
    rings: Vec<Vec<f32>>,
    position: usize,
}

impl PluginInstance for LagInstance {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }

    fn activate(
        &mut self,
        config: &ActivateConfig,
    ) -> Result<Box<dyn PluginProcessor>, PluginError> {
        Ok(Box::new(LagProcessor {
            lag: self.lag,
            rings: vec![vec![0.0; self.lag.max(1)]; config.channels],
            position: 0,
        }))
    }

    fn deactivate(&mut self, _processor: Box<dyn PluginProcessor>) {}

    fn latency_samples(&mut self) -> u32 {
        self.lag as u32
    }

    fn params(&mut self) -> Vec<ParamInfo> {
        Vec::new()
    }

    fn param_value(&mut self, _id: u32) -> Option<f64> {
        None
    }

    fn param_text(&mut self, _id: u32, value: f64) -> String {
        value.to_string()
    }

    fn param_changed_by_host(&mut self, _id: u32, _value: f64) {}

    fn save_state(&mut self) -> Result<Vec<u8>, PluginError> {
        Ok(Vec::new())
    }

    fn load_state(&mut self, _data: &[u8]) -> Result<(), PluginError> {
        Ok(())
    }
}

impl PluginProcessor for LagProcessor {
    fn process(&mut self, ctx: &mut ProcessContext<'_>) {
        if self.lag == 0 {
            return;
        }
        let frames = ctx.audio.frames();
        for (ring, samples) in self.rings.iter_mut().zip(ctx.audio.iter_mut()) {
            let mut position = self.position;
            for sample in samples.iter_mut() {
                std::mem::swap(sample, &mut ring[position]);
                position = (position + 1) % self.lag;
            }
        }
        self.position = (self.position + frames) % self.lag;
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any + Send> {
        self
    }
}

fn lag_descriptor(samples: usize) -> PluginDescriptor {
    PluginDescriptor {
        id: format!("test.lag.{samples}"),
        name: format!("Lag {samples}"),
        ..probe_descriptor()
    }
}

/// A plugin of a given shape, from its id: `test.shape.<widths>.<widens>.<gain>`,
/// e.g. `test.shape.1-2.no.2` runs mono or stereo and doubles the level;
/// `test.shape.2.yes.1` is stereo only and widens mono itself, putting the
/// signal on the left and half of it on the right.
struct ShapeInstance {
    descriptor: PluginDescriptor,
    widths: Widths,
    widens: bool,
    gain: f32,
    probe: Arc<Probe>,
}

struct ShapeProcessor {
    gain: f32,
    widening: bool,
}

impl ShapeInstance {
    fn new(descriptor: &PluginDescriptor, spec: &str, probe: Arc<Probe>) -> Option<Self> {
        let mut parts = spec.split('.');
        let widths = match parts.next()? {
            "1" => Widths::of([1]),
            "2" => Widths::of([2]),
            "1-2" => Widths::of([1, 2]),
            _ => return None,
        };
        let widens = parts.next()? == "yes";
        let gain = parts.next()?.parse().ok()?;
        Some(Self {
            descriptor: descriptor.clone(),
            widths,
            widens,
            gain,
            probe,
        })
    }
}

impl PluginInstance for ShapeInstance {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }

    fn activate(
        &mut self,
        config: &ActivateConfig,
    ) -> Result<Box<dyn PluginProcessor>, PluginError> {
        let widening = config.input_channels < config.channels;
        // Like every adapter: only a shape it said it takes.
        if widening {
            assert!(self.widens && config.input_channels == 1);
        } else {
            assert!(self.widths.contains(config.channels));
        }
        self.probe.shapes.lock().unwrap().push((
            self.descriptor.name.clone(),
            config.input_channels,
            config.channels,
        ));
        Ok(Box::new(ShapeProcessor {
            gain: self.gain,
            widening,
        }))
    }

    fn channel_widths(&mut self) -> Option<Widths> {
        Some(self.widths)
    }

    fn widens(&mut self) -> Option<bool> {
        Some(self.widens)
    }

    fn deactivate(&mut self, _processor: Box<dyn PluginProcessor>) {}

    fn params(&mut self) -> Vec<ParamInfo> {
        Vec::new()
    }

    fn param_value(&mut self, _id: u32) -> Option<f64> {
        None
    }

    fn param_text(&mut self, _id: u32, _value: f64) -> String {
        String::new()
    }

    fn param_changed_by_host(&mut self, _id: u32, _value: f64) {}

    fn save_state(&mut self) -> Result<Vec<u8>, PluginError> {
        Ok(Vec::new())
    }

    fn load_state(&mut self, _data: &[u8]) -> Result<(), PluginError> {
        Ok(())
    }
}

impl PluginProcessor for ShapeProcessor {
    fn process(&mut self, ctx: &mut ProcessContext<'_>) {
        if self.widening {
            // One channel in: what is on the others is not its input.
            let input: Vec<f32> = ctx.audio.channel(0).to_vec();
            for (ch, out) in ctx.audio.iter_mut().enumerate() {
                let level = if ch == 0 { self.gain } else { self.gain * 0.5 };
                for (o, i) in out.iter_mut().zip(&input) {
                    *o = i * level;
                }
            }
        } else {
            for channel in ctx.audio.iter_mut() {
                channel.iter_mut().for_each(|s| *s *= self.gain);
            }
        }
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any + Send> {
        self
    }
}

fn shape_plugin(name: &str, spec: &str) -> PluginDescriptor {
    PluginDescriptor {
        id: format!("test.shape.{spec}"),
        name: name.into(),
        ..probe_descriptor()
    }
}

/// Built-ins plus the probe.
struct TestLoader {
    probe: Arc<Probe>,
    builtin: BuiltinLoader,
}

impl PluginLoader for TestLoader {
    fn instantiate(
        &mut self,
        descriptor: &PluginDescriptor,
    ) -> Result<Box<dyn PluginInstance>, PluginError> {
        if descriptor.id == "test.probe" {
            return Ok(Box::new(ProbeInstance {
                descriptor: descriptor.clone(),
                probe: self.probe.clone(),
                value: 0.0,
            }));
        }
        if let Some(spec) = descriptor.id.strip_prefix("test.shape.") {
            let instance = ShapeInstance::new(descriptor, spec, self.probe.clone())
                .ok_or_else(|| PluginError::NotFound(descriptor.id.clone()))?;
            return Ok(Box::new(instance));
        }
        if let Some(samples) = descriptor.id.strip_prefix("test.lag.") {
            return Ok(Box::new(LagInstance {
                descriptor: descriptor.clone(),
                lag: samples
                    .parse()
                    .map_err(|_| PluginError::NotFound(descriptor.id.clone()))?,
            }));
        }
        self.builtin.instantiate(descriptor)
    }
}

fn engine_with_probe() -> (Engine, Arc<Probe>) {
    let probe = Arc::new(Probe::default());
    let engine = Engine::new(Box::new(TestLoader {
        probe: probe.clone(),
        builtin: BuiltinLoader,
    }));
    (engine, probe)
}

fn engine() -> Engine {
    engine_with_probe().0
}

/// Run `blocks` blocks of a constant input and return the last output block.
fn run(rt: &mut RtProcessor, input: f32, blocks: usize) -> Vec<Vec<f32>> {
    let (inputs, outputs) = (rt.config().inputs, rt.config().outputs);
    let mut last = vec![vec![0.0; BLOCK]; outputs];
    for _ in 0..blocks {
        let hw_in = rt.begin_block(BLOCK);
        for ch in 0..inputs {
            hw_in.channel_mut(ch).fill(input);
        }
        rt.process_block();
        for (ch, out) in last.iter_mut().enumerate() {
            out.copy_from_slice(rt.output().channel(ch));
        }
    }
    last
}

/// Like [`run`], with a different constant on every hardware input.
fn run_inputs(rt: &mut RtProcessor, inputs: &[f32], blocks: usize) -> Vec<Vec<f32>> {
    let outputs = rt.config().outputs;
    let mut last = vec![vec![0.0; BLOCK]; outputs];
    for _ in 0..blocks {
        let hw_in = rt.begin_block(BLOCK);
        for (ch, value) in inputs.iter().enumerate() {
            hw_in.channel_mut(ch).fill(*value);
        }
        rt.process_block();
        for (ch, out) in last.iter_mut().enumerate() {
            out.copy_from_slice(rt.output().channel(ch));
        }
    }
    last
}

fn assert_level(block: &[f32], expected: f32) {
    for (i, s) in block.iter().enumerate() {
        assert!(
            (s - expected).abs() < 1e-4,
            "sample {i} is {s}, expected {expected}"
        );
    }
}

/// A stereo chain patched from inputs 1-2 to outputs 1-2.
fn stereo_chain(engine: &mut Engine, name: &str) -> ChainId {
    let chain = engine.add_chain(name, 2);
    engine.set_chain_input(chain, Some(0)).unwrap();
    engine.set_chain_output(chain, Some(0)).unwrap();
    chain
}

#[test]
fn audio_passes_through_a_patched_chain() {
    let mut engine = engine();
    let chain = stereo_chain(&mut engine, "Main");
    let mut rt = engine.start(config(2, 2)).unwrap();

    let out = run(&mut rt, 0.5, 1);
    assert_level(&out[0], 0.5);
    assert_level(&out[1], 0.5);

    assert_eq!(engine.chain_input(chain), HardwarePatch::Consecutive(0));
    assert_eq!(engine.chain_output(chain), HardwarePatch::Consecutive(0));

    let meters = engine.take_meters(chain).unwrap();
    assert!((meters.input[0] - 0.5).abs() < 1e-6);
    assert!((meters.output[1] - 0.5).abs() < 1e-6);
    // Reading resets the peak hold.
    assert_eq!(engine.take_meters(chain).unwrap().output[0], 0.0);

    drop(rt);
    engine.stop().unwrap();
}

#[test]
fn unpatched_outputs_are_silent() {
    let mut engine = engine();
    let chain = engine.add_chain("Unpatched", 2);
    engine.set_chain_input(chain, Some(0)).unwrap();
    let mut rt = engine.start(config(2, 2)).unwrap();
    let out = run(&mut rt, 1.0, 2);
    assert_level(&out[0], 0.0);
    assert_eq!(engine.chain_output(chain), HardwarePatch::None);
}

#[test]
fn gain_and_mute_ramp_without_steps() {
    let mut engine = engine();
    let chain = stereo_chain(&mut engine, "Main");
    let mut rt = engine.start(config(2, 2)).unwrap();
    run(&mut rt, 1.0, 1);

    engine.set_chain_output_gain_db(chain, -6.0).unwrap();
    let out = run(&mut rt, 1.0, 1);
    // The change is spread across the block: no jump at the start...
    assert!(out[0][0] > 0.98);
    // ...monotonic...
    assert!(out[0].windows(2).all(|w| w[1] <= w[0]));
    // ...and at the target by the end.
    assert!((out[0][BLOCK - 1] - db_to_gain(-6.0)).abs() < 1e-4);
    let out = run(&mut rt, 1.0, 1);
    assert_level(&out[0], db_to_gain(-6.0));

    engine.set_chain_mute(chain, true).unwrap();
    let out = run(&mut rt, 1.0, 2);
    assert_level(&out[0], 0.0);
    engine.set_chain_mute(chain, false).unwrap();
    let out = run(&mut rt, 1.0, 2);
    assert_level(&out[1], db_to_gain(-6.0));
}

#[test]
fn plugins_process_in_series_and_follow_parameter_changes() {
    let mut engine = engine();
    let chain = stereo_chain(&mut engine, "Main");
    let trim = builtin::descriptor("gain").unwrap();
    let a = engine.add_plugin(chain, None, &trim).unwrap();
    let b = engine.add_plugin(chain, None, &trim).unwrap();
    let mut rt = engine.start(config(2, 2)).unwrap();

    engine
        .set_param(a, gain::GAIN, gain::db_to_normalized(-6.0))
        .unwrap();
    engine
        .set_param(b, gain::GAIN, gain::db_to_normalized(-6.0))
        .unwrap();
    let out = run(&mut rt, 1.0, 60);
    assert_level(&out[0], db_to_gain(-12.0));

    assert_eq!(
        engine.param_text(a, gain::GAIN, gain::db_to_normalized(-6.0)),
        "-6.0"
    );
    assert!(
        (engine.param_value(a, gain::GAIN).unwrap() - gain::db_to_normalized(-6.0)).abs() < 1e-9
    );
}

#[test]
fn plugins_can_be_added_removed_and_moved_while_running() {
    let (mut engine, probe) = engine_with_probe();
    let chain = stereo_chain(&mut engine, "Main");
    let mut rt = engine.start(config(2, 2)).unwrap();
    run(&mut rt, 1.0, 1);

    let trim = engine
        .add_plugin(chain, None, &builtin::descriptor("gain").unwrap())
        .unwrap();
    engine
        .set_param(trim, gain::GAIN, gain::db_to_normalized(-12.0))
        .unwrap();
    let slot = engine
        .add_plugin(chain, Some(0), &probe_descriptor())
        .unwrap();
    assert_eq!(engine.chain(chain).unwrap().slots()[0].id(), slot);
    assert_eq!(probe.activations.load(Ordering::SeqCst), 1);

    let out = run(&mut rt, 1.0, 60);
    assert_level(&out[0], db_to_gain(-12.0));
    assert!(probe.processed_blocks.load(Ordering::SeqCst) > 0);
    assert_eq!(engine.chain(chain).unwrap().latency(), 32);

    // Reordering keeps both plugins alive and active.
    engine.move_plugin(slot, chain, 1).unwrap();
    assert_eq!(engine.chain(chain).unwrap().slots()[1].id(), slot);
    run(&mut rt, 1.0, 2);
    engine.idle();
    assert_eq!(probe.activations.load(Ordering::SeqCst), 1);
    assert_eq!(probe.deactivations.load(Ordering::SeqCst), 0);

    // Removal: the plugin is only torn down after the audio thread has
    // switched to a graph without it.
    engine.remove_plugin(slot).unwrap();
    engine.idle();
    assert_eq!(probe.deactivations.load(Ordering::SeqCst), 0);
    assert_eq!(probe.dropped.load(Ordering::SeqCst), 0);
    let blocks_before = probe.processed_blocks.load(Ordering::SeqCst);
    run(&mut rt, 1.0, 1);
    engine.idle();
    assert_eq!(probe.deactivations.load(Ordering::SeqCst), 1);
    assert_eq!(probe.dropped.load(Ordering::SeqCst), 1);
    assert_eq!(probe.processed_blocks.load(Ordering::SeqCst), blocks_before);

    // The remaining plugin never noticed.
    let out = run(&mut rt, 1.0, 1);
    assert_level(&out[0], db_to_gain(-12.0));
    assert!(matches!(
        engine.remove_plugin(slot),
        Err(EngineError::NoSuchSlot(_))
    ));
}

#[test]
fn stop_requires_the_processor_to_be_gone_and_deactivates_everything() {
    let (mut engine, probe) = engine_with_probe();
    let chain = stereo_chain(&mut engine, "Main");
    engine.add_plugin(chain, None, &probe_descriptor()).unwrap();
    let mut rt = engine.start(config(2, 2)).unwrap();
    assert!(matches!(
        engine.start(config(2, 2)),
        Err(EngineError::AlreadyRunning)
    ));
    run(&mut rt, 0.0, 1);
    assert!(engine.stats().running);

    assert!(matches!(engine.stop(), Err(EngineError::StillRunning)));
    drop(rt);
    engine.stop().unwrap();
    assert!(!engine.is_running());
    assert_eq!(probe.deactivations.load(Ordering::SeqCst), 1);
    assert!(!engine.chain(chain).unwrap().slots()[0].is_active());

    // And it can be started again with a different configuration.
    let mut rt = engine
        .start(AudioConfig {
            sample_rate: 96_000.0,
            max_block: 128,
            inputs: 4,
            outputs: 4,
        })
        .unwrap();
    assert_eq!(probe.activations.load(Ordering::SeqCst), 2);
    rt.begin_block(128);
    rt.process_block();
    drop(rt);
    drop(engine);
    assert_eq!(probe.deactivations.load(Ordering::SeqCst), 2);
    assert_eq!(probe.dropped.load(Ordering::SeqCst), 1);
}

#[test]
fn chains_can_feed_other_chains_in_any_display_order() {
    let mut engine = engine();
    // The bus is created first, so it comes first in display order but must
    // be processed after the chains that feed it.
    let bus = engine.add_chain("Bus", 1);
    let a = engine.add_chain("A", 1);
    let b = engine.add_chain("B", 1);
    engine.set_chain_input(a, Some(0)).unwrap();
    engine.set_chain_input(b, Some(1)).unwrap();
    engine.set_chain_output(bus, Some(0)).unwrap();
    for source in [a, b] {
        engine
            .add_route(Route::new(
                Source::Chain {
                    chain: source,
                    channel: 0,
                },
                Dest::Chain {
                    chain: bus,
                    channel: 0,
                },
            ))
            .unwrap();
    }
    engine.set_chain_output_gain_db(a, -6.0).unwrap();

    let mut rt = engine.start(config(2, 1)).unwrap();
    let out = run(&mut rt, 0.25, 2);
    assert_level(&out[0], 0.25 * db_to_gain(-6.0) + 0.25);

    // A send level on the route itself.
    engine
        .add_route(Route {
            from: Source::Chain {
                chain: b,
                channel: 0,
            },
            to: Dest::Chain {
                chain: bus,
                channel: 0,
            },
            gain_db: -20.0,
        })
        .unwrap();
    assert_eq!(
        engine.routes().len(),
        5,
        "existing route is updated, not duplicated"
    );
    let out = run(&mut rt, 0.25, 2);
    assert_level(&out[0], 0.25 * db_to_gain(-6.0) + 0.25 * db_to_gain(-20.0));

    // Removing a source chain removes its routes.
    engine.remove_chain(a).unwrap();
    let out = run(&mut rt, 0.25, 2);
    assert_level(&out[0], 0.25 * db_to_gain(-20.0));
}

#[test]
fn feedback_loops_and_bad_routes_are_rejected() {
    let mut engine = engine();
    let a = engine.add_chain("A", 2);
    let b = engine.add_chain("B", 2);
    let c = engine.add_chain("C", 2);
    let link = |from: ChainId, to: ChainId| {
        Route::new(
            Source::Chain {
                chain: from,
                channel: 0,
            },
            Dest::Chain {
                chain: to,
                channel: 0,
            },
        )
    };
    engine.add_route(link(a, b)).unwrap();
    engine.add_route(link(b, c)).unwrap();
    assert!(matches!(
        engine.add_route(link(c, a)),
        Err(EngineError::InvalidRoute(_))
    ));
    assert!(matches!(
        engine.add_route(link(a, a)),
        Err(EngineError::InvalidRoute(_))
    ));
    // Channel out of range.
    assert!(engine
        .add_route(Route::new(
            Source::Hardware { channel: 0 },
            Dest::Chain {
                chain: a,
                channel: 2
            },
        ))
        .is_err());
    // Unknown chain.
    assert!(engine
        .add_route(Route::new(
            Source::Hardware { channel: 0 },
            Dest::Chain {
                chain: ChainId(999),
                channel: 0
            },
        ))
        .is_err());
    assert_eq!(engine.routes().len(), 2);
}

#[test]
fn hardware_channels_beyond_the_device_are_ignored_not_fatal() {
    let mut engine = engine();
    let chain = engine.add_chain("Wide", 2);
    // Patched to inputs/outputs 7-8 of a device that only has 2.
    engine.set_chain_input(chain, Some(6)).unwrap();
    engine.set_chain_output(chain, Some(6)).unwrap();
    let mut rt = engine.start(config(2, 2)).unwrap();
    let out = run(&mut rt, 1.0, 2);
    assert_level(&out[0], 0.0);
    // The patch is kept for when the bigger interface is back.
    assert_eq!(engine.chain_input(chain), HardwarePatch::Consecutive(6));
}

#[test]
fn bypass_crossfades_and_keeps_delivering_parameters() {
    let (mut engine, probe) = engine_with_probe();
    let chain = stereo_chain(&mut engine, "Main");
    let trim = engine
        .add_plugin(chain, None, &builtin::descriptor("gain").unwrap())
        .unwrap();
    let slot = engine.add_plugin(chain, None, &probe_descriptor()).unwrap();
    engine.set_param(trim, gain::MUTE, 1.0).unwrap();
    let mut rt = engine.start(config(2, 2)).unwrap();
    let out = run(&mut rt, 1.0, 60);
    assert_level(&out[0], 0.0);

    engine.set_bypass(trim, true).unwrap();
    let out = run(&mut rt, 1.0, 1);
    // 10 ms fade at 48 kHz is 480 samples: one 64-sample block is part-way.
    assert!(out[0][0] > 0.0 && out[0][0] < 0.01);
    assert!(out[0].windows(2).all(|w| w[1] >= w[0]));
    assert!(out[0][BLOCK - 1] < 0.2);
    let out = run(&mut rt, 1.0, 10);
    assert_level(&out[0], 1.0);

    // A fully bypassed plugin is fed silence until its tail has died (five
    // seconds of silence from it), and from then on is not processed...
    engine.set_bypass(slot, true).unwrap();
    run(&mut rt, 1.0, 10);
    let fed = probe.processed_blocks.load(Ordering::SeqCst);
    run(&mut rt, 1.0, 100);
    assert_eq!(
        probe.processed_blocks.load(Ordering::SeqCst),
        fed + 100,
        "fed while its tail could still be ringing"
    );
    run(&mut rt, 1.0, BLOCKS_PER_SECOND * 5);
    let blocks = probe.processed_blocks.load(Ordering::SeqCst);
    run(&mut rt, 1.0, 5);
    assert_eq!(probe.processed_blocks.load(Ordering::SeqCst), blocks);
    // ...but parameter changes (e.g. a snapshot recall) still reach it.
    engine.set_param(slot, 0, 0.75).unwrap();
    run(&mut rt, 1.0, 1);
    assert_eq!(probe.last_param.load(Ordering::SeqCst), 750);

    engine.set_bypass(trim, false).unwrap();
    let out = run(&mut rt, 1.0, 20);
    assert_level(&out[0], 0.0);
}

#[test]
fn invalid_plugin_output_is_silenced_and_counted() {
    let (mut engine, probe) = engine_with_probe();
    let bad = stereo_chain(&mut engine, "Bad");
    let good = engine.add_chain("Good", 1);
    engine.set_chain_input(good, Some(0)).unwrap();
    engine.set_chain_output(good, Some(2)).unwrap();
    engine.add_plugin(bad, None, &probe_descriptor()).unwrap();
    let mut rt = engine.start(config(2, 3)).unwrap();

    probe.emit_nan.store(true, Ordering::SeqCst);
    let out = run(&mut rt, 0.5, 3);
    assert_level(&out[0], 0.0);
    assert_level(&out[1], 0.0);
    // Other chains are unaffected.
    assert_level(&out[2], 0.5);
    assert_eq!(engine.take_meters(bad).unwrap().faults, 3);

    probe.emit_nan.store(false, Ordering::SeqCst);
    let out = run(&mut rt, 0.5, 1);
    assert_level(&out[0], 0.5);
}

#[test]
fn snapshots_recall_parameters_bypass_and_gains() {
    let mut engine = engine();
    let chain = stereo_chain(&mut engine, "Main");
    let safe_chain = engine.add_chain("Safe", 2);
    let trim = engine
        .add_plugin(chain, None, &builtin::descriptor("gain").unwrap())
        .unwrap();
    let safe_trim = engine
        .add_plugin(chain, None, &builtin::descriptor("gain").unwrap())
        .unwrap();
    let mut rt = engine.start(config(2, 2)).unwrap();

    engine
        .set_param(trim, gain::GAIN, gain::db_to_normalized(-6.0))
        .unwrap();
    let verse = engine.capture_snapshot("Verse");

    engine
        .set_param(trim, gain::GAIN, gain::db_to_normalized(6.0))
        .unwrap();
    engine.set_bypass(trim, true).unwrap();
    engine.set_chain_output_gain_db(chain, -20.0).unwrap();
    engine.set_chain_mute(chain, true).unwrap();
    let chorus = engine.capture_snapshot("Chorus");
    assert_eq!(engine.snapshots().len(), 2);

    engine.recall_snapshot(verse).unwrap();
    let out = run(&mut rt, 1.0, 60);
    assert_level(&out[0], db_to_gain(-6.0));
    assert!(!engine.slot(trim).unwrap().bypass());
    assert!(!engine.chain(chain).unwrap().mute());
    assert_eq!(engine.chain(chain).unwrap().output_gain_db(), 0.0);

    // Safe chains and plugins ignore recalls.
    engine.set_chain_snapshot_safe(safe_chain, true).unwrap();
    engine.set_chain_output_gain_db(safe_chain, -3.0).unwrap();
    engine.set_slot_snapshot_safe(safe_trim, true).unwrap();
    engine
        .set_param(safe_trim, gain::GAIN, gain::db_to_normalized(-3.0))
        .unwrap();

    engine.recall_snapshot(chorus).unwrap();
    assert!(engine.slot(trim).unwrap().bypass());
    assert!(engine.chain(chain).unwrap().mute());
    assert_eq!(engine.chain(chain).unwrap().output_gain_db(), -20.0);
    assert_eq!(engine.chain(safe_chain).unwrap().output_gain_db(), -3.0);
    assert!(
        (engine.param_value(safe_trim, gain::GAIN).unwrap() - gain::db_to_normalized(-3.0)).abs()
            < 1e-9
    );
    let events = engine.idle();
    assert!(events.contains(&EngineEvent::SnapshotRecalled { snapshot: chorus }));

    // Updating overwrites; deleting removes.
    engine.set_chain_mute(chain, false).unwrap();
    engine.update_snapshot(chorus).unwrap();
    engine.set_chain_mute(chain, true).unwrap();
    engine.recall_snapshot(chorus).unwrap();
    assert!(!engine.chain(chain).unwrap().mute());
    engine.delete_snapshot(verse).unwrap();
    assert!(matches!(
        engine.recall_snapshot(verse),
        Err(EngineError::NoSuchSnapshot(_))
    ));
    drop(rt);
}

#[test]
fn full_state_recall_restores_plugin_state() {
    let (mut engine, _probe) = engine_with_probe();
    let chain = stereo_chain(&mut engine, "Main");
    let slot = engine.add_plugin(chain, None, &probe_descriptor()).unwrap();
    engine.set_param(slot, 0, 0.25).unwrap();
    let snap = engine.capture_snapshot("A");
    engine.set_param(slot, 0, 0.9).unwrap();
    engine.set_recall_mode(RecallMode::FullState);
    engine.recall_snapshot(snap).unwrap();
    assert_eq!(engine.param_value(slot, 0), Some(0.25));
}

#[test]
fn cue_list_steps_through_snapshots() {
    let mut engine = engine();
    let chain = stereo_chain(&mut engine, "Main");
    engine.set_chain_output_gain_db(chain, -10.0).unwrap();
    let quiet = engine.capture_snapshot("Quiet");
    engine.set_chain_output_gain_db(chain, 0.0).unwrap();
    let loud = engine.capture_snapshot("Loud");
    // Snapshots added to the cue list make a list of their own, armed.
    let intro = engine.add_snapshot_cue("Intro", Some(quiet));
    let second = engine.add_snapshot_cue("Song", Some(loud));
    let note = engine.add_snapshot_cue("Note only", None);
    let list = engine.armed_cue_list().unwrap();
    assert_eq!(engine.cue_lists().len(), 1);

    assert_eq!(engine.next_cue(list), Some(intro));
    assert_eq!(engine.last_fired_cue(list), None);
    engine.go_back().unwrap();
    assert_eq!(engine.last_fired_cue(list), None);
    engine.go().unwrap();
    assert_eq!(engine.last_fired_cue(list), Some(intro));
    assert_eq!(engine.chain(chain).unwrap().output_gain_db(), -10.0);
    // The engine remembers what was recalled last, however it was recalled.
    assert_eq!(engine.last_recalled_snapshot(), Some(quiet));
    engine.go().unwrap();
    assert_eq!(engine.chain(chain).unwrap().output_gain_db(), 0.0);
    assert_eq!(engine.last_recalled_snapshot(), Some(loud));
    engine.recall_snapshot(quiet).unwrap();
    assert_eq!(engine.last_recalled_snapshot(), Some(quiet));
    engine.go().unwrap();
    assert_eq!(engine.last_fired_cue(list), Some(note));
    // At the end, GO does nothing.
    assert_eq!(engine.next_cue(list), None);
    engine.go().unwrap();
    assert_eq!(
        engine.last_fired_cue(list),
        Some(note),
        "stays on the last cue"
    );
    engine.go_back().unwrap();
    assert_eq!(engine.last_fired_cue(list), Some(second));

    // Moving and removing keep track of where the list is.
    engine.move_cue(second, list, None, 0).unwrap();
    assert_eq!(engine.cue_steps(list)[0].cue, second);
    // GO still fires the step after the one fired, wherever it went.
    assert_eq!(engine.next_cue(list), Some(note));
    engine.remove_cue(second).unwrap();
    assert_eq!(engine.last_fired_cue(list), None);
    assert_eq!(engine.cue_steps(list).len(), 2);

    // Deleting a snapshot leaves its cues in place, without a recall.
    engine.recall_snapshot(quiet).unwrap();
    engine.delete_snapshot(quiet).unwrap();
    let group = &engine.cue(intro).unwrap().1;
    assert_eq!(
        group.children()[0].action,
        olh_core::CueAction::Snapshot { snapshot: None }
    );
    assert_eq!(engine.last_recalled_snapshot(), None, "it is gone");
    engine.fire_cue(intro).unwrap();
    assert!(engine.fire_cue(olh_core::CueId(9999)).is_err());
}

#[test]
fn midi_learn_and_mappings_drive_the_session() {
    let mut engine = engine();
    let chain = stereo_chain(&mut engine, "Main");
    let trim = engine
        .add_plugin(chain, None, &builtin::descriptor("gain").unwrap())
        .unwrap();

    // Learn: the next CC becomes the output gain.
    engine.start_midi_learn(ControlTarget::ChainOutputGain { chain });
    engine.handle_midi(&[0x80, 60, 0]); // note-off cannot be learned
    assert!(engine.midi_learn_target().is_some());
    engine.handle_midi(&[0xB0, 7, 100]);
    assert_eq!(engine.midi_learn_target(), None);
    assert_eq!(
        engine.mapping_for(ControlTarget::ChainOutputGain { chain }),
        Some(MidiTrigger::Cc {
            channel: 0,
            controller: 7
        })
    );
    assert!(engine
        .idle()
        .iter()
        .any(|e| matches!(e, EngineEvent::MidiLearned { .. })));
    // The learning message itself does not move the target.
    assert_eq!(engine.chain(chain).unwrap().output_gain_db(), 0.0);

    engine.handle_midi(&[0xB0, 7, 0]);
    assert_eq!(
        engine.chain(chain).unwrap().output_gain_db(),
        olh_core::util::GAIN_MIN_DB
    );
    engine.handle_midi(&[0xB0, 7, 127]);
    assert_eq!(
        engine.chain(chain).unwrap().output_gain_db(),
        olh_core::util::GAIN_MAX_DB
    );

    // A note toggles mute on press only.
    engine.set_mapping(
        MidiTrigger::Note {
            channel: 0,
            note: 36,
        },
        ControlTarget::ChainMute { chain },
    );
    engine.handle_midi(&[0x90, 36, 100]);
    assert!(engine.chain(chain).unwrap().mute());
    engine.handle_midi(&[0x80, 36, 0]);
    assert!(engine.chain(chain).unwrap().mute());
    engine.handle_midi(&[0x90, 36, 100]);
    assert!(!engine.chain(chain).unwrap().mute());

    // A CC drives a plugin parameter; a program change recalls a snapshot.
    engine.set_mapping(
        MidiTrigger::Cc {
            channel: 1,
            controller: 20,
        },
        ControlTarget::Param {
            slot: trim,
            param: gain::GAIN,
        },
    );
    let snap = engine.capture_snapshot("Zero");
    engine.set_mapping(
        MidiTrigger::Program {
            channel: 0,
            program: 4,
        },
        ControlTarget::RecallSnapshot { snapshot: snap },
    );
    engine.handle_midi(&[0xB1, 20, 127]);
    assert_eq!(engine.param_value(trim, gain::GAIN), Some(1.0));
    engine.handle_midi(&[0xC0, 4]);
    assert_eq!(engine.param_value(trim, gain::GAIN), Some(0.5));

    // Removing things removes the mappings that pointed at them.
    assert_eq!(engine.mappings().len(), 4);
    engine.remove_plugin(trim).unwrap();
    engine.delete_snapshot(snap).unwrap();
    assert_eq!(engine.mappings().len(), 2);
    engine.remove_chain(chain).unwrap();
    assert!(engine.mappings().is_empty());
    // Messages for vanished targets are harmless.
    engine.handle_midi(&[0xB0, 7, 64]);
}

#[test]
fn learned_controls_are_scaled_reversed_and_switched() {
    use olh_core::controllers::{Relative, Transform};

    let mut engine = engine();
    let chain = stereo_chain(&mut engine, "Main");
    let trim = engine
        .add_plugin(chain, None, &builtin::descriptor("gain").unwrap())
        .unwrap();
    let param = ControlTarget::Param {
        slot: trim,
        param: gain::GAIN,
    };
    let level = |engine: &mut Engine| engine.param_value(trim, gain::GAIN).unwrap();
    let near = |a: f64, b: f64| (a - b).abs() < 1e-4;
    let transform_of = |engine: &Engine, target: ControlTarget| {
        engine
            .mappings()
            .iter()
            .find(|m| m.target == target)
            .unwrap()
            .transform
    };

    // A knob, reversed and limited to the middle half of the parameter.
    let knob = MidiTrigger::Cc {
        channel: 0,
        controller: 20,
    };
    engine.set_mapping(knob, param);
    assert!(transform_of(&engine, param).is_default());
    engine
        .set_mapping_transform(
            param,
            Transform {
                reverse: true,
                output_min: 0.25,
                output_max: 0.75,
                ..Transform::default()
            },
        )
        .unwrap();
    engine.handle_midi(&[0xB0, 20, 127]);
    assert!(near(level(&mut engine), 0.25));
    engine.handle_midi(&[0xB0, 20, 0]);
    assert!(near(level(&mut engine), 0.75));

    // Only the top half of the knob's travel, on a curve.
    engine
        .set_mapping_transform(
            param,
            Transform {
                input_min: 0.5,
                logarithmic: true,
                ..Transform::default()
            },
        )
        .unwrap();
    engine.handle_midi(&[0xB0, 20, 40]);
    assert!(near(level(&mut engine), 0.0));
    engine.handle_midi(&[0xB0, 20, 95]);
    let x = (95.0f32 / 127.0 - 0.5) / 0.5;
    assert!(near(level(&mut engine), f64::from(x * x)));
    engine.handle_midi(&[0xB0, 20, 127]);
    assert!(near(level(&mut engine), 1.0));

    // A relative encoder moves it from where it is.
    engine.set_param(trim, gain::GAIN, 0.5).unwrap();
    engine
        .set_mapping_transform(
            param,
            Transform {
                relative: Some(Relative::TwosComplement),
                ..Transform::default()
            },
        )
        .unwrap();
    engine.handle_midi(&[0xB0, 20, 3]);
    assert!(near(level(&mut engine), 0.53));
    engine.handle_midi(&[0xB0, 20, 127]);
    assert!(near(level(&mut engine), 0.52));
    // Learned again from another knob, it keeps its transform.
    engine.set_mapping(
        MidiTrigger::Cc {
            channel: 0,
            controller: 21,
        },
        param,
    );
    assert_eq!(
        transform_of(&engine, param).relative,
        Some(Relative::TwosComplement)
    );

    // A pad switches a mute each press, as learned; momentary, it mutes
    // while held; reversed, it mutes until held.
    let mute = ControlTarget::ChainMute { chain };
    let muted = |engine: &Engine| engine.chain(chain).unwrap().mute();
    engine.set_mapping(
        MidiTrigger::Note {
            channel: 0,
            note: 36,
        },
        mute,
    );
    assert!(transform_of(&engine, mute).toggle);
    engine.handle_midi(&[0x90, 36, 100]);
    engine.handle_midi(&[0x80, 36, 0]);
    assert!(muted(&engine));
    engine
        .set_mapping_transform(mute, Transform::default())
        .unwrap();
    engine.set_chain_mute(chain, false).unwrap();
    engine.handle_midi(&[0x90, 36, 100]);
    assert!(muted(&engine));
    engine.handle_midi(&[0x80, 36, 0]);
    assert!(!muted(&engine));
    engine
        .set_mapping_transform(
            mute,
            Transform {
                reverse: true,
                ..Transform::default()
            },
        )
        .unwrap();
    engine.handle_midi(&[0x90, 36, 100]);
    assert!(!muted(&engine));
    engine.handle_midi(&[0x80, 36, 0]);
    assert!(muted(&engine));

    // A sustain pedal as a toggle: each push past the middle switches the
    // bypass from where it is, whatever changed it in between.
    let bypass = ControlTarget::SlotBypass { slot: trim };
    let bypassed = |engine: &Engine| engine.slot(trim).unwrap().bypass();
    engine.set_mapping(
        MidiTrigger::Cc {
            channel: 0,
            controller: 64,
        },
        bypass,
    );
    engine
        .set_mapping_transform(
            bypass,
            Transform {
                toggle: true,
                ..Transform::default()
            },
        )
        .unwrap();
    engine.handle_midi(&[0xB0, 64, 127]);
    assert!(bypassed(&engine));
    engine.handle_midi(&[0xB0, 64, 120]);
    assert!(bypassed(&engine), "still down is not another press");
    engine.handle_midi(&[0xB0, 64, 0]);
    assert!(bypassed(&engine), "letting go does nothing");
    engine.handle_midi(&[0xB0, 64, 127]);
    assert!(!bypassed(&engine));
    engine.handle_midi(&[0xB0, 64, 0]);
    engine.set_bypass(trim, true).unwrap();
    engine.handle_midi(&[0xB0, 64, 127]);
    assert!(!bypassed(&engine));

    // A pad toggling a parameter between two settings.
    engine.set_mapping(
        MidiTrigger::Note {
            channel: 0,
            note: 38,
        },
        param,
    );
    assert!(
        transform_of(&engine, param).relative.is_none(),
        "a knob's transform does not carry over to a pad"
    );
    engine
        .set_mapping_transform(
            param,
            Transform {
                toggle: true,
                output_min: 0.2,
                output_max: 0.6,
                ..Transform::default()
            },
        )
        .unwrap();
    engine.set_param(trim, gain::GAIN, 0.2).unwrap();
    engine.handle_midi(&[0x90, 38, 100]);
    assert!(near(level(&mut engine), 0.6));
    engine.handle_midi(&[0x80, 38, 0]);
    assert!(near(level(&mut engine), 0.6));
    engine.handle_midi(&[0x90, 38, 100]);
    assert!(near(level(&mut engine), 0.2));

    // Nothing is learned to the output gain.
    assert!(engine
        .set_mapping_transform(
            ControlTarget::ChainOutputGain { chain },
            Transform::default()
        )
        .is_err());

    // Saved and loaded, every transform is kept; one as learned is not
    // written at all, which is what files from before transforms mean.
    let session = engine.to_session();
    let json: serde_json::Value = serde_json::from_str(&session.to_json().unwrap()).unwrap();
    let stored = json["midi_mappings"].as_array().unwrap();
    assert_eq!(stored.len(), 3);
    let of = |target: &str| {
        stored
            .iter()
            .find(|m| m["target"]["type"] == target)
            .unwrap()
            .get("transform")
            .cloned()
    };
    assert_eq!(
        of("chain_mute"),
        Some(serde_json::json!({ "reverse": true }))
    );
    assert_eq!(
        of("slot_bypass"),
        Some(serde_json::json!({ "toggle": true }))
    );
    let mut other = crate::engine();
    assert!(other.load_session(session.clone()).is_empty());
    assert_eq!(other.mappings(), engine.mappings());

    // A pad that does what learning gives is not written with a transform,
    // and loads as a toggle again.
    engine
        .set_mapping_transform(
            mute,
            Transform {
                toggle: true,
                ..Transform::default()
            },
        )
        .unwrap();
    let json: serde_json::Value =
        serde_json::from_str(&engine.to_session().to_json().unwrap()).unwrap();
    let pad = json["midi_mappings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["target"]["type"] == "chain_mute")
        .unwrap();
    assert!(pad.get("transform").is_none(), "{pad}");
}

#[test]
fn sessions_round_trip_and_keep_missing_plugins() {
    let (mut engine, _probe) = engine_with_probe();
    engine.set_name("Friday night");
    engine.set_tempo(96.0);
    let chain = stereo_chain(&mut engine, "Vox");
    let trim = engine
        .add_plugin(chain, None, &builtin::descriptor("gain").unwrap())
        .unwrap();
    let probe_slot = engine.add_plugin(chain, None, &probe_descriptor()).unwrap();
    engine
        .set_param(trim, gain::GAIN, gain::db_to_normalized(-6.0))
        .unwrap();
    engine.set_param(probe_slot, 0, 0.3).unwrap();
    engine.set_bypass(probe_slot, true).unwrap();
    engine.set_chain_output_gain_db(chain, -3.0).unwrap();
    let snap = engine.capture_snapshot("Scene");
    engine.add_snapshot_cue("Cue", Some(snap));
    engine.set_mapping(
        MidiTrigger::Cc {
            channel: 0,
            controller: 1,
        },
        ControlTarget::ChainOutputGain { chain },
    );
    assert!(engine.is_modified());

    let session = engine.to_session();
    let json = session.to_json().unwrap();
    let session = Session::from_json(&json).unwrap();

    // Load into an engine that does not know the probe plugin.
    let mut other = Engine::new(Box::new(BuiltinLoader));
    let mut rt = other.start(config(2, 2)).unwrap();
    let warnings = other.load_session(session.clone());
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("Probe"));
    assert!(!other.is_modified());
    assert_eq!(other.name(), "Friday night");
    assert_eq!(other.tempo(), 96.0);

    let loaded = other.chain(chain).unwrap();
    assert_eq!(loaded.slots().len(), 2);
    assert!(loaded.slots()[0].is_loaded() && loaded.slots()[0].is_active());
    assert!(!loaded.slots()[1].is_loaded());
    assert!(loaded.slots()[1].error().is_some());
    assert!(loaded.slots()[1].bypass());

    // The session plays: output gain -3 dB and trim -6 dB.
    let out = run(&mut rt, 1.0, 60);
    assert_level(&out[0], db_to_gain(-9.0));

    // Saving again must not lose the missing plugin's settings.
    let resaved = other.to_session();
    assert_eq!(resaved.chains, session.chains);
    assert_eq!(resaved.routes, session.routes);
    assert_eq!(resaved.snapshots, session.snapshots);
    assert_eq!(resaved.cue_lists, session.cue_lists);
    assert_eq!(resaved.midi_mappings, session.midi_mappings);

    // New ids never collide with loaded ones.
    let new_chain = other.add_chain("New", 2);
    assert!(new_chain.0 > session.max_id());

    // Back in an engine that has the plugin, its state is restored.
    let (mut third, _probe) = engine_with_probe();
    assert!(third.load_session(resaved).is_empty());
    assert_eq!(third.param_value(probe_slot, 0), Some(0.3));

    // Loading replaces everything, also while running.
    let warnings = other.load_session(Session::default());
    assert!(warnings.is_empty());
    assert!(other.chains().is_empty());
    let out = run(&mut rt, 1.0, 2);
    assert_level(&out[0], 0.0);
}

#[test]
fn changing_chain_width_restarts_its_plugins() {
    let (mut engine, probe) = engine_with_probe();
    let chain = stereo_chain(&mut engine, "Main");
    let slot = engine.add_plugin(chain, None, &probe_descriptor()).unwrap();
    let mut rt = engine.start(config(2, 2)).unwrap();
    run(&mut rt, 1.0, 1);
    assert_eq!(probe.last_channels.load(Ordering::SeqCst), 2);

    engine.set_chain_channels(chain, 1).unwrap();
    assert!(engine.slot(slot).unwrap().is_restarting());
    // Routes to the channel that no longer exists are gone.
    assert_eq!(engine.routes().len(), 2);
    // Audio keeps flowing around the restarting plugin.
    let out = run(&mut rt, 0.5, 1);
    assert_level(&out[0], 0.5);
    assert_level(&out[1], 0.0);

    let events = engine.idle();
    assert!(events.contains(&EngineEvent::PluginRestarted { slot }));
    assert_eq!(probe.deactivations.load(Ordering::SeqCst), 1);
    assert_eq!(probe.activations.load(Ordering::SeqCst), 2);
    assert_eq!(probe.last_channels.load(Ordering::SeqCst), 1);
    assert!(engine.slot(slot).unwrap().is_active());

    let before = probe.processed_blocks.load(Ordering::SeqCst);
    run(&mut rt, 0.5, 2);
    assert!(probe.processed_blocks.load(Ordering::SeqCst) > before);
}

#[test]
fn a_plugin_can_request_its_own_restart() {
    let (mut engine, probe) = engine_with_probe();
    let chain = stereo_chain(&mut engine, "Main");
    let slot = engine.add_plugin(chain, None, &probe_descriptor()).unwrap();
    let mut rt = engine.start(config(2, 2)).unwrap();
    run(&mut rt, 1.0, 1);

    probe.request_restart.store(true, Ordering::SeqCst);
    engine.idle();
    assert!(engine.slot(slot).unwrap().is_restarting());
    run(&mut rt, 1.0, 1);
    engine.idle();
    assert!(engine.slot(slot).unwrap().is_active());
    assert_eq!(probe.activations.load(Ordering::SeqCst), 2);

    // Removing a plugin in the middle of a restart still tears it down once.
    engine.restart_plugin(slot).unwrap();
    engine.remove_plugin(slot).unwrap();
    run(&mut rt, 1.0, 1);
    engine.idle();
    assert_eq!(probe.deactivations.load(Ordering::SeqCst), 2);
    assert_eq!(probe.dropped.load(Ordering::SeqCst), 1);
}

#[test]
fn a_plugin_that_fails_to_activate_stays_in_the_session() {
    let (mut engine, probe) = engine_with_probe();
    let chain = stereo_chain(&mut engine, "Main");
    probe.fail_activation.store(true, Ordering::SeqCst);
    let slot = engine.add_plugin(chain, None, &probe_descriptor()).unwrap();
    let mut rt = engine.start(config(2, 2)).unwrap();
    assert!(!engine.slot(slot).unwrap().is_active());
    assert!(engine.slot(slot).unwrap().error().is_some());
    let out = run(&mut rt, 1.0, 1);
    assert_level(&out[0], 1.0);

    probe.fail_activation.store(false, Ordering::SeqCst);
    engine.restart_plugin(slot).unwrap();
    assert!(engine.slot(slot).unwrap().is_active());
    assert!(engine.slot(slot).unwrap().error().is_none());
    run(&mut rt, 1.0, 2);
    assert!(probe.processed_blocks.load(Ordering::SeqCst) > 0);
}

#[test]
fn parameter_floods_are_queued_not_lost() {
    let (mut engine, probe) = engine_with_probe();
    let chain = stereo_chain(&mut engine, "Main");
    let slot = engine.add_plugin(chain, None, &probe_descriptor()).unwrap();
    let mut rt = engine.start(config(2, 2)).unwrap();

    // Far more changes than the queue holds, with no audio running between.
    for i in 0..20_000 {
        engine
            .set_param(slot, 0, (i % 1000) as f64 / 1000.0)
            .unwrap();
    }
    engine.set_param(slot, 0, 0.123).unwrap();
    for _ in 0..40 {
        run(&mut rt, 0.0, 1);
        engine.idle();
    }
    assert_eq!(probe.last_param.load(Ordering::SeqCst), 123);
}

#[test]
fn interleaved_processing_handles_any_callback_size_and_width() {
    let mut engine = engine();
    stereo_chain(&mut engine, "Main");
    let mut rt = engine.start(config(2, 2)).unwrap();

    // 150 frames (not a multiple of the 64-frame engine block), from a
    // 3-channel input device to a 4-channel output device.
    let frames = 150;
    let input: Vec<f32> = (0..frames)
        .flat_map(|i| [i as f32, -(i as f32), 99.0])
        .collect();
    let mut output = vec![7.0_f32; frames * 4];
    rt.process_interleaved(&input, 3, &mut output, 4);
    for i in 0..frames {
        assert_eq!(output[i * 4], i as f32);
        assert_eq!(output[i * 4 + 1], -(i as f32));
        assert_eq!(output[i * 4 + 2], 0.0);
        assert_eq!(output[i * 4 + 3], 0.0);
    }

    // No input device at all.
    let mut output = vec![7.0_f32; 32 * 2];
    rt.process_interleaved(&[], 0, &mut output, 2);
    assert!(output.iter().all(|s| *s == 0.0));

    // Planar convenience.
    let left = vec![0.25_f32; 100];
    let right = vec![0.5_f32; 100];
    let mut out_l = vec![0.0_f32; 100];
    let mut out_r = vec![0.0_f32; 100];
    rt.process_planar(&[&left, &right], &mut [&mut out_l, &mut out_r]);
    assert_eq!(out_l, left);
    assert_eq!(out_r, right);
}

#[test]
fn graph_updates_survive_a_stalled_audio_thread() {
    let mut engine = engine();
    let chain = stereo_chain(&mut engine, "Main");
    let mut rt = engine.start(config(2, 2)).unwrap();
    // Many structural edits while the audio thread is not running at all.
    for i in 0..200 {
        let id = engine.add_chain(format!("Chain {i}"), 1);
        engine.set_chain_input(id, Some(0)).unwrap();
        engine.remove_chain(id).unwrap();
    }
    engine.set_chain_output_gain_db(chain, -6.0).unwrap();
    engine.idle();
    let out = run(&mut rt, 1.0, 3);
    engine.idle();
    assert_level(&out[0], db_to_gain(-6.0));
    assert_eq!(engine.chains().len(), 1);
}

#[test]
fn the_audio_side_runs_on_another_thread() {
    let mut engine = engine();
    let chain = stereo_chain(&mut engine, "Main");
    let rt = engine.start(config(2, 2)).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_audio = stop.clone();
    let audio = std::thread::spawn(move || {
        let mut rt = rt;
        let mut blocks = 0_usize;
        while !stop_audio.load(Ordering::Relaxed) {
            let hw_in = rt.begin_block(BLOCK);
            hw_in.channel_mut(0).fill(1.0);
            hw_in.channel_mut(1).fill(1.0);
            rt.process_block();
            assert!(rt.output().channel(0).iter().all(|s| s.is_finite()));
            blocks += 1;
        }
        blocks
    });

    let trim = builtin::descriptor("gain").unwrap();
    for round in 0..200 {
        let slot = engine.add_plugin(chain, None, &trim).unwrap();
        engine.set_param(slot, gain::GAIN, 0.25).unwrap();
        engine
            .set_chain_output_gain_db(chain, -(round as f32 % 12.0))
            .unwrap();
        engine.idle();
        if round % 2 == 0 {
            engine.remove_plugin(slot).unwrap();
        }
        if round % 50 == 0 {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(20));
    engine.idle();
    stop.store(true, Ordering::Relaxed);
    let blocks = audio.join().unwrap();
    assert!(blocks > 0);
    engine.stop().unwrap();
    assert_eq!(engine.chain(chain).unwrap().slots().len(), 100);
}

#[test]
fn dsp_load_is_recorded_on_a_timeline_with_markers() {
    use olh_core::MarkerKind;

    let mut engine = engine();
    let chain = stereo_chain(&mut engine, "Main");
    assert!(engine.load_history().is_empty());
    let mut rt = engine.start(config(2, 2)).unwrap();

    // 64-frame blocks at 48 kHz: 75 blocks are 100 ms, one timeline bucket.
    run(&mut rt, 0.1, 74);
    engine.idle();
    assert!(
        engine.load_history().is_empty(),
        "nothing is recorded before a bucket is complete"
    );
    run(&mut rt, 0.1, 1);
    engine.idle();
    assert_eq!(engine.load_history().len(), 1);

    run(&mut rt, 0.1, 75 * 5);
    engine.idle();
    let history = engine.load_history();
    assert_eq!(history.len(), 6);
    let now = history.now();
    for point in history.points() {
        assert!(
            point.average > 0.0 && point.average.is_finite(),
            "{point:?}"
        );
        assert!(point.peak >= point.average, "{point:?}");
        assert!(point.time <= now && point.time > now - 60.0, "{point:?}");
    }
    let times: Vec<f64> = history.points().map(|p| p.time).collect();
    assert!(times.windows(2).all(|w| w[0] <= w[1]), "oldest first");
    let summary = history.summary(0.0, now).unwrap();
    assert!(summary.peak >= summary.average);
    assert_eq!(summary.dropouts, 0);

    // The engine marks what it knows about; the application adds the rest.
    let snapshot = engine.capture_snapshot("Verse");
    engine.recall_snapshot(snapshot).unwrap();
    let cue = engine.add_snapshot_cue("Song 1", Some(snapshot));
    engine.fire_cue(cue).unwrap();
    engine.mark_load(MarkerKind::Dropout, "2 dropouts");
    let markers: Vec<(MarkerKind, String)> = engine
        .load_history()
        .markers()
        .map(|m| (m.kind, m.label.clone()))
        .collect();
    assert_eq!(markers.len(), 4, "{markers:?}");
    assert_eq!(markers[0].0, MarkerKind::AudioStarted);
    assert!(markers[0].1.contains("48000 Hz"), "{markers:?}");
    assert_eq!(markers[1], (MarkerKind::Snapshot, "Snapshot: Verse".into()));
    // A cue that recalls a snapshot is one event, not two.
    assert_eq!(markers[2], (MarkerKind::Cue, "Cue Song 1".into()));
    assert_eq!(markers[3], (MarkerKind::Dropout, "2 dropouts".into()));
    assert_eq!(
        engine
            .load_history()
            .summary(0.0, f64::MAX)
            .unwrap()
            .dropouts,
        1
    );

    // The timeline outlives an audio restart: measurements still in flight
    // are kept, and the restart itself is marked.
    run(&mut rt, 0.1, 75);
    drop(rt);
    engine.stop().unwrap();
    assert_eq!(engine.load_history().len(), 7);
    let mut rt = engine.start(config(2, 2)).unwrap();
    run(&mut rt, 0.1, 75);
    engine.idle();
    assert_eq!(engine.load_history().len(), 8);
    assert_eq!(
        engine
            .load_history()
            .markers()
            .filter(|m| m.kind == MarkerKind::AudioStarted)
            .count(),
        2
    );

    engine.clear_load_history();
    assert!(engine.load_history().is_empty());
    assert_eq!(engine.load_history().markers().count(), 0);
    let _ = chain;
}

#[test]
fn processing_time_is_reported_per_buffer() {
    let (mut engine, probe) = engine_with_probe();
    let chain = stereo_chain(&mut engine, "Main");
    engine.add_plugin(chain, None, &probe_descriptor()).unwrap();

    // Nothing to report before audio runs.
    let stats = engine.stats();
    assert_eq!(
        (
            stats.processing_time,
            stats.processing_peak,
            stats.buffer_time
        ),
        (0.0, 0.0, 0.0)
    );

    let mut rt = engine.start(config(2, 2)).unwrap();
    // A plugin that takes 200 µs over every block, for two seconds of audio:
    // long enough for the smoothed figure to settle.
    probe.work_micros.store(200, Ordering::SeqCst);
    run(&mut rt, 0.1, 1500);
    let stats = engine.stats();
    let buffer = BLOCK as f32 / 48_000.0;
    assert!(
        (stats.buffer_time - buffer).abs() < 1e-9,
        "a buffer of {BLOCK} frames lasts {buffer} s, got {}",
        stats.buffer_time
    );
    // In seconds, and never less than the work that was really done. (How
    // much more depends on the machine running the test.)
    assert!(
        (0.000_199..0.005).contains(&stats.processing_time),
        "{stats:?}"
    );
    assert!(stats.processing_peak >= 0.000_2, "{stats:?}");
    // The load is the same measurement, as a fraction of the buffer.
    let as_load = stats.processing_time / stats.buffer_time;
    assert!(
        (stats.load - as_load).abs() < 0.01 * as_load,
        "load {} vs {as_load}",
        stats.load
    );

    // The peak is the slowest buffer since the last look.
    assert_eq!(engine.stats().processing_peak, 0.0);
    run(&mut rt, 0.1, 1);
    assert!(engine.stats().processing_peak >= 0.000_2);

    // A device that delivers a shorter buffer leaves less time for it.
    rt.begin_block(BLOCK / 2);
    rt.process_block();
    let stats = engine.stats();
    assert!(
        (stats.buffer_time - buffer / 2.0).abs() < 1e-9,
        "{}",
        stats.buffer_time
    );

    drop(rt);
    engine.stop().unwrap();
    let stats = engine.stats();
    assert_eq!(
        (
            stats.processing_time,
            stats.processing_peak,
            stats.buffer_time
        ),
        (0.0, 0.0, 0.0)
    );
}

#[test]
fn chains_have_a_gain_before_and_after_their_plugins() {
    let (mut engine, probe) = engine_with_probe();
    let chain = stereo_chain(&mut engine, "Main");
    // The probe sits between the two gains and looks at its own input
    // through its sidechain, which is fed from hardware input 1.
    probe.sidechain_inputs.store(1, Ordering::SeqCst);
    engine.add_plugin(chain, None, &probe_descriptor()).unwrap();
    assert_eq!(engine.chain(chain).unwrap().input_gain_db(), 0.0);
    assert_eq!(engine.chain(chain).unwrap().output_gain_db(), 0.0);
    let mut rt = engine.start(config(2, 2)).unwrap();

    engine.set_chain_input_gain_db(chain, -6.0).unwrap();
    engine.set_chain_output_gain_db(chain, -12.0).unwrap();
    // The change ramps over a block instead of stepping.
    let ramp = run(&mut rt, 1.0, 1);
    assert!(ramp[0][0] > 0.9, "starts near the old gain: {}", ramp[0][0]);
    assert!(ramp[0].windows(2).all(|w| w[1] <= w[0]));
    let out = run(&mut rt, 1.0, 2);
    assert_level(&out[0], db_to_gain(-18.0));

    // The input meter shows what the first plugin is given, the output
    // meter what leaves the chain.
    engine.take_meters(chain).unwrap();
    run(&mut rt, 1.0, 2);
    let meters = engine.take_meters(chain).unwrap();
    assert!(
        (meters.input[0] - db_to_gain(-6.0)).abs() < 1e-3,
        "{meters:?}"
    );
    assert!(
        (meters.output[0] - db_to_gain(-18.0)).abs() < 1e-3,
        "{meters:?}"
    );

    // Each has the same range, and its bottom is silence.
    engine.set_chain_input_gain_db(chain, 99.0).unwrap();
    assert_eq!(
        engine.chain(chain).unwrap().input_gain_db(),
        olh_core::util::GAIN_MAX_DB
    );
    engine.set_chain_input_gain_db(chain, 0.0).unwrap();
    engine.set_chain_output_gain_db(chain, f32::NAN).unwrap();
    assert_eq!(
        engine.chain(chain).unwrap().output_gain_db(),
        olh_core::util::GAIN_MIN_DB
    );
    let out = run(&mut rt, 1.0, 3);
    assert_level(&out[0], 0.0);
    // Silent at the output, but the plugins still get their signal.
    engine.take_meters(chain).unwrap();
    run(&mut rt, 1.0, 1);
    assert!(engine.take_meters(chain).unwrap().input[0] > 0.99);

    // Mute is separate from the output gain and leaves it alone.
    engine.set_chain_output_gain_db(chain, 6.0).unwrap();
    engine.set_chain_mute(chain, true).unwrap();
    let out = run(&mut rt, 0.25, 3);
    assert_level(&out[0], 0.0);
    engine.set_chain_mute(chain, false).unwrap();
    let out = run(&mut rt, 0.25, 3);
    assert_level(&out[0], 0.25 * db_to_gain(6.0));
    assert_eq!(engine.chain(chain).unwrap().output_gain_db(), 6.0);
}

#[test]
fn snapshots_and_controllers_reach_both_gains() {
    let mut engine = engine();
    let chain = stereo_chain(&mut engine, "Main");
    engine.set_chain_input_gain_db(chain, 3.0).unwrap();
    engine.set_chain_output_gain_db(chain, -3.0).unwrap();
    let snapshot = engine.capture_snapshot("Both");
    engine.set_chain_input_gain_db(chain, -20.0).unwrap();
    engine.set_chain_output_gain_db(chain, 10.0).unwrap();
    engine.recall_snapshot(snapshot).unwrap();
    assert_eq!(engine.chain(chain).unwrap().input_gain_db(), 3.0);
    assert_eq!(engine.chain(chain).unwrap().output_gain_db(), -3.0);

    // A snapshot from before chains had an input gain leaves it alone.
    let mut session = engine.to_session();
    session.snapshots[0].chains[0].input_gain_db = None;
    session.snapshots[0].chains[0].output_gain_db = -9.0;
    engine.load_session(session);
    engine.set_chain_input_gain_db(chain, 5.0).unwrap();
    engine.recall_snapshot(snapshot).unwrap();
    assert_eq!(engine.chain(chain).unwrap().input_gain_db(), 5.0);
    assert_eq!(engine.chain(chain).unwrap().output_gain_db(), -9.0);

    // Each gain can be given its own controller; the middle of its travel
    // is unity.
    engine.set_mapping(
        MidiTrigger::Cc {
            channel: 0,
            controller: 20,
        },
        ControlTarget::ChainInputGain { chain },
    );
    engine.set_mapping(
        MidiTrigger::Cc {
            channel: 0,
            controller: 21,
        },
        ControlTarget::ChainOutputGain { chain },
    );
    engine.handle_midi(&[0xB0, 20, 127]);
    engine.handle_midi(&[0xB0, 21, 0]);
    let c = engine.chain(chain).unwrap();
    assert_eq!(c.input_gain_db(), olh_core::util::GAIN_MAX_DB);
    assert_eq!(c.output_gain_db(), olh_core::util::GAIN_MIN_DB);
    engine.handle_midi(&[0xB0, 20, 64]);
    assert!(engine.chain(chain).unwrap().input_gain_db().abs() < 0.5);

    // Both go when the chain goes, and both survive a save.
    let session = engine.to_session();
    assert_eq!(
        session.chains[0].output_gain_db,
        olh_core::util::GAIN_MIN_DB
    );
    engine.remove_chain(chain).unwrap();
    assert!(engine.mappings().is_empty());
}

/// Two chains on separate hardware inputs: `key` on input 1, `program` on
/// input 2 with a ducker, both to their own outputs.
fn key_and_program(engine: &mut Engine) -> (ChainId, ChainId, olh_core::SlotId) {
    let program = engine.add_chain("Music", 1);
    engine.set_chain_input(program, Some(1)).unwrap();
    engine.set_chain_output(program, Some(1)).unwrap();
    let ducker = engine
        .add_plugin(program, None, &builtin::descriptor("ducker").unwrap())
        .unwrap();
    for (param, value) in [
        (ducker::THRESHOLD, ducker::threshold_to_normalized(-30.0)),
        (ducker::AMOUNT, ducker::amount_to_normalized(12.0)),
        (ducker::ATTACK, ducker::attack_to_normalized(1.0)),
        (ducker::RELEASE, ducker::release_to_normalized(20.0)),
    ] {
        engine.set_param(ducker, param, value).unwrap();
    }
    // Created second, so displayed second: it still has to be processed first.
    let key = engine.add_chain("Voice", 1);
    engine.set_chain_input(key, Some(0)).unwrap();
    engine.set_chain_output(key, Some(0)).unwrap();
    (key, program, ducker)
}

/// Let a plugin restart: the audio thread lets go of it, the engine
/// re-activates it, and the audio thread picks up the new graph.
fn settle(engine: &mut Engine, rt: &mut RtProcessor) {
    for _ in 0..3 {
        run(rt, 0.0, 1);
        engine.idle();
    }
}

#[test]
fn a_plugin_can_be_keyed_from_another_chain() {
    let mut engine = engine();
    let (key, program, ducker) = key_and_program(&mut engine);
    assert_eq!(engine.slot(ducker).unwrap().sidechain_inputs(), 1);
    assert_eq!(engine.sidechain(ducker), SidechainPatch::None);
    let mut rt = engine.start(config(2, 2)).unwrap();

    // Unconnected, a quiet program is left alone whatever the voice does.
    let out = run_inputs(&mut rt, &[0.5, 0.01], 200);
    assert_level(&out[1], 0.01);

    engine
        .set_sidechain(ducker, Some(SidechainSource::Chain(key)))
        .unwrap();
    assert_eq!(
        engine.sidechain(ducker),
        SidechainPatch::From(SidechainSource::Chain(key))
    );
    settle(&mut engine, &mut rt);
    assert!(engine.slot(ducker).unwrap().is_active());

    // The voice speaks: the music comes down 12 dB. The voice is untouched.
    let out = run_inputs(&mut rt, &[0.5, 0.01], 200);
    assert_level(&out[0], 0.5);
    assert!(
        (out[1][BLOCK - 1] - 0.01 * db_to_gain(-12.0)).abs() < 1e-4,
        "{}",
        out[1][BLOCK - 1]
    );
    // The voice stops: the music comes back.
    let out = run_inputs(&mut rt, &[0.0, 0.01], 400);
    assert!(
        (out[1][BLOCK - 1] - 0.01).abs() < 1e-4,
        "{}",
        out[1][BLOCK - 1]
    );

    // The key is taken after the voice chain's output gain and mute.
    engine.set_chain_mute(key, true).unwrap();
    let out = run_inputs(&mut rt, &[0.5, 0.01], 400);
    assert!(
        (out[1][BLOCK - 1] - 0.01).abs() < 1e-4,
        "a muted key does not duck"
    );
    engine.set_chain_mute(key, false).unwrap();

    // Disconnected, it listens to itself again.
    engine.set_sidechain(ducker, None).unwrap();
    assert_eq!(engine.sidechain(ducker), SidechainPatch::None);
    settle(&mut engine, &mut rt);
    let out = run_inputs(&mut rt, &[0.5, 0.01], 200);
    assert_level(&out[1], 0.01);
    let _ = program;
}

#[test]
fn a_sidechain_is_only_switched_on_while_something_feeds_it() {
    let (mut engine, probe) = engine_with_probe();
    probe.sidechain_inputs.store(2, Ordering::SeqCst);
    let chain = stereo_chain(&mut engine, "Main");
    let slot = engine.add_plugin(chain, None, &probe_descriptor()).unwrap();
    let key = engine.add_chain("Key", 1);
    engine.set_chain_input(key, Some(2)).unwrap();
    let mut rt = engine.start(config(4, 2)).unwrap();

    run_inputs(&mut rt, &[0.0, 0.0, 0.7, 0.3], 1);
    assert_eq!(probe.last_sidechain.load(Ordering::SeqCst), 0);
    assert_eq!(probe.key_peaks[0].load(Ordering::SeqCst), usize::MAX);
    assert_eq!(probe.activations.load(Ordering::SeqCst), 1);

    // Connecting restarts the plugin once, with its sidechain.
    engine
        .set_sidechain(slot, Some(SidechainSource::Chain(key)))
        .unwrap();
    assert!(engine.slot(slot).unwrap().is_restarting());
    settle(&mut engine, &mut rt);
    assert_eq!(probe.activations.load(Ordering::SeqCst), 2);
    assert_eq!(probe.last_sidechain.load(Ordering::SeqCst), 2);
    // A mono key feeds both channels of a stereo sidechain.
    run_inputs(&mut rt, &[0.0, 0.0, 0.7, 0.3], 1);
    assert_eq!(probe.key_peaks[0].load(Ordering::SeqCst), 700);
    assert_eq!(probe.key_peaks[1].load(Ordering::SeqCst), 700);

    // Changing the source of a sidechain that is already on does not restart.
    engine
        .set_sidechain(slot, Some(SidechainSource::Hardware(2)))
        .unwrap();
    assert!(!engine.slot(slot).unwrap().is_restarting());
    assert_eq!(
        engine.sidechain(slot),
        SidechainPatch::From(SidechainSource::Hardware(2))
    );
    run_inputs(&mut rt, &[0.0, 0.0, 0.7, 0.3], 1);
    // Hardware inputs feed it one to one.
    assert_eq!(probe.key_peaks[0].load(Ordering::SeqCst), 700);
    assert_eq!(probe.key_peaks[1].load(Ordering::SeqCst), 300);
    assert_eq!(probe.activations.load(Ordering::SeqCst), 2);

    // A single connection made in the matrix reads as a custom patch.
    engine.remove_route(
        Source::Hardware { channel: 3 },
        Dest::Sidechain { slot, channel: 1 },
    );
    assert_eq!(engine.sidechain(slot), SidechainPatch::Custom);
    assert!(!engine.slot(slot).unwrap().is_restarting(), "still fed");
    run_inputs(&mut rt, &[0.0, 0.0, 0.7, 0.3], 1);
    assert_eq!(probe.key_peaks[1].load(Ordering::SeqCst), 0);

    // The last connection goes: it restarts without.
    engine.remove_route(
        Source::Hardware { channel: 2 },
        Dest::Sidechain { slot, channel: 0 },
    );
    assert_eq!(engine.sidechain(slot), SidechainPatch::None);
    settle(&mut engine, &mut rt);
    assert_eq!(probe.activations.load(Ordering::SeqCst), 3);
    assert_eq!(probe.last_sidechain.load(Ordering::SeqCst), 0);
    run_inputs(&mut rt, &[0.0, 0.0, 0.7, 0.3], 1);
    assert_eq!(probe.key_peaks[0].load(Ordering::SeqCst), usize::MAX);
}

#[test]
fn a_stereo_key_is_summed_into_a_mono_sidechain() {
    let (mut engine, probe) = engine_with_probe();
    probe.sidechain_inputs.store(1, Ordering::SeqCst);
    let chain = engine.add_chain("Main", 1);
    let slot = engine.add_plugin(chain, None, &probe_descriptor()).unwrap();
    let key = engine.add_chain("Key", 2);
    engine.set_chain_input(key, Some(0)).unwrap();
    engine
        .set_sidechain(slot, Some(SidechainSource::Chain(key)))
        .unwrap();
    assert_eq!(
        engine.sidechain(slot),
        SidechainPatch::From(SidechainSource::Chain(key))
    );
    let mut rt = engine.start(config(2, 2)).unwrap();
    assert_eq!(probe.last_sidechain.load(Ordering::SeqCst), 1);
    run_inputs(&mut rt, &[0.4, 0.2], 1);
    // (0.4 + 0.2) at -6 dB each.
    let expected = (0.6 * db_to_gain(-6.0) * 1000.0).round() as usize;
    assert_eq!(probe.key_peaks[0].load(Ordering::SeqCst), expected);
}

#[test]
fn sidechains_cannot_close_a_feedback_loop() {
    let (mut engine, probe) = engine_with_probe();
    probe.sidechain_inputs.store(1, Ordering::SeqCst);
    let a = engine.add_chain("A", 1);
    let b = engine.add_chain("B", 1);
    let c = engine.add_chain("C", 1);
    let on_a = engine.add_plugin(a, None, &probe_descriptor()).unwrap();
    let trim = engine
        .add_plugin(b, None, &builtin::descriptor("gain").unwrap())
        .unwrap();

    // A plugin without a sidechain input cannot be given one.
    let err = engine
        .set_sidechain(trim, Some(SidechainSource::Chain(a)))
        .unwrap_err();
    assert!(err.to_string().contains("no sidechain input"), "{err}");

    // A plugin cannot be keyed from the chain it is in…
    assert!(matches!(
        engine.set_sidechain(on_a, Some(SidechainSource::Chain(a))),
        Err(EngineError::InvalidRoute(_))
    ));
    // …nor from a chain that chain feeds, directly or further down.
    engine
        .add_route(Route::new(
            Source::Chain {
                chain: a,
                channel: 0,
            },
            Dest::Chain {
                chain: b,
                channel: 0,
            },
        ))
        .unwrap();
    engine
        .add_route(Route::new(
            Source::Chain {
                chain: b,
                channel: 0,
            },
            Dest::Chain {
                chain: c,
                channel: 0,
            },
        ))
        .unwrap();
    for downstream in [b, c] {
        let err = engine
            .set_sidechain(on_a, Some(SidechainSource::Chain(downstream)))
            .unwrap_err();
        assert!(err.to_string().contains("feedback loop"), "{err}");
    }
    assert_eq!(
        engine.sidechain(on_a),
        SidechainPatch::None,
        "nothing was left behind"
    );
    // What can be offered as a key is known without trying it.
    assert!(!engine.can_key(a, a));
    assert!(!engine.can_key(a, b) && !engine.can_key(a, c));
    assert!(engine.can_key(b, a) && engine.can_key(c, a) && engine.can_key(c, b));

    // And a chain cannot be fed from a chain its sidechain already feeds.
    let on_c = engine.add_plugin(c, None, &probe_descriptor()).unwrap();
    let d = engine.add_chain("D", 1);
    engine
        .set_sidechain(on_c, Some(SidechainSource::Chain(d)))
        .unwrap();
    let err = engine
        .add_route(Route::new(
            Source::Chain {
                chain: c,
                channel: 0,
            },
            Dest::Chain {
                chain: d,
                channel: 0,
            },
        ))
        .unwrap_err();
    assert!(err.to_string().contains("feedback loop"), "{err}");

    // Moving a keyed plugin into the chain that keys it is refused; moving
    // it anywhere else is fine.
    assert!(engine.move_plugin(on_c, d, 0).is_err());
    assert_eq!(engine.chain_of(on_c), Some(c));
    let e = engine.add_chain("E", 1);
    engine.move_plugin(on_c, e, 0).unwrap();
    assert_eq!(
        engine.sidechain(on_c),
        SidechainPatch::From(SidechainSource::Chain(d))
    );

    // Removing the chain that keys it disconnects the sidechain.
    engine.remove_chain(d).unwrap();
    assert_eq!(engine.sidechain(on_c), SidechainPatch::None);
    // Removing a keyed plugin takes its connections with it.
    engine
        .set_sidechain(on_c, Some(SidechainSource::Hardware(0)))
        .unwrap();
    engine.remove_plugin(on_c).unwrap();
    assert!(!engine
        .routes()
        .iter()
        .any(|r| matches!(r.to, Dest::Sidechain { .. })));

    // A sidechain channel the plugin does not have is refused.
    let err = engine
        .add_route(Route::new(
            Source::Hardware { channel: 0 },
            Dest::Sidechain {
                slot: on_a,
                channel: 1,
            },
        ))
        .unwrap_err();
    assert!(err.to_string().contains("no sidechain channel 2"), "{err}");
}

#[test]
fn sidechain_connections_are_saved_with_the_session() {
    let (mut engine, probe) = engine_with_probe();
    probe.sidechain_inputs.store(2, Ordering::SeqCst);
    let chain = stereo_chain(&mut engine, "Main");
    let slot = engine.add_plugin(chain, None, &probe_descriptor()).unwrap();
    let key = engine.add_chain("Key", 2);
    engine.set_chain_input(key, Some(0)).unwrap();
    engine
        .set_sidechain(slot, Some(SidechainSource::Chain(key)))
        .unwrap();

    let session = engine.to_session();
    assert_eq!(session.version, olh_core::session::SESSION_VERSION);
    let json = session.to_json().unwrap();
    assert!(json.contains("\"sidechain\""), "{json}");

    // Opened while audio is running, the plugin starts with its sidechain:
    // one activation, no restart.
    let (mut other, probe) = engine_with_probe();
    probe.sidechain_inputs.store(2, Ordering::SeqCst);
    let mut rt = other.start(config(2, 2)).unwrap();
    let warnings = other.load_session(Session::from_json(&json).unwrap());
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(
        other.sidechain(slot),
        SidechainPatch::From(SidechainSource::Chain(key))
    );
    assert_eq!(probe.activations.load(Ordering::SeqCst), 1);
    assert_eq!(probe.last_sidechain.load(Ordering::SeqCst), 2);
    assert!(!other.slot(slot).unwrap().is_restarting());
    run_inputs(&mut rt, &[0.25, 0.5], 2);
    assert_eq!(probe.key_peaks[0].load(Ordering::SeqCst), 250);
    assert_eq!(probe.key_peaks[1].load(Ordering::SeqCst), 500);

    // Narrowing the chain narrows the sidechain; connections to channels
    // that are gone are dropped with it.
    probe.sidechain_inputs.store(1, Ordering::SeqCst);
    other.set_chain_channels(chain, 1).unwrap();
    assert_eq!(other.slot(slot).unwrap().sidechain_inputs(), 1);
    assert!(!other
        .routes()
        .iter()
        .any(|r| matches!(r.to, Dest::Sidechain { channel, .. } if channel >= 1)));

    // On a machine where the plugin is missing, its connections are kept.
    let mut without = Engine::new(Box::new(BuiltinLoader));
    let warnings = without.load_session(Session::from_json(&json).unwrap());
    assert!(warnings.iter().any(|w| w.contains("Probe")), "{warnings:?}");
    assert!(without
        .to_session()
        .routes
        .iter()
        .any(|r| matches!(r.to, Dest::Sidechain { .. })));
}

#[test]
fn the_load_timeline_survives_a_control_thread_that_falls_behind() {
    let mut engine = engine();
    stereo_chain(&mut engine, "Main");
    let mut rt = engine.start(config(2, 2)).unwrap();
    // Far more buckets than the queue holds, without a single `idle`.
    run(&mut rt, 0.1, 75 * 5000);
    engine.idle();
    let recorded = engine.load_history().len();
    assert!((4000..=4096).contains(&recorded), "{recorded}");
    // Once drained, recording carries on at full resolution.
    run(&mut rt, 0.1, 75 * 3);
    engine.idle();
    let after = engine.load_history().len();
    assert!(
        after > recorded && after <= recorded + 3,
        "{recorded} -> {after}"
    );
}

#[test]
fn every_plugin_is_metered_on_its_way_in_and_out() {
    let mut engine = engine();
    let chain = stereo_chain(&mut engine, "Main");
    let trim = builtin::descriptor("gain").unwrap();
    let first = engine.add_plugin(chain, None, &trim).unwrap();
    let second = engine.add_plugin(chain, None, &trim).unwrap();
    engine
        .set_param(first, gain::GAIN, gain::db_to_normalized(-6.0))
        .unwrap();
    engine
        .set_param(second, gain::GAIN, gain::db_to_normalized(-12.0))
        .unwrap();
    engine.set_chain_input_gain_db(chain, -3.0).unwrap();
    let mut rt = engine.start(config(2, 2)).unwrap();
    run(&mut rt, 1.0, 4);

    let close = |level: f32, db: f32| (level - db_to_gain(db)).abs() < 1e-3;
    engine.take_meters(chain).unwrap();
    run(&mut rt, 1.0, 2);
    let meters = engine.take_meters(chain).unwrap();
    // In chain order, one entry per plugin, one figure per channel.
    let order: Vec<_> = meters.plugins.iter().map(|p| p.slot).collect();
    assert_eq!(order, [first, second]);
    let (a, b) = (&meters.plugins[0], &meters.plugins[1]);
    assert_eq!((a.input.len(), a.output.len()), (2, 2));
    // The first plugin is given the signal after the input gain, and each
    // plugin's output is the next one's input.
    assert!(close(a.input[0], -3.0), "{a:?}");
    assert!(close(a.output[0], -9.0), "{a:?}");
    assert!(close(b.input[1], -9.0), "{b:?}");
    assert!(close(b.output[1], -21.0), "{b:?}");

    // Reading the meters resets them.
    let again = engine.take_meters(chain).unwrap();
    assert!(again.plugins.iter().all(|p| p.input[0] == 0.0));

    // A bypassed plugin passes its input on, and its meters say so.
    engine.set_bypass(second, true).unwrap();
    run(&mut rt, 1.0, 8);
    engine.take_meters(chain).unwrap();
    run(&mut rt, 1.0, 2);
    let meters = engine.take_meters(chain).unwrap();
    let b = &meters.plugins[1];
    assert!(close(b.input[0], -9.0) && close(b.output[0], -9.0), "{b:?}");

    // Silence in, silence out: nothing is held over.
    run(&mut rt, 0.0, 2);
    engine.take_meters(chain).unwrap();
    run(&mut rt, 0.0, 1);
    let meters = engine.take_meters(chain).unwrap();
    assert!(meters
        .plugins
        .iter()
        .all(|p| p.input.iter().chain(&p.output).all(|l| *l == 0.0)));
}

#[test]
fn the_latency_of_a_chain_is_what_its_plugins_add_and_bypass_keeps_it() {
    let (mut engine, probe) = engine_with_probe();
    let chain = stereo_chain(&mut engine, "Main");
    // Plugins report their latency when they are switched on, so each is
    // added to a running engine.
    let _rt = engine.start(config(2, 2)).unwrap();
    probe.latency.store(64, Ordering::SeqCst);
    let a = engine.add_plugin(chain, None, &probe_descriptor()).unwrap();
    probe.latency.store(128, Ordering::SeqCst);
    let b = engine.add_plugin(chain, None, &probe_descriptor()).unwrap();
    assert_eq!(engine.slot(a).unwrap().latency(), 64);
    assert_eq!(engine.slot(b).unwrap().latency(), 128);
    assert_eq!(engine.chain(chain).unwrap().latency(), 192);
    // A bypassed plugin delays what it passes on by as much as it delays its
    // own output, so the timing never jumps.
    engine.set_bypass(b, true).unwrap();
    assert_eq!(engine.chain(chain).unwrap().latency(), 192);
    engine.set_chain_bypass(chain, true).unwrap();
    assert_eq!(engine.chain(chain).unwrap().latency(), 192);
}

#[test]
fn a_chain_bypass_takes_every_plugin_out_and_leaves_their_own_bypass_alone() {
    let (mut engine, probe) = engine_with_probe();
    let chain = stereo_chain(&mut engine, "Main");
    let mut rt = engine.start(config(2, 2)).unwrap();
    let trim = builtin::descriptor("gain").unwrap();
    let first = engine.add_plugin(chain, None, &trim).unwrap();
    let second = engine.add_plugin(chain, None, &trim).unwrap();
    let latent = engine.add_plugin(chain, None, &probe_descriptor()).unwrap();
    engine
        .set_param(first, gain::GAIN, gain::db_to_normalized(-6.0))
        .unwrap();
    engine
        .set_param(second, gain::GAIN, gain::db_to_normalized(-12.0))
        .unwrap();
    // The second plugin is bypassed on its own.
    engine.set_bypass(second, true).unwrap();
    engine.set_chain_output_gain_db(chain, -3.0).unwrap();
    let out = run(&mut rt, 1.0, 40);
    assert_level(&out[0], db_to_gain(-9.0));
    assert_eq!(engine.chain(chain).unwrap().latency(), 32);
    let _ = probe;

    // Bypassing the chain: no plugin is heard; the gains still apply.
    engine.set_chain_bypass(chain, true).unwrap();
    assert!(engine.chain(chain).unwrap().bypass());
    // It crossfades rather than stepping.
    let first_block = run(&mut rt, 1.0, 1);
    assert!(first_block[0].windows(2).all(|w| w[1] >= w[0] - 1e-6));
    assert!(first_block[0][0] < db_to_gain(-3.0) - 1e-3);
    let out = run(&mut rt, 1.0, 40);
    assert_level(&out[0], db_to_gain(-3.0));
    // A bypassed chain keeps its latency, so nothing downstream shifts.
    assert_eq!(engine.chain(chain).unwrap().latency(), 32);
    // Each plugin keeps its own setting.
    assert!(!engine.slot(first).unwrap().bypass());
    assert!(engine.slot(second).unwrap().bypass());
    assert!(!engine.slot(latent).unwrap().bypass());

    // Back in: the plugins are as they were, the second still bypassed.
    engine.set_chain_bypass(chain, false).unwrap();
    let out = run(&mut rt, 1.0, 40);
    assert_level(&out[0], db_to_gain(-9.0));
    assert_eq!(engine.chain(chain).unwrap().latency(), 32);

    // A plugin added to a bypassed chain is bypassed with it.
    engine.set_chain_bypass(chain, true).unwrap();
    let third = engine.add_plugin(chain, None, &trim).unwrap();
    engine
        .set_param(third, gain::GAIN, gain::db_to_normalized(-24.0))
        .unwrap();
    let out = run(&mut rt, 1.0, 60);
    assert_level(&out[0], db_to_gain(-3.0));
}

#[test]
fn a_chain_bypass_is_saved_recalled_and_controlled() {
    let mut engine = engine();
    let chain = stereo_chain(&mut engine, "Main");
    let other = stereo_chain(&mut engine, "Other");

    // Saved with the session.
    engine.set_chain_bypass(chain, true).unwrap();
    let json = engine.to_session().to_json().unwrap();
    let mut reopened = Engine::new(Box::new(BuiltinLoader));
    reopened.load_session(Session::from_json(&json).unwrap());
    assert!(reopened.chain(chain).unwrap().bypass());
    assert!(!reopened.chain(other).unwrap().bypass());

    // Stored in a snapshot.
    let bypassed = engine.capture_snapshot("Dry");
    engine.set_chain_bypass(chain, false).unwrap();
    engine.recall_snapshot(bypassed).unwrap();
    assert!(engine.chain(chain).unwrap().bypass());

    // A snapshot from before chains could be bypassed leaves it alone.
    let mut session = engine.to_session();
    session.snapshots[0].chains[0].bypass = None;
    engine.load_session(session);
    engine.set_chain_bypass(chain, false).unwrap();
    engine.recall_snapshot(bypassed).unwrap();
    assert!(!engine.chain(chain).unwrap().bypass());

    // A snapshot-safe chain is left alone too.
    engine.set_chain_bypass(chain, true).unwrap();
    let wet = {
        engine.set_chain_bypass(chain, false).unwrap();
        engine.capture_snapshot("Wet")
    };
    engine.set_chain_bypass(chain, true).unwrap();
    engine.set_chain_snapshot_safe(chain, true).unwrap();
    engine.recall_snapshot(wet).unwrap();
    assert!(engine.chain(chain).unwrap().bypass());
    engine.set_chain_snapshot_safe(chain, false).unwrap();

    // A footswitch can toggle it.
    engine.set_mapping(
        MidiTrigger::Cc {
            channel: 0,
            controller: 64,
        },
        ControlTarget::ChainBypass { chain },
    );
    engine.set_chain_bypass(chain, false).unwrap();
    engine.handle_midi(&[0xB0, 64, 127]);
    assert!(engine.chain(chain).unwrap().bypass());
    engine.handle_midi(&[0xB0, 64, 0]);
    assert!(!engine.chain(chain).unwrap().bypass());

    // The mapping goes when the chain goes.
    engine.remove_chain(chain).unwrap();
    assert!(engine.mappings().is_empty());
}

/// Send one impulse on every hardware input at the start of the first
/// block, and return output channel `channel` over `blocks` blocks.
fn impulse_response(rt: &mut RtProcessor, channel: usize, blocks: usize) -> Vec<f32> {
    let inputs = rt.config().inputs;
    let mut response = Vec::with_capacity(blocks * BLOCK);
    for block in 0..blocks {
        let hw_in = rt.begin_block(BLOCK);
        for ch in 0..inputs {
            hw_in.channel_mut(ch).fill(0.0);
            if block == 0 {
                hw_in.channel_mut(ch)[0] = 1.0;
            }
        }
        rt.process_block();
        response.extend_from_slice(rt.output().channel(channel));
    }
    response
}

/// Where a response is not silent, and how loud it is there.
fn arrivals(response: &[f32]) -> Vec<(usize, f32)> {
    response
        .iter()
        .enumerate()
        .filter(|(_, s)| s.abs() > 1e-4)
        .map(|(i, s)| (i, (s * 1000.0).round() / 1000.0))
        .collect()
}

/// Two mono chains on hardware input 1, one with 16 samples of latency,
/// meeting in a bus that plays to output 1.
fn parallel_paths(engine: &mut Engine) -> (ChainId, ChainId, ChainId) {
    let slow = engine.add_chain("Slow", 1);
    engine.set_chain_input(slow, Some(0)).unwrap();
    engine.add_plugin(slow, None, &lag_descriptor(16)).unwrap();
    let fast = engine.add_chain("Fast", 1);
    engine.set_chain_input(fast, Some(0)).unwrap();
    let bus = engine.add_chain("Bus", 1);
    for from in [slow, fast] {
        engine
            .add_route(Route::new(
                Source::Chain {
                    chain: from,
                    channel: 0,
                },
                Dest::Chain {
                    chain: bus,
                    channel: 0,
                },
            ))
            .unwrap();
    }
    engine.set_chain_output(bus, Some(0)).unwrap();
    (slow, fast, bus)
}

#[test]
fn parallel_chains_are_lined_up_where_they_meet() {
    let mut engine = engine();
    let (slow, fast, bus) = parallel_paths(&mut engine);
    assert!(engine.latency_compensation(), "on for a new session");
    let mut rt = engine.start(config(1, 1)).unwrap();

    // The fast path waits for the slow one: one impulse, twice as loud,
    // instead of two that comb-filter.
    let response = impulse_response(&mut rt, 0, 4);
    assert_eq!(arrivals(&response), [(16, 2.0)]);

    let timing = engine.timing();
    let from = |chain| Source::Chain { chain, channel: 0 };
    let into_bus = Dest::Chain {
        chain: bus,
        channel: 0,
    };
    assert_eq!(timing.route_delay(from(fast), into_bus), 16);
    assert_eq!(timing.route_delay(from(slow), into_bus), 0);
    assert_eq!(timing.input_delay(bus), 16);
    assert_eq!(timing.chain(slow).output, 16);
    assert_eq!(timing.chain(bus).input, 16);
    assert_eq!(timing.chain(bus).output, 16);

    // Off: each path arrives when it arrives.
    engine.set_latency_compensation(false);
    run(&mut rt, 0.0, 20);
    let response = impulse_response(&mut rt, 0, 4);
    assert_eq!(arrivals(&response), [(0, 1.0), (16, 1.0)]);
    assert_eq!(engine.timing().route_delay(from(fast), into_bus), 0);
    // The latest path still says when the bus's input arrives.
    assert_eq!(engine.timing().chain(bus).input, 16);

    // And on again.
    engine.set_latency_compensation(true);
    run(&mut rt, 0.0, 20);
    let response = impulse_response(&mut rt, 0, 4);
    assert_eq!(arrivals(&response), [(16, 2.0)]);
}

#[test]
fn hardware_outputs_line_up_what_they_receive() {
    let mut engine = engine();
    let slow = engine.add_chain("Slow", 1);
    engine.set_chain_input(slow, Some(0)).unwrap();
    engine.add_plugin(slow, None, &lag_descriptor(16)).unwrap();
    engine.set_chain_output(slow, Some(0)).unwrap();
    let fast = engine.add_chain("Fast", 1);
    engine.set_chain_input(fast, Some(0)).unwrap();
    engine.set_chain_output(fast, Some(0)).unwrap();
    // A third chain on an output of its own is not made to wait.
    let alone = engine.add_chain("Alone", 1);
    engine.set_chain_input(alone, Some(0)).unwrap();
    engine.set_chain_output(alone, Some(1)).unwrap();
    let mut rt = engine.start(config(1, 2)).unwrap();

    assert_eq!(arrivals(&impulse_response(&mut rt, 0, 4)), [(16, 2.0)]);
    run(&mut rt, 0.0, 4);
    assert_eq!(arrivals(&impulse_response(&mut rt, 1, 4)), [(0, 1.0)]);
}

#[test]
fn compensation_follows_the_plugins_as_they_change() {
    let mut engine = engine();
    let (slow, fast, _bus) = parallel_paths(&mut engine);
    let mut rt = engine.start(config(1, 1)).unwrap();
    assert_eq!(arrivals(&impulse_response(&mut rt, 0, 4)), [(16, 2.0)]);

    // More latency on the fast path: now the slow one waits for it.
    engine.add_plugin(fast, None, &lag_descriptor(40)).unwrap();
    run(&mut rt, 0.0, 20);
    assert_eq!(arrivals(&impulse_response(&mut rt, 0, 4)), [(40, 2.0)]);

    // A bypassed plugin keeps its latency, so bypassing changes nothing.
    let lag = engine.chain(slow).unwrap().slots()[0].id();
    engine.set_bypass(lag, true).unwrap();
    run(&mut rt, 0.0, 20);
    assert_eq!(arrivals(&impulse_response(&mut rt, 0, 4)), [(40, 2.0)]);
    engine.set_chain_bypass(fast, true).unwrap();
    run(&mut rt, 0.0, 20);
    assert_eq!(arrivals(&impulse_response(&mut rt, 0, 4)), [(40, 2.0)]);

    // Removing a plugin takes its latency away again.
    engine.set_chain_bypass(fast, false).unwrap();
    let forty = engine.chain(fast).unwrap().slots()[0].id();
    engine.remove_plugin(forty).unwrap();
    for _ in 0..4 {
        run(&mut rt, 0.0, 5);
        engine.idle();
    }
    assert_eq!(arrivals(&impulse_response(&mut rt, 0, 4)), [(16, 2.0)]);
}

#[test]
fn a_bypassed_plugin_passes_its_input_on_as_late_as_its_output() {
    let mut engine = engine();
    let chain = engine.add_chain("Main", 1);
    engine.set_chain_input(chain, Some(0)).unwrap();
    engine.set_chain_output(chain, Some(0)).unwrap();
    let lag = engine.add_plugin(chain, None, &lag_descriptor(16)).unwrap();
    let mut rt = engine.start(config(1, 1)).unwrap();
    assert_eq!(arrivals(&impulse_response(&mut rt, 0, 4)), [(16, 1.0)]);

    // Bypassed, and in the middle of the crossfade: one impulse, on time.
    engine.set_bypass(lag, true).unwrap();
    assert_eq!(arrivals(&impulse_response(&mut rt, 0, 4)), [(16, 1.0)]);
    run(&mut rt, 0.0, 20);
    assert_eq!(arrivals(&impulse_response(&mut rt, 0, 4)), [(16, 1.0)]);

    // Bypassed, the plugin is fed silence, so what it held for its latency
    // is gone by the time it comes back; and it is fed again before it is
    // faded in, so none of that is heard either way.
    engine.set_bypass(lag, false).unwrap();
    run(&mut rt, 0.5, 20);
    // Bypassed with signal going through, so the plugin is skipped still
    // holding it; then the signal stops.
    engine.set_bypass(lag, true).unwrap();
    run(&mut rt, 0.5, 20);
    run(&mut rt, 0.0, 20);
    engine.set_bypass(lag, false).unwrap();
    let back = run_blocks(&mut rt, 0.0, 12);
    assert!(
        back.iter().all(|s| s.abs() < 1e-6),
        "stale samples came back: {:?}",
        arrivals(&back)
    );
    assert_eq!(arrivals(&impulse_response(&mut rt, 0, 4)), [(16, 1.0)]);
}

#[test]
fn a_key_is_lined_up_with_the_signal_at_the_plugin_it_keys() {
    let (mut engine, probe) = engine_with_probe();
    probe.sidechain_inputs.store(1, Ordering::SeqCst);
    let chain = engine.add_chain("Main", 1);
    engine.set_chain_input(chain, Some(0)).unwrap();
    let before = engine.add_plugin(chain, None, &probe_descriptor()).unwrap();
    engine.add_plugin(chain, None, &lag_descriptor(16)).unwrap();
    let after = engine.add_plugin(chain, None, &probe_descriptor()).unwrap();
    for slot in [before, after] {
        engine
            .set_sidechain(slot, Some(SidechainSource::Hardware(1)))
            .unwrap();
    }
    // Keyed from a chain that is later still: the key is not delayed, and
    // the chain is not held up for it.
    let late = engine.add_chain("Late", 1);
    engine.set_chain_input(late, Some(1)).unwrap();
    engine.add_plugin(late, None, &lag_descriptor(64)).unwrap();
    let _rt = engine.start(config(2, 1)).unwrap();

    let timing = engine.timing();
    let key = |slot| Dest::Sidechain { slot, channel: 0 };
    let input = Source::Hardware { channel: 1 };
    // The probes report 32 samples of latency of their own.
    assert_eq!(timing.route_delay(input, key(before)), 0);
    assert_eq!(timing.route_delay(input, key(after)), 32 + 16);
    engine
        .set_sidechain(after, Some(SidechainSource::Chain(late)))
        .unwrap();
    let timing = engine.timing();
    let from_late = Source::Chain {
        chain: late,
        channel: 0,
    };
    assert_eq!(timing.route_delay(from_late, key(after)), 0);
    assert_eq!(timing.chain(chain).input, 0);
}

#[test]
fn the_compensation_setting_is_saved_with_the_session() {
    let mut engine = engine();
    engine.set_latency_compensation(false);
    let json = engine.to_session().to_json().unwrap();
    let mut reopened = Engine::new(Box::new(BuiltinLoader));
    reopened.load_session(Session::from_json(&json).unwrap());
    assert!(!reopened.latency_compensation());
    // Sessions from before it existed open with it on.
    let old = json.replace("\"latency_compensation\": false,", "");
    assert!(!old.contains("latency_compensation"), "{old}");
    reopened.load_session(Session::from_json(&old).unwrap());
    assert!(reopened.latency_compensation());
}

/// Run `blocks` blocks of a constant input and return all of output 1.
/// Blocks of [`BLOCK`] frames in a second at 48 kHz, rounded up.
const BLOCKS_PER_SECOND: usize = 48_000_usize.div_ceil(BLOCK);

/// BH-025: a delay bypassed in one song was not processed at all, so its
/// echoes of that song stayed in it and were heard when it was engaged in
/// the next. Bypassed, it is fed silence, and comes back empty.
#[test]
fn a_bypassed_delay_comes_back_without_the_last_songs_echoes() {
    use olh_core::builtin::delay;
    let mut engine = engine();
    let chain = engine.add_chain("Vox", 1);
    engine.set_chain_input(chain, Some(0)).unwrap();
    engine.set_chain_output(chain, Some(0)).unwrap();
    let echo = engine
        .add_plugin(chain, None, &builtin::descriptor("delay").unwrap())
        .unwrap();
    engine
        .set_param(echo, delay::TIME, delay::ms_to_normalized(100.0))
        .unwrap();
    let mut rt = engine.start(config(1, 1)).unwrap();
    // Somebody sings into it, and it is bypassed while they still do.
    run(&mut rt, 0.5, BLOCKS_PER_SECOND);
    engine.set_bypass(echo, true).unwrap();
    let bypassed = run_blocks(&mut rt, 0.5, 20);
    assert!(
        bypassed[bypassed.len() - BLOCK..]
            .iter()
            .all(|s| (s - 0.5).abs() < 1e-4),
        "bypassed, the dry signal is heard"
    );

    // Engaged again in a quiet moment a second later, and again after a
    // whole song: either way nothing from before comes out of it.
    for silence in [BLOCKS_PER_SECOND, BLOCKS_PER_SECOND * 30] {
        run(&mut rt, 0.0, silence);
        engine.set_bypass(echo, false).unwrap();
        let back = run_blocks(&mut rt, 0.0, BLOCKS_PER_SECOND / 2);
        assert!(
            back.iter().all(|s| s.abs() < 1e-6),
            "after {silence} blocks, echoes of what was played before came back: {:?}",
            arrivals(&back).first()
        );
        // It still echoes what it hears now.
        let now = run_blocks(&mut rt, 0.5, BLOCKS_PER_SECOND / 2);
        assert!(now.iter().any(|s| s.abs() > 0.4), "the delay is working");
        run(&mut rt, 0.0, BLOCKS_PER_SECOND);
        engine.set_bypass(echo, true).unwrap();
        run(&mut rt, 0.5, 20);
    }
}

fn run_blocks(rt: &mut RtProcessor, input: f32, blocks: usize) -> Vec<f32> {
    let inputs = rt.config().inputs;
    let mut all = Vec::with_capacity(blocks * BLOCK);
    for _ in 0..blocks {
        let hw_in = rt.begin_block(BLOCK);
        for ch in 0..inputs {
            hw_in.channel_mut(ch).fill(input);
        }
        rt.process_block();
        all.extend_from_slice(rt.output().channel(0));
    }
    all
}

#[test]
fn a_change_of_compensation_is_crossfaded_not_stepped() {
    let mut engine = engine();
    parallel_paths(&mut engine);
    let mut rt = engine.start(config(1, 1)).unwrap();
    // A 1 kHz tone: each path alone moves at most about 0.13 a sample.
    let mut n = 0_usize;
    let mut tone = |rt: &mut RtProcessor, blocks: usize| -> Vec<f32> {
        let mut out = Vec::new();
        for _ in 0..blocks {
            let hw_in = rt.begin_block(BLOCK);
            for sample in hw_in.channel_mut(0).iter_mut() {
                *sample = (n as f32 * std::f32::consts::TAU * 1000.0 / 48_000.0).sin();
                n += 1;
            }
            rt.process_block();
            out.extend_from_slice(rt.output().channel(0));
        }
        out
    };
    let largest_step = |samples: &[f32]| {
        samples
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0_f32, f32::max)
    };
    let before = tone(&mut rt, 20);
    let steady = largest_step(&before[64..]);
    // Switching compensation off moves the fast path 16 samples, a third of
    // a cycle: stepped, that is a jump of well over 1 where it happens,
    // which is between the last block before and the first block after.
    engine.set_latency_compensation(false);
    let mut through = vec![*before.last().unwrap()];
    through.extend(tone(&mut rt, 20));
    assert!(
        largest_step(&through) < steady * 1.5,
        "a step of {} against {steady} when the delay changed",
        largest_step(&through)
    );
    engine.set_latency_compensation(true);
    let mut back = vec![*through.last().unwrap()];
    back.extend(tone(&mut rt, 20));
    assert!(
        largest_step(&back) < steady * 1.5,
        "a step of {} against {steady} when the delay changed back",
        largest_step(&back)
    );
}

#[test]
fn a_duplicated_chain_sounds_like_the_original_and_starts_muted() {
    let (mut engine, probe) = engine_with_probe();
    probe.sidechain_inputs.store(1, Ordering::SeqCst);
    let vox = engine.add_chain("Lead Vox", 1);
    engine.set_chain_input(vox, Some(0)).unwrap();
    engine.set_chain_output(vox, Some(0)).unwrap();
    let trim = engine
        .add_plugin(vox, None, &builtin::descriptor("gain").unwrap())
        .unwrap();
    engine
        .set_param(trim, gain::GAIN, gain::db_to_normalized(-6.0))
        .unwrap();
    let keyed = engine.add_plugin(vox, None, &probe_descriptor()).unwrap();
    engine
        .set_sidechain(keyed, Some(SidechainSource::Hardware(1)))
        .unwrap();
    engine.set_bypass(keyed, true).unwrap();
    engine.set_chain_input_gain_db(vox, 3.0).unwrap();
    engine.set_chain_output_gain_db(vox, -2.0).unwrap();
    let after = engine.add_chain("Keys", 2);
    // A plugin elsewhere keyed from the original.
    let ducking = engine.add_plugin(after, None, &probe_descriptor()).unwrap();
    engine
        .set_sidechain(ducking, Some(SidechainSource::Chain(vox)))
        .unwrap();
    let snapshot = engine.capture_snapshot("Verse");
    let mut rt = engine.start(config(2, 2)).unwrap();

    let (copy, warnings) = engine.duplicate_chain(vox).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    let order: Vec<_> = engine.chains().iter().map(|c| c.id()).collect();
    assert_eq!(order, [vox, copy, after], "right after the original");

    let original = engine.chain(vox).unwrap();
    let c = engine.chain(copy).unwrap();
    assert_eq!(c.name(), "Lead Vox copy");
    assert_eq!(c.channels(), 1);
    assert_eq!(c.input_gain_db(), 3.0);
    assert_eq!(c.output_gain_db(), -2.0);
    assert!(c.mute(), "the copy starts muted");
    assert!(!original.mute());
    // The same plugins, with their own ids, settings and bypass.
    assert_eq!(c.slots().len(), 2);
    let (copied_trim, copied_probe) = (c.slots()[0].id(), c.slots()[1].id());
    assert!(copied_trim != trim && copied_probe != keyed);
    assert!(engine.slot(copied_trim).unwrap().is_active());
    assert_eq!(
        engine.param_value(copied_trim, gain::GAIN),
        Some(gain::db_to_normalized(-6.0))
    );
    assert!(engine.slot(copied_probe).unwrap().bypass());
    // Fed from the same input, playing to the same output, keyed the same.
    assert_eq!(engine.chain_input(copy), HardwarePatch::Consecutive(0));
    assert_eq!(engine.chain_output(copy), HardwarePatch::Consecutive(0));
    assert_eq!(
        engine.sidechain(copied_probe),
        SidechainPatch::From(SidechainSource::Hardware(1))
    );
    // ...and switched on with its sidechain from the start.
    assert_eq!(probe.last_sidechain.load(Ordering::SeqCst), 1);
    // A plugin elsewhere that the original keys keeps its one key.
    assert_eq!(
        engine.sidechain(ducking),
        SidechainPatch::From(SidechainSource::Chain(vox))
    );

    // Muted, nothing changes in what is heard.
    let out = run(&mut rt, 1.0, 40);
    assert_level(&out[0], db_to_gain(3.0 - 6.0 - 2.0));
    // Unmuted, it doubles the original exactly.
    engine.set_chain_mute(copy, false).unwrap();
    let out = run(&mut rt, 1.0, 40);
    assert_level(&out[0], 2.0 * db_to_gain(3.0 - 6.0 - 2.0));

    // Snapshots from before leave the copy alone.
    engine.set_chain_mute(copy, true).unwrap();
    engine.recall_snapshot(snapshot).unwrap();
    assert!(engine.chain(copy).unwrap().mute());

    // A second copy gets a name of its own, and both survive a save.
    let (second, _) = engine.duplicate_chain(vox).unwrap();
    assert_eq!(engine.chain(second).unwrap().name(), "Lead Vox copy 2");
    let session = engine.to_session();
    assert_eq!(session.chains.len(), 4);
    drop(rt);
    engine.stop().unwrap();
}

#[test]
fn a_chain_with_a_missing_plugin_duplicates_with_its_saved_settings() {
    let mut engine = engine();
    let chain = engine.add_chain("Odd", 2);
    engine.add_plugin(chain, None, &probe_descriptor()).unwrap();
    // Reopened where the probe is not installed: it is a placeholder that
    // keeps its saved state.
    let json = engine.to_session().to_json().unwrap();
    let mut elsewhere = Engine::new(Box::new(BuiltinLoader));
    elsewhere.load_session(Session::from_json(&json).unwrap());
    let (copy, warnings) = elsewhere.duplicate_chain(chain).unwrap();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    let slot = &elsewhere.chain(copy).unwrap().slots()[0];
    assert!(!slot.is_loaded());
    let saved = elsewhere.to_session();
    let original_state = &saved.chains[0].slots[0].state;
    let copied_state = &saved.chains[1].slots[0].state;
    assert!(original_state.is_some());
    assert_eq!(original_state, copied_state);

    assert!(matches!(
        elsewhere.duplicate_chain(ChainId(9999)),
        Err(EngineError::NoSuchChain(_))
    ));
}

// --- several cores ----------------------------------------------------------

/// A session with every kind of dependency between chains: two inputs, a
/// chain with latency, a plain one, one whose ducker is keyed from another
/// chain, a bus fed by two of them (compensated) and outputs from the bus
/// and the keyed chain.
fn tangled_session(engine: &mut Engine) {
    let vox = engine.add_chain("Vox", 1);
    engine.set_chain_input(vox, Some(0)).unwrap();
    engine.add_plugin(vox, None, &lag_descriptor(16)).unwrap();
    let gtr = engine.add_chain("Gtr", 1);
    engine.set_chain_input(gtr, Some(1)).unwrap();
    let trim = engine
        .add_plugin(gtr, None, &builtin::descriptor("gain").unwrap())
        .unwrap();
    engine.set_param(trim, gain::GAIN, 0.4).unwrap();
    let keys = engine.add_chain("Keys", 1);
    engine.set_chain_input(keys, Some(1)).unwrap();
    let duck = engine
        .add_plugin(keys, None, &builtin::descriptor("ducker").unwrap())
        .unwrap();
    engine
        .set_sidechain(duck, Some(SidechainSource::Chain(vox)))
        .unwrap();
    let bus = engine.add_chain("Bus", 1);
    for from in [vox, gtr] {
        engine
            .add_route(Route::new(
                Source::Chain {
                    chain: from,
                    channel: 0,
                },
                Dest::Chain {
                    chain: bus,
                    channel: 0,
                },
            ))
            .unwrap();
    }
    engine.set_chain_output(bus, Some(0)).unwrap();
    engine.set_chain_output(keys, Some(1)).unwrap();
    // Three more that only read the hardware, to give helpers work.
    for name in ["Pad", "Bass", "Drums"] {
        let chain = engine.add_chain(name, 1);
        engine.set_chain_input(chain, Some(0)).unwrap();
        engine.set_chain_output(chain, Some(1)).unwrap();
        engine.set_chain_output_gain_db(chain, -12.0).unwrap();
    }
}

/// Feed both inputs something that moves, and record both outputs.
fn record(rt: &mut RtProcessor, blocks: usize) -> Vec<f32> {
    let mut recorded = Vec::new();
    let mut n = 0_usize;
    for _ in 0..blocks {
        let hw_in = rt.begin_block(BLOCK);
        for i in 0..BLOCK {
            let t = (n + i) as f32;
            hw_in.channel_mut(0)[i] = (t * 0.031).sin() * 0.5;
            hw_in.channel_mut(1)[i] = if (n + i) % 1500 < 700 { 0.3 } else { -0.2 };
        }
        n += BLOCK;
        rt.process_block();
        recorded.extend_from_slice(rt.output().channel(0));
        recorded.extend_from_slice(rt.output().channel(1));
    }
    recorded
}

#[test]
fn chains_on_several_threads_sound_exactly_like_chains_on_one() {
    let mut serial = engine();
    tangled_session(&mut serial);
    let mut rt = serial.start(config(2, 2)).unwrap();
    let expected = record(&mut rt, 400);
    assert!(expected.iter().any(|s| s.abs() > 0.1));

    for helpers in [1, 3, 7] {
        let mut parallel = engine();
        tangled_session(&mut parallel);
        let mut rt = parallel.start(config(2, 2)).unwrap();
        rt.start_helpers(helpers, None);
        assert_eq!(rt.helpers(), helpers);
        assert_eq!(parallel.stats().threads, helpers + 1);
        // Bit for bit: every chain does the same sums in the same order,
        // whichever thread does them.
        assert_eq!(record(&mut rt, 400), expected, "with {helpers} helpers");
    }
}

#[test]
fn chains_that_do_not_feed_each_other_are_processed_at_the_same_time() {
    let (mut engine, probe) = engine_with_probe();
    for name in ["A", "B", "C", "D"] {
        let chain = engine.add_chain(name, 1);
        engine.set_chain_input(chain, Some(0)).unwrap();
        engine.set_chain_output(chain, Some(0)).unwrap();
        engine.add_plugin(chain, None, &probe_descriptor()).unwrap();
    }
    let mut rt = engine.start(config(1, 1)).unwrap();
    rt.start_helpers(3, None);
    probe.work_micros.store(300, Ordering::SeqCst);
    probe.trace.store(true, Ordering::SeqCst);
    let out = run(&mut rt, 0.25, 40);
    assert_level(&out[0], 1.0);

    let traces = probe.traces.lock().unwrap().clone();
    assert_eq!(traces.len(), 4 * 40);
    let threads: std::collections::HashSet<_> = traces.iter().map(|t| t.0).collect();
    assert!(threads.len() > 1, "only one thread processed chains");
    let overlapping = traces
        .iter()
        .any(|a| traces.iter().any(|b| a.0 != b.0 && a.1 < b.2 && b.1 < a.2));
    assert!(overlapping, "no two chains were ever processed at once");
}

#[test]
fn a_chain_waits_for_the_chains_it_reads() {
    let (mut engine, probe) = engine_with_probe();
    // Slow sources: if the bus did not wait for them it would read a
    // buffer that is still being written, or last block's.
    let bus = engine.add_chain("Bus", 1);
    engine.set_chain_output(bus, Some(0)).unwrap();
    for name in ["A", "B", "C"] {
        let chain = engine.add_chain(name, 1);
        engine.set_chain_input(chain, Some(0)).unwrap();
        engine.add_plugin(chain, None, &probe_descriptor()).unwrap();
        // Applied after the plugin: a bus reading early would miss it.
        engine.set_chain_output_gain_db(chain, -6.0).unwrap();
        engine
            .add_route(Route::new(
                Source::Chain { chain, channel: 0 },
                Dest::Chain {
                    chain: bus,
                    channel: 0,
                },
            ))
            .unwrap();
    }
    probe.work_micros.store(300, Ordering::SeqCst);
    let mut rt = engine.start(config(1, 1)).unwrap();
    rt.start_helpers(3, None);
    for n in 0..200 {
        // A different level every block shows a stale read at once.
        let level = (n % 7) as f32 * 0.1;
        let hw_in = rt.begin_block(BLOCK);
        hw_in.channel_mut(0).fill(level);
        rt.process_block();
        assert_level(rt.output().channel(0), level * db_to_gain(-6.0) * 3.0);
    }
}

#[test]
fn helpers_follow_edits_and_stop_cleanly() {
    let mut engine = engine();
    let mut chains: Vec<ChainId> = (0..4)
        .map(|i| stereo_chain(&mut engine, &format!("Chain {i}")))
        .collect();
    let mut rt = engine.start(config(2, 2)).unwrap();
    rt.start_helpers(3, None);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_audio = stop.clone();
    let audio = std::thread::spawn(move || {
        let mut blocks = 0_usize;
        while !stop_audio.load(Ordering::Relaxed) {
            let hw_in = rt.begin_block(BLOCK);
            hw_in.channel_mut(0).fill(0.5);
            hw_in.channel_mut(1).fill(0.5);
            rt.process_block();
            assert!(rt.output().channel(0).iter().all(|s| s.is_finite()));
            blocks += 1;
        }
        // The helpers stop with the processor.
        drop(rt);
        blocks
    });

    let trim = builtin::descriptor("gain").unwrap();
    for round in 0..150 {
        let chain = stereo_chain(&mut engine, &format!("Extra {round}"));
        engine.add_plugin(chain, None, &trim).unwrap();
        if round % 3 == 0 {
            engine
                .add_route(Route::new(
                    Source::Chain {
                        chain: chains[0],
                        channel: 0,
                    },
                    Dest::Chain { chain, channel: 1 },
                ))
                .unwrap();
        }
        chains.push(chain);
        if chains.len() > 8 {
            let gone = chains.remove(1);
            engine.remove_chain(gone).unwrap();
        }
        engine.idle();
    }
    std::thread::sleep(Duration::from_millis(20));
    engine.idle();
    stop.store(true, Ordering::Relaxed);
    assert!(audio.join().unwrap() > 0);
    engine.stop().unwrap();
}

/// Helpers say they are on efficiency cores, the device's thread that it
/// is on a performance core.
fn helpers_are_on_efficiency_cores() -> Option<olh_core::CoreKind> {
    let current = std::thread::current();
    if current
        .name()
        .is_some_and(|name| name.starts_with("olh-audio-helper"))
    {
        Some(olh_core::CoreKind::Efficiency)
    } else {
        Some(olh_core::CoreKind::Performance)
    }
}

#[test]
fn the_kind_of_core_each_block_ran_on_is_recorded() {
    let (mut engine, probe) = engine_with_probe();
    for name in ["A", "B", "C", "D"] {
        let chain = engine.add_chain(name, 1);
        engine.set_chain_input(chain, Some(0)).unwrap();
        engine.add_plugin(chain, None, &probe_descriptor()).unwrap();
    }
    probe.work_micros.store(50, Ordering::SeqCst);
    let mut rt = engine.start(config(1, 1)).unwrap();
    rt.set_core_probe(Some(helpers_are_on_efficiency_cores));

    // On one thread: all on a performance core. 75 blocks fill a bucket.
    run(&mut rt, 0.1, 75);
    engine.idle();
    let last = *engine.load_history().points().last().unwrap();
    assert_eq!(last.efficiency, Some(0.0));

    // With helpers, the blocks they took part in count as efficiency.
    rt.start_helpers(3, None);
    run(&mut rt, 0.1, 75);
    engine.idle();
    let last = *engine.load_history().points().last().unwrap();
    assert!(last.efficiency.unwrap() > 0.0, "{last:?}");

    // Without a probe, nothing is known.
    rt.set_core_probe(None);
    run(&mut rt, 0.1, 75);
    engine.idle();
    let last = *engine.load_history().points().last().unwrap();
    assert_eq!(last.efficiency, None);
}

#[test]
fn a_single_chain_or_a_line_of_chains_never_wakes_a_helper() {
    let (mut engine, probe) = engine_with_probe();
    // A line: each chain reads the one before.
    let mut previous: Option<ChainId> = None;
    for name in ["A", "B", "C"] {
        let chain = engine.add_chain(name, 1);
        engine.add_plugin(chain, None, &probe_descriptor()).unwrap();
        match previous {
            None => engine.set_chain_input(chain, Some(0)).unwrap(),
            Some(from) => {
                engine
                    .add_route(Route::new(
                        Source::Chain {
                            chain: from,
                            channel: 0,
                        },
                        Dest::Chain { chain, channel: 0 },
                    ))
                    .unwrap();
            }
        }
        previous = Some(chain);
    }
    engine.set_chain_output(previous.unwrap(), Some(0)).unwrap();
    let mut rt = engine.start(config(1, 1)).unwrap();
    rt.start_helpers(3, None);
    probe.trace.store(true, Ordering::SeqCst);
    let out = run(&mut rt, 0.25, 10);
    assert_level(&out[0], 0.25);
    let threads: std::collections::HashSet<_> =
        probe.traces.lock().unwrap().iter().map(|t| t.0).collect();
    assert_eq!(threads.len(), 1, "a helper was woken for nothing");
}

// --- plugins and chain widths -------------------------------------------------

/// A probe that says it is stereo only, an engine running, and a stereo
/// chain and an 8-channel one.
fn stereo_only_probe() -> (Engine, Arc<Probe>, RtProcessor, ChainId, ChainId) {
    let (mut engine, probe) = engine_with_probe();
    *probe.widths.lock().unwrap() = Some(Widths::of([2]));
    let vox = stereo_chain(&mut engine, "Vox");
    let surround = engine.add_chain("Surround", 8);
    let rt = engine.start(config(2, 2)).unwrap();
    (engine, probe, rt, vox, surround)
}

#[test]
fn a_plugin_is_only_added_to_a_chain_of_a_width_it_takes() {
    let (mut engine, probe, _rt, vox, surround) = stereo_only_probe();
    let err = engine
        .add_plugin(surround, None, &probe_descriptor())
        .unwrap_err();
    assert!(matches!(err, EngineError::Width(_)));
    assert_eq!(
        err.to_string(),
        "Probe is stereo only: it can't go on Surround, which has 8 channels."
    );
    assert!(engine.chain(surround).unwrap().slots().is_empty());
    assert_eq!(probe.activations.load(Ordering::SeqCst), 0);

    // On a stereo chain it goes in and runs, and says what it takes.
    let slot = engine.add_plugin(vox, None, &probe_descriptor()).unwrap();
    let slot = engine.slot(slot).unwrap();
    assert!(slot.is_active());
    assert_eq!(slot.widths(), Some(Widths::of([2])));
    assert_eq!(slot.descriptor().widths, Some(Widths::of([2])));
    assert!(slot.fits(2) && !slot.fits(8));
}

#[test]
fn a_plugin_cannot_be_moved_onto_a_chain_of_another_width() {
    let (mut engine, probe, _rt, vox, surround) = stereo_only_probe();
    let slot = engine.add_plugin(vox, None, &probe_descriptor()).unwrap();
    let activations = probe.activations.load(Ordering::SeqCst);
    let err = engine.move_plugin(slot, surround, 0).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Probe is stereo only: it can't go on Surround, which has 8 channels."
    );
    // Where it was, still running, never restarted.
    assert_eq!(engine.chain_of(slot), Some(vox));
    assert!(engine.slot(slot).unwrap().is_active());
    assert_eq!(probe.activations.load(Ordering::SeqCst), activations);

    // Onto another stereo chain it goes.
    let keys = stereo_chain(&mut engine, "Keys");
    engine.move_plugin(slot, keys, 0).unwrap();
    assert_eq!(engine.chain_of(slot), Some(keys));
}

#[test]
fn a_chain_cannot_take_a_width_one_of_its_plugins_cannot() {
    let (mut engine, probe, _rt, vox, _) = stereo_only_probe();
    let slot = engine.add_plugin(vox, None, &probe_descriptor()).unwrap();
    engine
        .add_plugin(vox, None, &builtin::descriptor("gain").unwrap())
        .unwrap();
    let err = engine.set_chain_channels(vox, 8).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Vox can't be 8 channels: Probe is stereo only."
    );
    let err = engine.set_chain_channels(vox, 1).unwrap_err();
    assert_eq!(err.to_string(), "Vox can't be mono: Probe is stereo only.");
    assert_eq!(engine.chain(vox).unwrap().channels(), 2);
    assert!(engine.slot(slot).unwrap().is_active());
    assert_eq!(probe.activations.load(Ordering::SeqCst), 1);

    // Two that cannot are both named.
    engine.add_plugin(vox, None, &probe_descriptor()).unwrap();
    let err = engine.set_chain_channels(vox, 8).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Vox can't be 8 channels: Probe is stereo only, and Probe is stereo only."
    );
    // Without them, the trim alone goes to any width.
    for slot in engine
        .chain(vox)
        .unwrap()
        .slots()
        .iter()
        .map(|s| s.id())
        .collect::<Vec<_>>()
    {
        if engine.slot(slot).unwrap().descriptor().id == "test.probe" {
            engine.remove_plugin(slot).unwrap();
        }
    }
    engine.set_chain_channels(vox, 8).unwrap();
}

#[test]
fn a_session_with_a_plugin_on_the_wrong_width_opens_with_it_not_running() {
    // Saved where the probe still took any width.
    let (mut engine, probe) = engine_with_probe();
    let surround = engine.add_chain("Surround", 8);
    let slot = engine
        .add_plugin(surround, None, &probe_descriptor())
        .unwrap();
    engine.set_param(slot, 0, 0.3).unwrap();
    let session = Session::from_json(&engine.to_session().to_json().unwrap()).unwrap();

    // Now it says it is stereo only.
    *probe.widths.lock().unwrap() = Some(Widths::of([2]));
    let mut engine = Engine::new(Box::new(TestLoader {
        probe: probe.clone(),
        builtin: BuiltinLoader,
    }));
    let warnings = engine.load_session(session.clone());
    assert_eq!(
        warnings,
        vec![
            "Probe on Surround is not running: it is stereo only, and the chain has 8 channels"
                .to_string()
        ]
    );
    let slot = &engine.chain(surround).unwrap().slots()[0];
    assert!(slot.is_loaded());
    assert_eq!(
        slot.error(),
        Some("Not running: it is stereo only, and the chain has 8 channels")
    );
    // Starting audio does not run it either, and saving keeps it.
    let _rt = engine.start(config(2, 2)).unwrap();
    let slot = &engine.chain(surround).unwrap().slots()[0];
    assert!(!slot.is_active());
    assert!(slot.error().unwrap().contains("stereo only"));
    assert_eq!(probe.activations.load(Ordering::SeqCst), 0);
    let saved = engine.to_session();
    assert_eq!(saved.chains[0].slots.len(), 1);

    // Made stereo, the chain runs it.
    let id = engine.chain(surround).unwrap().slots()[0].id();
    engine.set_chain_channels(surround, 2).unwrap();
    let slot = engine.slot(id).unwrap();
    assert!(slot.is_active(), "{:?}", slot.error());
    assert_eq!(slot.error(), None);
}

#[test]
fn a_plugin_that_does_not_say_its_widths_is_tried() {
    // The probe says nothing by default: the engine lets it try any width.
    let (mut engine, probe) = engine_with_probe();
    let surround = engine.add_chain("Surround", 8);
    let _rt = engine.start(config(2, 2)).unwrap();
    let slot = engine
        .add_plugin(surround, None, &probe_descriptor())
        .unwrap();
    assert!(engine.slot(slot).unwrap().is_active());
    assert_eq!(probe.last_channels.load(Ordering::SeqCst), 8);
    assert!(engine.slot(slot).unwrap().fits(5));
}

// --- copying a plugin -----------------------------------------------------------

#[test]
fn a_copied_plugin_has_the_same_settings_wherever_it_goes() {
    let mut engine = engine();
    let vox = stereo_chain(&mut engine, "Vox");
    let keys = stereo_chain(&mut engine, "Keys");
    let _rt = engine.start(config(2, 2)).unwrap();
    let trim = builtin::descriptor("gain").unwrap();
    let first = engine.add_plugin(vox, None, &trim).unwrap();
    let second = engine.add_plugin(vox, None, &trim).unwrap();
    engine
        .set_param(first, gain::GAIN, gain::db_to_normalized(-9.0))
        .unwrap();
    engine.set_bypass(first, true).unwrap();
    engine.set_slot_snapshot_safe(first, true).unwrap();

    // Beside itself in its own chain...
    let beside = engine.copy_plugin(first, vox, 1).unwrap();
    let order: Vec<_> = engine
        .chain(vox)
        .unwrap()
        .slots()
        .iter()
        .map(|s| s.id())
        .collect();
    assert_eq!(order, vec![first, beside, second]);
    // ...and onto another chain.
    let across = engine.copy_plugin(first, keys, 0).unwrap();
    assert_eq!(engine.chain_of(across), Some(keys));
    for copy in [beside, across] {
        let value = engine.param_value(copy, gain::GAIN).unwrap();
        assert!((value - gain::db_to_normalized(-9.0)).abs() < 1e-9);
        let slot = engine.slot(copy).unwrap();
        assert!(slot.bypass() && slot.snapshot_safe() && slot.is_active());
    }
    // The original is where it was, as it was.
    assert_eq!(engine.chain_of(first), Some(vox));
    assert!(engine.slot(first).unwrap().bypass());
}

#[test]
fn a_copy_goes_only_onto_a_chain_of_a_width_it_takes() {
    let (mut engine, _probe, _rt, vox, surround) = stereo_only_probe();
    let slot = engine.add_plugin(vox, None, &probe_descriptor()).unwrap();
    let err = engine.copy_plugin(slot, surround, 0).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Probe is stereo only: it can't go on Surround, which has 8 channels."
    );
    assert!(engine.chain(surround).unwrap().slots().is_empty());
}

#[test]
fn a_copy_keeps_its_key_unless_that_would_feed_back() {
    let mut engine = engine();
    let vox = stereo_chain(&mut engine, "Vox");
    let keys = stereo_chain(&mut engine, "Keys");
    let pads = stereo_chain(&mut engine, "Pads");
    let ducker = builtin::descriptor("ducker").unwrap();
    let duck = engine.add_plugin(keys, None, &ducker).unwrap();
    engine
        .set_sidechain(duck, Some(SidechainSource::Chain(vox)))
        .unwrap();
    let on_pads = engine.copy_plugin(duck, pads, 0).unwrap();
    assert_eq!(
        engine.sidechain(on_pads),
        SidechainPatch::From(SidechainSource::Chain(vox))
    );
    // Onto the chain that keys it, the key would feed the chain itself.
    let on_vox = engine.copy_plugin(duck, vox, 0).unwrap();
    assert_eq!(engine.sidechain(on_vox), SidechainPatch::None);
    // The original keeps its key either way.
    assert_eq!(
        engine.sidechain(duck),
        SidechainPatch::From(SidechainSource::Chain(vox))
    );
}

// --- one chain feeding another ----------------------------------------------------

#[test]
fn a_chain_can_feed_another_from_its_input() {
    let mut engine = engine();
    let vox = engine.add_chain("Vox", 1);
    engine.set_chain_input(vox, Some(0)).unwrap();
    let keys = engine.add_chain("Keys", 2);
    engine.set_chain_input(keys, Some(0)).unwrap();
    let bus = engine.add_chain("Bus", 2);
    engine.set_chain_output(bus, Some(0)).unwrap();
    let mono_bus = engine.add_chain("Mono bus", 1);

    engine.set_chain_feed(bus, vox, true).unwrap();
    engine.set_chain_feed(bus, keys, true).unwrap();
    assert_eq!(engine.chain_feeds(bus), vec![vox, keys]);
    // Keys into a mono chain: both sides, summed at -6 dB.
    engine.set_chain_feed(mono_bus, keys, true).unwrap();
    let summed: Vec<f32> = engine
        .routes()
        .iter()
        .filter(|r| {
            r.to == Dest::Chain {
                chain: mono_bus,
                channel: 0,
            }
        })
        .map(|r| r.gain_db)
        .collect();
    assert_eq!(summed, vec![-6.0, -6.0]);

    // The mono voice reaches both sides of the bus; the keys add to it.
    let mut rt = engine.start(config(2, 2)).unwrap();
    let out = run_inputs(&mut rt, &[0.25, 0.25], 4);
    assert_level(&out[0], 0.25 + 0.25);
    assert_level(&out[1], 0.25 + 0.25);

    // Off again: only that feed goes.
    engine.set_chain_feed(bus, vox, false).unwrap();
    assert_eq!(engine.chain_feeds(bus), vec![keys]);
    let out = run_inputs(&mut rt, &[0.25, 0.25], 4);
    assert_level(&out[0], 0.25);
}

#[test]
fn a_chain_cannot_feed_what_feeds_it() {
    let mut engine = engine();
    let a = engine.add_chain("A", 2);
    let b = engine.add_chain("B", 2);
    engine.set_chain_feed(b, a, true).unwrap();
    let err = engine.set_chain_feed(a, b, true).unwrap_err();
    assert_eq!(
        err.to_string(),
        "invalid route: B is fed from A: feeding it back would make a loop"
    );
    let err = engine.set_chain_feed(a, a, true).unwrap_err();
    assert!(err.to_string().contains("can't feed itself"), "{err}");
    // Nothing changed.
    assert_eq!(engine.chain_feeds(a), Vec::<ChainId>::new());
    assert_eq!(engine.chain_feeds(b), vec![a]);
    // Stopping a feed that is not there is harmless.
    engine.set_chain_feed(a, b, false).unwrap();
}

// --- mono in, stereo out ------------------------------------------------------

/// A mono in, stereo out chain fed from hardware input 2, playing to 1-2.
fn mono_in_chain(engine: &mut Engine, name: &str) -> ChainId {
    let chain = engine.add_chain(name, 2);
    engine.set_chain_shape(chain, Shape::mono_in(2)).unwrap();
    engine.set_chain_input(chain, Some(1)).unwrap();
    engine.set_chain_output(chain, Some(0)).unwrap();
    chain
}

fn ran(probe: &Probe, name: &str, input: usize, output: usize) -> bool {
    probe
        .shapes
        .lock()
        .unwrap()
        .contains(&(name.to_string(), input, output))
}

#[test]
fn a_mono_in_chain_runs_mono_up_to_its_stereo_point_then_stereo() {
    let (mut engine, probe) = engine_with_probe();
    let vox = mono_in_chain(&mut engine, "Vox");
    // One hardware input: the second.
    assert_eq!(engine.chain_input(vox), HardwarePatch::Consecutive(1));
    assert_eq!(engine.chain(vox).unwrap().input_channels(), 1);
    let mut rt = engine.start(config(2, 2)).unwrap();

    // Turning stereo at the output: every plugin mono, then the signal on
    // both sides. What is on the first input is not its input.
    engine
        .add_plugin(vox, None, &shape_plugin("Gate", "1.no.2"))
        .unwrap();
    assert_eq!(engine.chain(vox).unwrap().stereo_from(), None);
    settle(&mut engine, &mut rt);
    let out = run_inputs(&mut rt, &[0.9, 0.25], 2);
    assert_level(&out[0], 0.5);
    assert_level(&out[1], 0.5);
    assert!(ran(&probe, "Gate", 1, 1));

    // A plugin that widens, put at the end of a chain mono all the way, is
    // where it turns stereo, and widens the signal itself.
    let verb = engine
        .add_plugin(vox, None, &shape_plugin("Verb", "2.yes.1"))
        .unwrap();
    assert_eq!(engine.chain(vox).unwrap().stereo_from(), Some(verb));
    settle(&mut engine, &mut rt);
    let out = run_inputs(&mut rt, &[0.9, 0.25], 2);
    assert_level(&out[0], 0.5);
    assert_level(&out[1], 0.25);
    assert!(ran(&probe, "Verb", 1, 2));

    // After it, stereo.
    engine
        .add_plugin(vox, None, &shape_plugin("Imager", "2.no.2"))
        .unwrap();
    assert_eq!(engine.chain(vox).unwrap().stereo_from(), Some(verb));
    settle(&mut engine, &mut rt);
    let out = run_inputs(&mut rt, &[0.9, 0.25], 2);
    assert_level(&out[0], 1.0);
    assert_level(&out[1], 0.5);
    assert!(ran(&probe, "Imager", 2, 2));

    drop(rt);
    engine.stop().unwrap();
}

#[test]
fn a_stereo_plugin_in_the_mono_part_turns_the_chain_stereo_there() {
    let (mut engine, probe) = engine_with_probe();
    let vox = mono_in_chain(&mut engine, "Vox");
    let mut rt = engine.start(config(2, 2)).unwrap();
    engine
        .add_plugin(vox, None, &shape_plugin("EQ", "1-2.no.2"))
        .unwrap();
    settle(&mut engine, &mut rt);
    assert!(ran(&probe, "EQ", 1, 1));

    // Stereo only, without widening: put first, it is where the chain turns
    // stereo, and the host copies the signal to both sides before it. The
    // EQ after it is restarted stereo.
    let chorus = engine
        .add_plugin(vox, Some(0), &shape_plugin("Chorus", "2.no.1"))
        .unwrap();
    assert_eq!(engine.chain(vox).unwrap().stereo_from(), Some(chorus));
    settle(&mut engine, &mut rt);
    assert!(ran(&probe, "Chorus", 2, 2));
    assert!(ran(&probe, "EQ", 2, 2));
    let out = run_inputs(&mut rt, &[0.9, 0.25], 2);
    assert_level(&out[0], 0.5);
    assert_level(&out[1], 0.5);

    // Turning stereo at the output instead is refused: the chorus would be
    // mono. Leaving it to the chorus's place, the EQ can be put first.
    assert!(matches!(
        engine.set_stereo_from(vox, None),
        Err(EngineError::Width(_))
    ));
    drop(rt);
    engine.stop().unwrap();
}

#[test]
fn plugins_that_cannot_run_where_they_would_go_are_refused() {
    let (mut engine, _probe) = engine_with_probe();
    let vox = mono_in_chain(&mut engine, "Vox");
    let gate = engine
        .add_plugin(vox, None, &shape_plugin("Gate", "1.no.2"))
        .unwrap();
    let verb = engine
        .add_plugin(vox, None, &shape_plugin("Verb", "2.yes.1"))
        .unwrap();

    // Mono only, after the stereo point.
    let err = engine
        .add_plugin(vox, None, &shape_plugin("De-esser", "1.no.1"))
        .unwrap_err();
    assert!(matches!(err, EngineError::Width(_)));
    assert!(err.to_string().contains("mono only"), "{err}");
    // Stereo only, first: it would turn the chain stereo before the gate.
    let err = engine
        .add_plugin(vox, Some(0), &shape_plugin("Chorus", "2.no.1"))
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "Chorus can't go there on Vox: Gate is mono only, and from the stereo point on the \
         chain is stereo."
    );
    // The gate moved after the reverb would be stereo.
    assert!(engine.move_plugin(gate, vox, 1).is_err());
    // Turning stereo at the gate, or making the chain stereo, would too.
    assert!(engine.set_stereo_from(vox, Some(gate)).is_err());
    assert!(engine.set_chain_shape(vox, Shape::even(2)).is_err());
    // Nothing changed.
    let chain = engine.chain(vox).unwrap();
    assert_eq!(chain.slots().len(), 2);
    assert_eq!(chain.stereo_from(), Some(verb));
    assert_eq!(chain.shape(), Shape::mono_in(2));
}

#[test]
fn removing_the_plugin_a_chain_turns_stereo_at_passes_that_on() {
    let (mut engine, _probe) = engine_with_probe();
    let vox = mono_in_chain(&mut engine, "Vox");
    engine
        .add_plugin(vox, None, &shape_plugin("EQ", "1-2.no.2"))
        .unwrap();
    let verb = engine
        .add_plugin(vox, None, &shape_plugin("Verb", "2.yes.1"))
        .unwrap();
    let imager = engine
        .add_plugin(vox, None, &shape_plugin("Imager", "1-2.no.1"))
        .unwrap();
    engine.remove_plugin(verb).unwrap();
    assert_eq!(engine.chain(vox).unwrap().stereo_from(), Some(imager));
    engine.remove_plugin(imager).unwrap();
    assert_eq!(engine.chain(vox).unwrap().stereo_from(), None);
}

#[test]
fn a_mono_in_chain_is_saved_duplicated_and_reshaped() {
    let (mut engine, probe) = engine_with_probe();
    let vox = mono_in_chain(&mut engine, "Vox");
    engine
        .add_plugin(vox, None, &shape_plugin("EQ", "1-2.no.2"))
        .unwrap();
    engine
        .add_plugin(vox, None, &shape_plugin("Verb", "2.yes.1"))
        .unwrap();
    let point_name = |engine: &Engine, chain: ChainId| {
        let chain = engine.chain(chain).unwrap();
        let point = chain.stereo_from()?;
        chain
            .slots()
            .iter()
            .find(|s| s.id() == point)
            .map(|s| s.descriptor().name.clone())
    };

    // Saved and opened again: the same shape, turning stereo at the reverb.
    let session = engine.to_session();
    let mut opened = Engine::new(Box::new(TestLoader {
        probe: probe.clone(),
        builtin: BuiltinLoader,
    }));
    let warnings = opened.load_session(session);
    assert!(warnings.is_empty(), "{warnings:?}");
    let chain = opened.chains()[0].id();
    assert_eq!(opened.chain(chain).unwrap().shape(), Shape::mono_in(2));
    assert_eq!(point_name(&opened, chain).as_deref(), Some("Verb"));
    assert_eq!(opened.chain_input(chain), HardwarePatch::Consecutive(1));

    // A duplicate turns stereo at its own copy of the reverb.
    let (copy, warnings) = engine.duplicate_chain(vox).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(engine.chain(copy).unwrap().shape(), Shape::mono_in(2));
    assert_eq!(point_name(&engine, copy).as_deref(), Some("Verb"));
    assert_ne!(
        engine.chain(copy).unwrap().stereo_from(),
        engine.chain(vox).unwrap().stereo_from()
    );

    // Made stereo all the way, then mono in again: it turns stereo at its
    // first plugin, so every plugin that ran stereo still does.
    engine.set_chain_shape(vox, Shape::even(2)).unwrap();
    assert_eq!(engine.chain(vox).unwrap().stereo_from(), None);
    assert_eq!(engine.chain(vox).unwrap().input_channels(), 2);
    engine.set_chain_shape(vox, Shape::mono_in(2)).unwrap();
    let first = engine.chain(vox).unwrap().slots()[0].id();
    assert_eq!(engine.chain(vox).unwrap().stereo_from(), Some(first));
}

#[test]
fn a_mono_in_chain_takes_one_channel_from_hardware_and_from_other_chains() {
    let mut engine = engine();
    let vox = engine.add_chain("Vox", 2);
    engine.set_chain_shape(vox, Shape::mono_in(2)).unwrap();
    engine.set_chain_output(vox, Some(0)).unwrap();
    // Its second input channel does not exist.
    assert!(engine
        .add_route(Route::new(
            Source::Hardware { channel: 0 },
            Dest::Chain {
                chain: vox,
                channel: 1
            }
        ))
        .is_err());

    // Fed from a stereo chain, it hears both sides summed, each 6 dB down.
    let keys = engine.add_chain("Keys", 2);
    engine.set_chain_input(keys, Some(0)).unwrap();
    engine.set_chain_feed(vox, keys, true).unwrap();
    let mut rt = engine.start(config(2, 2)).unwrap();
    let out = run_inputs(&mut rt, &[0.4, 0.2], 2);
    let summed = 0.6 * db_to_gain(-6.0);
    assert_level(&out[0], summed);
    assert_level(&out[1], summed);
    drop(rt);
    engine.stop().unwrap();
}

/// A buggy plugin reporting billions of samples of latency: its chain is
/// not delayed by hours, nor a delay line of gigabytes allocated.
#[test]
fn an_absurd_plugin_latency_is_capped() {
    let (mut engine, probe) = engine_with_probe();
    let chain = stereo_chain(&mut engine, "Main");
    let mut rt = engine.start(config(2, 2)).unwrap();
    probe.latency.store(u32::MAX as usize, Ordering::SeqCst);
    let slot = engine.add_plugin(chain, None, &probe_descriptor()).unwrap();
    let latency = engine.slot(slot).unwrap().latency();
    assert_eq!(latency, olh_core::engine::MAX_PLUGIN_LATENCY);
    // And it still plays.
    run(&mut rt, 0.5, 4);
    engine.idle();
}

#[test]
fn chains_have_colours_that_are_kept_and_copied() {
    use olh_core::ChainColor;
    let mut engine = engine();
    // New chains get the colours fewest chains have, in the palette's order.
    let a = engine.add_chain("A", 2);
    let b = engine.add_chain("B", 2);
    assert_eq!(engine.chain(a).unwrap().color(), Some(ChainColor::Blue));
    assert_eq!(engine.chain(b).unwrap().color(), Some(ChainColor::Teal));
    engine.set_chain_color(a, Some(ChainColor::Teal)).unwrap();
    let c = engine.add_chain("C", 2);
    assert_eq!(
        engine.chain(c).unwrap().color(),
        Some(ChainColor::Blue),
        "the colour no chain has any more comes first"
    );
    engine.set_chain_color(c, None).unwrap();
    assert!(engine.set_chain_color(ChainId(999), None).is_err());

    // Saved, opened again, and copied with the chain.
    let json = engine.to_session().to_json().unwrap();
    let mut again = crate::engine();
    again.load_session(Session::from_json(&json).unwrap());
    let colors: Vec<_> = again.chains().iter().map(|c| c.color()).collect();
    assert_eq!(
        colors,
        [Some(ChainColor::Teal), Some(ChainColor::Teal), None]
    );
    let (copy, _) = again.duplicate_chain(a).unwrap();
    assert_eq!(again.chain(copy).unwrap().color(), Some(ChainColor::Teal));

    // A session from before chains had colours opens with none.
    let mut old: serde_json::Value = serde_json::from_str(&json).unwrap();
    for chain in old["chains"].as_array_mut().unwrap() {
        chain.as_object_mut().unwrap().remove("color");
    }
    let old = old.to_string();
    let mut old_engine = crate::engine();
    old_engine.load_session(Session::from_json(&old).unwrap());
    assert!(old_engine.chains().iter().all(|c| c.color().is_none()));
}

/// A bus with no plugins still takes its routes and controls with it:
/// they are counted before it is removed, and counting changes nothing.
#[test]
fn removing_a_bus_counts_its_routes_and_controls_first() {
    let mut engine = Engine::new(Box::new(BuiltinLoader));
    let vox = engine.add_chain("Vox", 2);
    let keys = engine.add_chain("Keys", 2);
    let main = engine.add_chain("Main", 2);
    // Main plays to the hardware and is fed by two chains: three routes,
    // however many channels each has.
    engine.set_chain_output(main, Some(0)).unwrap();
    engine.set_chain_feed(main, vox, true).unwrap();
    engine.set_chain_feed(main, keys, true).unwrap();
    engine.set_mapping(
        MidiTrigger::Cc {
            channel: 0,
            controller: 7,
        },
        ControlTarget::ChainMute { chain: main },
    );
    engine.clear_modified();
    let routes_before = engine.routes().to_vec();

    let links = engine.chain_links(main);
    assert_eq!(
        links,
        olh_core::ChainLinks {
            plugins: 0,
            routes: 3,
            midi_routes: 0,
            controls: 1,
        }
    );
    assert!(!links.is_empty());
    // Asking is not removing: the mix is as it was (what Cancel leaves).
    assert!(!engine.is_modified());
    assert_eq!(engine.routes(), routes_before.as_slice());
    assert_eq!(engine.mappings().len(), 1);

    // Vox: only its feed into Main.
    assert_eq!(engine.chain_links(vox).routes, 1);

    engine.remove_chain(main).unwrap();
    assert!(engine.routes().is_empty());
    assert!(engine.mappings().is_empty());
    // An empty chain nothing is patched to has nothing to ask about.
    let lone = engine.add_chain("Spare", 2);
    assert!(engine.chain_links(lone).is_empty());
}

/// The chain kept in view is part of the session, and forgotten with the
/// chain.
#[test]
fn the_pinned_chain_is_kept_in_the_session() {
    let mut engine = Engine::new(Box::new(BuiltinLoader));
    let vox = engine.add_chain("Vox", 2);
    let main = engine.add_chain("Main", 2);
    assert_eq!(engine.pinned_chain(), None);
    engine.clear_modified();
    engine.set_pinned_chain(Some(main)).unwrap();
    assert!(engine.is_modified());
    let session = engine.to_session();
    assert_eq!(session.pinned_chain, Some(main));

    let mut other = Engine::new(Box::new(BuiltinLoader));
    other.load_session(Session::from_json(&session.to_json().unwrap()).unwrap());
    assert_eq!(other.pinned_chain(), Some(main));

    engine.remove_chain(main).unwrap();
    assert_eq!(engine.pinned_chain(), None);
    assert!(engine.set_pinned_chain(Some(main)).is_err());
    engine.set_pinned_chain(Some(vox)).unwrap();
    assert_eq!(engine.pinned_chain(), Some(vox));
}
