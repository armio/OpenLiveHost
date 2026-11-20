//! Built-in utility plugins.
//!
//! These exist for two reasons: they are the small tools a live rig always
//! needs (trim, polarity, alignment delay, test tone), and they let the whole
//! engine be exercised in tests without any third-party plugin installed.

use std::any::Any;
use std::collections::BTreeMap;
use std::f64::consts::TAU;

use serde::{Deserialize, Serialize};

use crate::buffer::AudioBuffer;
use crate::plugin::{
    ActivateConfig, EventKind, ParamInfo, PluginDescriptor, PluginError, PluginFormat,
    PluginInstance, PluginLoader, PluginProcessor, ProcessContext,
};
use crate::util::db_to_gain;

/// DSP kernel of a built-in plugin.
trait Dsp: Send + 'static {
    fn prepare(&mut self, config: &ActivateConfig);
    fn set_param(&mut self, id: u32, value: f64);
    fn process(&mut self, audio: &mut AudioBuffer);
    fn reset(&mut self) {}
}

struct ParamDef {
    info: ParamInfo,
    text: fn(f64) -> String,
}

struct BuiltinSpec {
    id: &'static str,
    name: &'static str,
    category: &'static str,
    params: fn() -> Vec<ParamDef>,
    dsp: fn() -> Box<dyn Dsp>,
}

const SPECS: &[BuiltinSpec] = &[
    BuiltinSpec {
        id: "gain",
        name: "Trim",
        category: "Utility",
        params: gain_params,
        dsp: || Box::new(GainDsp::default()),
    },
    BuiltinSpec {
        id: "delay",
        name: "Alignment Delay",
        category: "Utility",
        params: delay_params,
        dsp: || Box::new(DelayDsp::default()),
    },
    BuiltinSpec {
        id: "tone",
        name: "Test Tone",
        category: "Generator",
        params: tone_params,
        dsp: || Box::new(ToneDsp::default()),
    },
];

/// Descriptors of all built-in plugins.
pub fn descriptors() -> Vec<PluginDescriptor> {
    SPECS.iter().map(descriptor_of).collect()
}

/// Descriptor of one built-in by id (`gain`, `delay`, `tone`).
pub fn descriptor(id: &str) -> Option<PluginDescriptor> {
    SPECS.iter().find(|s| s.id == id).map(descriptor_of)
}

fn descriptor_of(spec: &BuiltinSpec) -> PluginDescriptor {
    PluginDescriptor {
        format: PluginFormat::Builtin,
        id: spec.id.to_string(),
        name: spec.name.to_string(),
        vendor: "OpenLiveHost".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        category: spec.category.to_string(),
        path: Default::default(),
        is_instrument: false,
    }
}

/// Loader for the built-in plugins.
#[derive(Default)]
pub struct BuiltinLoader;

impl PluginLoader for BuiltinLoader {
    fn instantiate(
        &mut self,
        descriptor: &PluginDescriptor,
    ) -> Result<Box<dyn PluginInstance>, PluginError> {
        if descriptor.format != PluginFormat::Builtin {
            return Err(PluginError::NotFound(format!(
                "{} ({})",
                descriptor.name,
                descriptor.format.label()
            )));
        }
        let spec = SPECS
            .iter()
            .find(|s| s.id == descriptor.id)
            .ok_or_else(|| PluginError::NotFound(descriptor.id.clone()))?;
        let params = (spec.params)();
        let values = params.iter().map(|p| p.info.default).collect();
        Ok(Box::new(BuiltinInstance {
            descriptor: descriptor_of(spec),
            spec,
            params,
            values,
        }))
    }
}

struct BuiltinInstance {
    descriptor: PluginDescriptor,
    spec: &'static BuiltinSpec,
    params: Vec<ParamDef>,
    values: Vec<f64>,
}

impl BuiltinInstance {
    fn index_of(&self, id: u32) -> Option<usize> {
        self.params.iter().position(|p| p.info.id == id)
    }
}

#[derive(Serialize, Deserialize)]
struct BuiltinState {
    params: BTreeMap<u32, f64>,
}

impl PluginInstance for BuiltinInstance {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }

    fn activate(
        &mut self,
        config: &ActivateConfig,
    ) -> Result<Box<dyn PluginProcessor>, PluginError> {
        let mut dsp = (self.spec.dsp)();
        dsp.prepare(config);
        for (def, value) in self.params.iter().zip(&self.values) {
            dsp.set_param(def.info.id, *value);
        }
        dsp.reset();
        Ok(Box::new(BuiltinProcessor { dsp }))
    }

    fn deactivate(&mut self, _processor: Box<dyn PluginProcessor>) {}

    fn params(&mut self) -> Vec<ParamInfo> {
        self.params.iter().map(|p| p.info.clone()).collect()
    }

    fn param_value(&mut self, id: u32) -> Option<f64> {
        self.index_of(id).map(|i| self.values[i])
    }

    fn param_text(&mut self, id: u32, value: f64) -> String {
        match self.index_of(id) {
            Some(i) => (self.params[i].text)(value),
            None => String::new(),
        }
    }

    fn param_changed_by_host(&mut self, id: u32, value: f64) {
        if let Some(i) = self.index_of(id) {
            self.values[i] = value.clamp(0.0, 1.0);
        }
    }

    fn save_state(&mut self) -> Result<Vec<u8>, PluginError> {
        let state = BuiltinState {
            params: self
                .params
                .iter()
                .zip(&self.values)
                .map(|(p, v)| (p.info.id, *v))
                .collect(),
        };
        serde_json::to_vec(&state).map_err(|e| PluginError::State(e.to_string()))
    }

    fn load_state(&mut self, data: &[u8]) -> Result<(), PluginError> {
        let state: BuiltinState =
            serde_json::from_slice(data).map_err(|e| PluginError::State(e.to_string()))?;
        for (id, value) in state.params {
            self.param_changed_by_host(id, value);
        }
        Ok(())
    }
}

struct BuiltinProcessor {
    dsp: Box<dyn Dsp>,
}

impl PluginProcessor for BuiltinProcessor {
    fn process(&mut self, ctx: &mut ProcessContext<'_>) {
        for event in ctx.events_in {
            if let EventKind::Param { id, value } = event.kind {
                self.dsp.set_param(id, value);
            }
        }
        self.dsp.process(ctx.audio);
    }

    fn reset(&mut self) {
        self.dsp.reset();
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any + Send> {
        self
    }
}

// --- Trim ------------------------------------------------------------------

/// Parameter ids of the Trim plugin.
pub mod gain {
    pub const GAIN: u32 = 0;
    pub const INVERT: u32 = 1;
    pub const MUTE: u32 = 2;
    /// Trim range in dB (± this value).
    pub const RANGE_DB: f64 = 24.0;

    /// Normalized value for a gain in dB.
    pub fn db_to_normalized(db: f64) -> f64 {
        ((db + RANGE_DB) / (2.0 * RANGE_DB)).clamp(0.0, 1.0)
    }

    pub fn normalized_to_db(value: f64) -> f64 {
        value.clamp(0.0, 1.0) * 2.0 * RANGE_DB - RANGE_DB
    }
}

fn on_off(value: f64) -> String {
    if value >= 0.5 { "On" } else { "Off" }.to_string()
}

fn gain_params() -> Vec<ParamDef> {
    let mut g = ParamInfo::new(gain::GAIN, "Gain");
    g.unit = "dB".into();
    g.default = 0.5;
    let mut inv = ParamInfo::new(gain::INVERT, "Polarity Invert");
    inv.steps = 1;
    let mut mute = ParamInfo::new(gain::MUTE, "Mute");
    mute.steps = 1;
    vec![
        ParamDef {
            info: g,
            text: |v| format!("{:+.1}", gain::normalized_to_db(v)),
        },
        ParamDef {
            info: inv,
            text: on_off,
        },
        ParamDef {
            info: mute,
            text: on_off,
        },
    ]
}

struct GainDsp {
    gain_db: f64,
    invert: bool,
    mute: bool,
    current: f32,
    /// Per-sample smoothing coefficient.
    coeff: f32,
}

impl Default for GainDsp {
    fn default() -> Self {
        Self {
            gain_db: 0.0,
            invert: false,
            mute: false,
            current: 1.0,
            coeff: 0.01,
        }
    }
}

impl GainDsp {
    fn target(&self) -> f32 {
        if self.mute {
            return 0.0;
        }
        let g = db_to_gain(self.gain_db as f32);
        if self.invert {
            -g
        } else {
            g
        }
    }
}

impl Dsp for GainDsp {
    fn prepare(&mut self, config: &ActivateConfig) {
        // ~5 ms one-pole smoothing: fast enough to feel immediate, slow
        // enough not to click.
        self.coeff = 1.0 - (-1.0 / (0.005 * config.sample_rate as f32)).exp();
    }

    fn set_param(&mut self, id: u32, value: f64) {
        match id {
            gain::GAIN => self.gain_db = gain::normalized_to_db(value),
            gain::INVERT => self.invert = value >= 0.5,
            gain::MUTE => self.mute = value >= 0.5,
            _ => {}
        }
    }

    fn process(&mut self, audio: &mut AudioBuffer) {
        let target = self.target();
        let start = self.current;
        let mut end = start;
        if (start - target).abs() < 1e-6 {
            end = target;
            if target != 1.0 {
                for ch in audio.iter_mut() {
                    for s in ch {
                        *s *= target;
                    }
                }
            }
        } else {
            for ch in audio.iter_mut() {
                let mut g = start;
                for s in ch {
                    g += (target - g) * self.coeff;
                    *s *= g;
                }
                end = g;
            }
            if audio.channels() == 0 {
                end = target;
            }
        }
        self.current = end;
    }

    fn reset(&mut self) {
        self.current = self.target();
    }
}

// --- Alignment delay -------------------------------------------------------

/// Parameter ids of the Alignment Delay plugin.
pub mod delay {
    pub const TIME: u32 = 0;
    /// Maximum delay in milliseconds.
    pub const MAX_MS: f64 = 500.0;

    pub fn ms_to_normalized(ms: f64) -> f64 {
        (ms / MAX_MS).clamp(0.0, 1.0)
    }
}

fn delay_params() -> Vec<ParamDef> {
    let mut t = ParamInfo::new(delay::TIME, "Delay");
    t.unit = "ms".into();
    vec![ParamDef {
        info: t,
        text: |v| format!("{:.2}", v * delay::MAX_MS),
    }]
}

#[derive(Default)]
struct DelayDsp {
    sample_rate: f64,
    time_ms: f64,
    lines: Vec<Vec<f32>>,
    write: usize,
    /// Delay currently applied, in samples.
    current: usize,
    /// Delay to move to; applied with a short crossfade.
    target: usize,
    fade: f32,
    fade_step: f32,
}

impl DelayDsp {
    fn target_samples(&self) -> usize {
        let len = self.lines.first().map_or(0, |l| l.len());
        ((self.time_ms * 0.001 * self.sample_rate).round() as usize).min(len.saturating_sub(1))
    }
}

impl Dsp for DelayDsp {
    fn prepare(&mut self, config: &ActivateConfig) {
        self.sample_rate = config.sample_rate;
        let len = (delay::MAX_MS * 0.001 * config.sample_rate).ceil() as usize + 2;
        self.lines = vec![vec![0.0; len]; config.channels];
        self.fade_step = 1.0 / (0.02 * config.sample_rate as f32).max(1.0);
        self.write = 0;
    }

    fn set_param(&mut self, id: u32, value: f64) {
        if id == delay::TIME {
            self.time_ms = value.clamp(0.0, 1.0) * delay::MAX_MS;
        }
    }

    fn process(&mut self, audio: &mut AudioBuffer) {
        let len = match self.lines.first() {
            Some(l) => l.len(),
            None => return,
        };
        let frames = audio.frames();
        let wanted = self.target_samples();
        if wanted != self.target && self.fade == 0.0 {
            // Start a crossfade to the new delay time; a change arriving
            // mid-fade is picked up when the current fade completes.
            self.target = wanted;
            if self.target != self.current {
                self.fade = f32::EPSILON;
            }
        }

        let mut write = self.write;
        let mut fade = self.fade;
        let mut current = self.current;
        for (line, ch) in self.lines.iter_mut().zip(audio.iter_mut()) {
            write = self.write;
            fade = self.fade;
            current = self.current;
            for s in ch.iter_mut().take(frames) {
                line[write] = *s;
                let old = line[(write + len - current) % len];
                *s = if fade > 0.0 {
                    let new = line[(write + len - self.target) % len];
                    fade += self.fade_step;
                    if fade >= 1.0 {
                        fade = 0.0;
                        current = self.target;
                        new
                    } else {
                        old + (new - old) * fade
                    }
                } else {
                    old
                };
                write = (write + 1) % len;
            }
        }
        self.write = write;
        self.fade = fade;
        self.current = current;
    }

    fn reset(&mut self) {
        for line in &mut self.lines {
            line.fill(0.0);
        }
        self.current = self.target_samples();
        self.target = self.current;
        self.fade = 0.0;
    }
}

// --- Test tone -------------------------------------------------------------

/// Parameter ids of the Test Tone plugin.
pub mod tone {
    pub const ENABLED: u32 = 0;
    pub const LEVEL: u32 = 1;
    pub const FREQUENCY: u32 = 2;
    pub const KIND: u32 = 3;

    pub const MIN_HZ: f64 = 20.0;
    pub const MAX_HZ: f64 = 20_000.0;
    pub const MIN_DB: f64 = -60.0;

    pub fn hz_to_normalized(hz: f64) -> f64 {
        ((hz / MIN_HZ).ln() / (MAX_HZ / MIN_HZ).ln()).clamp(0.0, 1.0)
    }

    pub fn normalized_to_hz(value: f64) -> f64 {
        MIN_HZ * (MAX_HZ / MIN_HZ).powf(value.clamp(0.0, 1.0))
    }

    pub fn db_to_normalized(db: f64) -> f64 {
        (1.0 - db / MIN_DB).clamp(0.0, 1.0)
    }

    pub fn normalized_to_db(value: f64) -> f64 {
        MIN_DB * (1.0 - value.clamp(0.0, 1.0))
    }
}

fn tone_params() -> Vec<ParamDef> {
    let mut enabled = ParamInfo::new(tone::ENABLED, "Enabled");
    enabled.steps = 1;
    let mut level = ParamInfo::new(tone::LEVEL, "Level");
    level.unit = "dBFS".into();
    level.default = tone::db_to_normalized(-20.0);
    let mut freq = ParamInfo::new(tone::FREQUENCY, "Frequency");
    freq.unit = "Hz".into();
    freq.default = tone::hz_to_normalized(1000.0);
    let mut kind = ParamInfo::new(tone::KIND, "Signal");
    kind.steps = 1;
    vec![
        ParamDef {
            info: enabled,
            text: on_off,
        },
        ParamDef {
            info: level,
            text: |v| format!("{:.1}", tone::normalized_to_db(v)),
        },
        ParamDef {
            info: freq,
            text: |v| format!("{:.0}", tone::normalized_to_hz(v)),
        },
        ParamDef {
            info: kind,
            text: |v| if v >= 0.5 { "Pink noise" } else { "Sine" }.to_string(),
        },
    ]
}

struct ToneDsp {
    sample_rate: f64,
    enabled: bool,
    level_db: f64,
    freq: f64,
    pink: bool,
    phase: f64,
    /// Smoothed output gain, so enabling/disabling does not click.
    gain: f32,
    rng: u32,
    pink_state: [f32; 7],
}

impl Default for ToneDsp {
    fn default() -> Self {
        Self {
            sample_rate: 48_000.0,
            enabled: false,
            level_db: -20.0,
            freq: 1000.0,
            pink: false,
            phase: 0.0,
            gain: 0.0,
            rng: 0x1234_5678,
            pink_state: [0.0; 7],
        }
    }
}

impl ToneDsp {
    #[inline]
    fn white(&mut self) -> f32 {
        // xorshift32
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        (x as f32 / u32::MAX as f32) * 2.0 - 1.0
    }

    /// Paul Kellet's refined pink noise filter.
    #[inline]
    fn pink_sample(&mut self) -> f32 {
        let w = self.white();
        let b = &mut self.pink_state;
        b[0] = 0.99886 * b[0] + w * 0.0555179;
        b[1] = 0.99332 * b[1] + w * 0.0750759;
        b[2] = 0.96900 * b[2] + w * 0.153_852;
        b[3] = 0.86650 * b[3] + w * 0.3104856;
        b[4] = 0.55000 * b[4] + w * 0.5329522;
        b[5] = -0.7616 * b[5] - w * 0.0168980;
        let out = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + w * 0.5362;
        b[6] = w * 0.115926;
        out * 0.11
    }
}

impl Dsp for ToneDsp {
    fn prepare(&mut self, config: &ActivateConfig) {
        self.sample_rate = config.sample_rate;
    }

    fn set_param(&mut self, id: u32, value: f64) {
        match id {
            tone::ENABLED => self.enabled = value >= 0.5,
            tone::LEVEL => self.level_db = tone::normalized_to_db(value),
            tone::FREQUENCY => self.freq = tone::normalized_to_hz(value),
            tone::KIND => self.pink = value >= 0.5,
            _ => {}
        }
    }

    /// The tone is *added* to whatever is already on the chain, so it can be
    /// dropped onto a live channel for line checks.
    fn process(&mut self, audio: &mut AudioBuffer) {
        let target = if self.enabled {
            db_to_gain(self.level_db as f32)
        } else {
            0.0
        };
        if target == 0.0 && self.gain < 1e-6 {
            self.gain = 0.0;
            return;
        }
        let frames = audio.frames();
        let step = self.freq / self.sample_rate;
        let coeff = 1.0 - (-1.0 / (0.01 * self.sample_rate as f32)).exp();
        let channels = audio.channels();
        for i in 0..frames {
            self.gain += (target - self.gain) * coeff;
            let raw = if self.pink {
                self.pink_sample()
            } else {
                let s = (self.phase * TAU).sin() as f32;
                self.phase += step;
                if self.phase >= 1.0 {
                    self.phase -= 1.0;
                }
                s
            };
            let sample = raw * self.gain;
            for ch in 0..channels {
                audio.channel_mut(ch)[i] += sample;
            }
        }
    }

    fn reset(&mut self) {
        self.phase = 0.0;
        self.pink_state = [0.0; 7];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::{Event, EventQueue, Transport};

    fn run(proc: &mut dyn PluginProcessor, audio: &mut AudioBuffer, events: &[Event]) {
        let mut out = EventQueue::with_capacity(8);
        let transport = Transport::default();
        proc.process(&mut ProcessContext {
            audio,
            events_in: events,
            events_out: &mut out,
            transport: &transport,
        });
    }

    fn config(channels: usize) -> ActivateConfig {
        ActivateConfig {
            sample_rate: 48_000.0,
            max_block: 256,
            channels,
        }
    }

    fn instance(id: &str) -> Box<dyn PluginInstance> {
        BuiltinLoader.instantiate(&descriptor(id).unwrap()).unwrap()
    }

    #[test]
    fn all_builtins_instantiate_and_round_trip_state() {
        for desc in descriptors() {
            let mut inst = BuiltinLoader.instantiate(&desc).unwrap();
            let params = inst.params();
            assert!(!params.is_empty());
            for p in &params {
                inst.param_changed_by_host(p.id, 0.25);
            }
            let state = inst.save_state().unwrap();
            let mut other = BuiltinLoader.instantiate(&desc).unwrap();
            other.load_state(&state).unwrap();
            for p in &params {
                assert_eq!(other.param_value(p.id), Some(0.25));
                assert!(!other.param_text(p.id, 0.25).is_empty());
            }
        }
    }

    #[test]
    fn trim_applies_gain_and_polarity() {
        let mut inst = instance("gain");
        inst.param_changed_by_host(gain::GAIN, gain::db_to_normalized(-6.0));
        inst.param_changed_by_host(gain::INVERT, 1.0);
        let mut proc = inst.activate(&config(2)).unwrap();
        let mut audio = AudioBuffer::new(2, 256);
        audio.channel_mut(0).fill(1.0);
        audio.channel_mut(1).fill(1.0);
        run(proc.as_mut(), &mut audio, &[]);
        let expected = -db_to_gain(-6.0);
        assert!((audio.channel(0)[255] - expected).abs() < 1e-4);
        assert!((audio.channel(1)[255] - expected).abs() < 1e-4);

        // A parameter event is smoothed in, not stepped.
        audio.channel_mut(0).fill(1.0);
        audio.channel_mut(1).fill(1.0);
        run(proc.as_mut(), &mut audio, &[Event::param(gain::MUTE, 1.0)]);
        assert!(audio.channel(0)[0].abs() > 0.3);
        for _ in 0..40 {
            audio.channel_mut(0).fill(1.0);
            run(proc.as_mut(), &mut audio, &[]);
        }
        assert!(audio.channel(0)[255].abs() < 1e-4);
    }

    #[test]
    fn delay_delays_by_the_set_time() {
        let mut inst = instance("delay");
        inst.param_changed_by_host(delay::TIME, delay::ms_to_normalized(1.0));
        let mut proc = inst.activate(&config(1)).unwrap();
        let mut audio = AudioBuffer::new(1, 256);
        audio.clear();
        audio.channel_mut(0)[0] = 1.0;
        run(proc.as_mut(), &mut audio, &[]);
        let pos = audio
            .channel(0)
            .iter()
            .position(|s| *s > 0.5)
            .expect("impulse should come out");
        assert_eq!(pos, 48); // 1 ms at 48 kHz
    }

    #[test]
    fn tone_is_silent_until_enabled_then_adds_signal() {
        let mut inst = instance("tone");
        let mut proc = inst.activate(&config(2)).unwrap();
        let mut audio = AudioBuffer::new(2, 256);
        audio.clear();
        run(proc.as_mut(), &mut audio, &[]);
        assert_eq!(audio.peak(0), 0.0);

        for _ in 0..20 {
            audio.clear();
            run(
                proc.as_mut(),
                &mut audio,
                &[Event::param(tone::ENABLED, 1.0)],
            );
        }
        let peak = audio.peak(0);
        let expected = db_to_gain(-20.0);
        assert!((peak - expected).abs() < 0.01, "peak {peak}");
        assert_eq!(audio.channel(0), audio.channel(1));
    }
}
