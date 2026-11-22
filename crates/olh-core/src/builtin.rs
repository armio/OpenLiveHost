//! Built-in utility plugins.
//!
//! These exist for two reasons: they are the small tools a live rig always
//! needs (trim, polarity, alignment delay, test tone, a ducker, a test synth
//! to check that a keyboard gets through), and they let the whole engine be
//! exercised in tests without any third-party plugin installed.

use std::any::Any;
use std::collections::BTreeMap;
use std::f64::consts::TAU;

use serde::{Deserialize, Serialize};

use crate::buffer::AudioBuffer;
use crate::plugin::{
    ActivateConfig, EventKind, ParamInfo, PluginDescriptor, PluginError, PluginFormat,
    PluginInstance, PluginLoader, PluginProcessor, ProcessContext, Widths,
};
use crate::util::db_to_gain;

/// DSP kernel of a built-in plugin.
trait Dsp: Send + 'static {
    fn prepare(&mut self, config: &ActivateConfig);
    fn set_param(&mut self, id: u32, value: f64);
    /// `sidechain` is the key signal, for the kernels that listen to one.
    fn process(&mut self, audio: &mut AudioBuffer, sidechain: Option<&AudioBuffer>);
    /// A MIDI message, for the kernels that take MIDI; given before the
    /// block it arrived for.
    fn midi(&mut self, _data: [u8; 3]) {}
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
    /// Whether it has a sidechain input. One that does takes up to two
    /// channels of key signal.
    sidechain: bool,
    /// Whether it is an instrument, played with MIDI.
    instrument: bool,
}

const SPECS: &[BuiltinSpec] = &[
    BuiltinSpec {
        id: "gain",
        name: "Trim",
        category: "Utility",
        params: gain_params,
        dsp: || Box::new(GainDsp::default()),
        sidechain: false,
        instrument: false,
    },
    BuiltinSpec {
        id: "delay",
        name: "Alignment Delay",
        category: "Utility",
        params: delay_params,
        dsp: || Box::new(DelayDsp::default()),
        sidechain: false,
        instrument: false,
    },
    BuiltinSpec {
        id: "tone",
        name: "Test Tone",
        category: "Generator",
        params: tone_params,
        dsp: || Box::new(ToneDsp::default()),
        sidechain: false,
        instrument: false,
    },
    BuiltinSpec {
        id: "ducker",
        name: "Ducker",
        category: "Dynamics",
        params: ducker_params,
        dsp: || Box::new(DuckerDsp::default()),
        sidechain: true,
        instrument: false,
    },
    BuiltinSpec {
        id: "synth",
        name: "Test Synth",
        category: "Instrument",
        params: synth_params,
        dsp: || Box::new(SynthDsp::default()),
        sidechain: false,
        instrument: true,
    },
];

/// Descriptors of all built-in plugins.
pub fn descriptors() -> Vec<PluginDescriptor> {
    SPECS.iter().map(descriptor_of).collect()
}

/// Descriptor of one built-in by id (`gain`, `delay`, `tone`, `ducker`,
/// `synth`).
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
        is_instrument: spec.instrument,
        // Every built-in works on the chain's own buffer, at any width.
        widths: Some(Widths::ANY),
        widens: Some(false),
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

    fn accepts_midi(&self) -> bool {
        self.spec.instrument
    }

    fn channel_widths(&mut self) -> Option<Widths> {
        Some(Widths::ANY)
    }

    fn widens(&mut self) -> Option<bool> {
        Some(false)
    }

    fn sidechain_channels(&mut self, channels: usize) -> usize {
        if self.spec.sidechain {
            channels.clamp(1, 2)
        } else {
            0
        }
    }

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
            match event.kind {
                EventKind::Param { id, value } => self.dsp.set_param(id, value),
                EventKind::Midi(data) => self.dsp.midi(data),
                _ => {}
            }
        }
        self.dsp.process(ctx.audio, ctx.sidechain);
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

    fn process(&mut self, audio: &mut AudioBuffer, _sidechain: Option<&AudioBuffer>) {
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

    fn process(&mut self, audio: &mut AudioBuffer, _sidechain: Option<&AudioBuffer>) {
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
    fn process(&mut self, audio: &mut AudioBuffer, _sidechain: Option<&AudioBuffer>) {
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

// --- Test Synth ------------------------------------------------------------

/// Parameter ids and ranges of the Test Synth.
pub mod synth {
    pub const LEVEL: u32 = 0;
    pub const MIN_DB: f64 = -60.0;
    /// Notes it plays at once; the one held longest gives way to a new one.
    pub const VOICES: usize = 16;
    /// How far pitch bend goes, in semitones either way.
    pub const BEND_RANGE: f64 = 2.0;

    pub fn db_to_normalized(db: f64) -> f64 {
        (1.0 - db / MIN_DB).clamp(0.0, 1.0)
    }

    pub fn normalized_to_db(value: f64) -> f64 {
        MIN_DB * (1.0 - value.clamp(0.0, 1.0))
    }
}

fn synth_params() -> Vec<ParamDef> {
    let mut level = ParamInfo::new(synth::LEVEL, "Level");
    level.unit = "dBFS".into();
    level.default = synth::db_to_normalized(-12.0);
    vec![ParamDef {
        info: level,
        text: |v| format!("{:.1}", synth::normalized_to_db(v)),
    }]
}

#[derive(Clone, Copy, Default)]
struct Voice {
    note: u8,
    channel: u8,
    /// Gain from the velocity it was struck with.
    gain: f32,
    phase: f64,
    /// Envelope level, 0..1.
    level: f32,
    /// Let go (and not held by the pedal): fading out.
    released: bool,
    /// Let go while the pedal was down: it sounds until the pedal lifts.
    sustained: bool,
    /// When it was struck, to find the oldest.
    age: u64,
    sounding: bool,
}

/// A sine wave per note: enough to hear that a keyboard gets through, a
/// split splits and a transposition transposes. Added to what is already on
/// the chain, like the test tone.
struct SynthDsp {
    sample_rate: f64,
    level_db: f64,
    voices: [Voice; synth::VOICES],
    struck: u64,
    /// Pitch bend per channel, in semitones.
    bend: [f64; 16],
    pedal: [bool; 16],
}

impl Default for SynthDsp {
    fn default() -> Self {
        Self {
            sample_rate: 48_000.0,
            level_db: -12.0,
            voices: [Voice::default(); synth::VOICES],
            struck: 0,
            bend: [0.0; 16],
            pedal: [false; 16],
        }
    }
}

impl SynthDsp {
    fn release(&mut self, channel: u8, note: Option<u8>) {
        let pedal = self.pedal[channel as usize];
        for voice in &mut self.voices {
            if voice.sounding
                && voice.channel == channel
                && note.is_none_or(|n| voice.note == n)
                && !voice.released
            {
                if pedal && note.is_some() {
                    voice.sustained = true;
                } else {
                    voice.released = true;
                }
            }
        }
    }
}

impl Dsp for SynthDsp {
    fn prepare(&mut self, config: &ActivateConfig) {
        self.sample_rate = config.sample_rate;
    }

    fn set_param(&mut self, id: u32, value: f64) {
        if id == synth::LEVEL {
            self.level_db = synth::normalized_to_db(value);
        }
    }

    fn midi(&mut self, [status, d1, d2]: [u8; 3]) {
        let channel = status & 0x0F;
        match status & 0xF0 {
            0x90 if d2 > 0 => {
                self.struck += 1;
                // A free voice, or the one struck longest ago.
                let index = self
                    .voices
                    .iter()
                    .position(|v| !v.sounding)
                    .unwrap_or_else(|| {
                        (0..synth::VOICES)
                            .min_by_key(|i| self.voices[*i].age)
                            .unwrap_or(0)
                    });
                let velocity = d2 as f32 / 127.0;
                self.voices[index] = Voice {
                    note: d1,
                    channel,
                    gain: velocity * velocity,
                    phase: 0.0,
                    level: 0.0,
                    released: false,
                    sustained: false,
                    age: self.struck,
                    sounding: true,
                };
            }
            0x80 | 0x90 => self.release(channel, Some(d1)),
            0xB0 if d1 == 64 => {
                let down = d2 >= 64;
                self.pedal[channel as usize] = down;
                if !down {
                    for voice in &mut self.voices {
                        if voice.channel == channel && voice.sustained {
                            voice.sustained = false;
                            voice.released = true;
                        }
                    }
                }
            }
            // All sound off, all notes off.
            0xB0 if d1 == 120 || d1 == 123 => {
                self.pedal[channel as usize] = false;
                self.release(channel, None);
            }
            0xE0 => {
                let bend = ((d2 as i32) << 7 | d1 as i32) - 8192;
                self.bend[channel as usize] = bend as f64 / 8192.0 * synth::BEND_RANGE;
            }
            _ => {}
        }
    }

    fn process(&mut self, audio: &mut AudioBuffer, _sidechain: Option<&AudioBuffer>) {
        let frames = audio.frames();
        let channels = audio.channels();
        let master = db_to_gain(self.level_db as f32);
        let attack = 1.0 / (0.005 * self.sample_rate as f32).max(1.0);
        // Let go, a note falls by 60 dB in about a third of a second.
        let fade = (-1.0 / (0.05 * self.sample_rate as f32)).exp();
        for voice in &mut self.voices {
            if !voice.sounding {
                continue;
            }
            let semitones = voice.note as f64 - 69.0 + self.bend[voice.channel as usize];
            let step = 440.0 * 2f64.powf(semitones / 12.0) / self.sample_rate;
            for i in 0..frames {
                if voice.released {
                    voice.level *= fade;
                } else if voice.level < 1.0 {
                    voice.level = (voice.level + attack).min(1.0);
                }
                let sample = (voice.phase * TAU).sin() as f32 * voice.level * voice.gain * master;
                voice.phase += step;
                if voice.phase >= 1.0 {
                    voice.phase -= 1.0;
                }
                for ch in 0..channels {
                    audio.channel_mut(ch)[i] += sample;
                }
            }
            if voice.released && voice.level < 1e-4 {
                voice.sounding = false;
            }
        }
    }

    fn reset(&mut self) {
        self.voices = [Voice::default(); synth::VOICES];
        self.bend = [0.0; 16];
        self.pedal = [false; 16];
    }
}

// --- Ducker ----------------------------------------------------------------

/// Parameter ids and ranges of the Ducker plugin.
pub mod ducker {
    pub const THRESHOLD: u32 = 0;
    pub const AMOUNT: u32 = 1;
    pub const ATTACK: u32 = 2;
    pub const RELEASE: u32 = 3;

    /// Lowest threshold in dBFS (the highest is 0).
    pub const MIN_THRESHOLD_DB: f64 = -60.0;
    /// Deepest reduction in dB.
    pub const MAX_AMOUNT_DB: f64 = 48.0;
    pub const ATTACK_MS: (f64, f64) = (1.0, 500.0);
    pub const RELEASE_MS: (f64, f64) = (20.0, 5000.0);

    pub fn threshold_to_normalized(db: f64) -> f64 {
        (1.0 - db / MIN_THRESHOLD_DB).clamp(0.0, 1.0)
    }

    pub fn normalized_to_threshold(value: f64) -> f64 {
        MIN_THRESHOLD_DB * (1.0 - value.clamp(0.0, 1.0))
    }

    /// `db` is how far the signal is turned down: a positive number.
    pub fn amount_to_normalized(db: f64) -> f64 {
        (db / MAX_AMOUNT_DB).clamp(0.0, 1.0)
    }

    pub fn normalized_to_amount(value: f64) -> f64 {
        value.clamp(0.0, 1.0) * MAX_AMOUNT_DB
    }

    fn to_normalized(ms: f64, (low, high): (f64, f64)) -> f64 {
        ((ms / low).ln() / (high / low).ln()).clamp(0.0, 1.0)
    }

    fn from_normalized(value: f64, (low, high): (f64, f64)) -> f64 {
        low * (high / low).powf(value.clamp(0.0, 1.0))
    }

    pub fn attack_to_normalized(ms: f64) -> f64 {
        to_normalized(ms, ATTACK_MS)
    }

    pub fn normalized_to_attack(value: f64) -> f64 {
        from_normalized(value, ATTACK_MS)
    }

    pub fn release_to_normalized(ms: f64) -> f64 {
        to_normalized(ms, RELEASE_MS)
    }

    pub fn normalized_to_release(value: f64) -> f64 {
        from_normalized(value, RELEASE_MS)
    }
}

fn ducker_params() -> Vec<ParamDef> {
    let mut threshold = ParamInfo::new(ducker::THRESHOLD, "Threshold");
    threshold.unit = "dBFS".into();
    threshold.default = ducker::threshold_to_normalized(-30.0);
    let mut amount = ParamInfo::new(ducker::AMOUNT, "Amount");
    amount.unit = "dB".into();
    amount.default = ducker::amount_to_normalized(12.0);
    let mut attack = ParamInfo::new(ducker::ATTACK, "Attack");
    attack.unit = "ms".into();
    attack.default = ducker::attack_to_normalized(10.0);
    let mut release = ParamInfo::new(ducker::RELEASE, "Release");
    release.unit = "ms".into();
    release.default = ducker::release_to_normalized(400.0);
    vec![
        ParamDef {
            info: threshold,
            text: |v| format!("{:.1}", ducker::normalized_to_threshold(v)),
        },
        ParamDef {
            info: amount,
            text: |v| format!("-{:.1}", ducker::normalized_to_amount(v)),
        },
        ParamDef {
            info: attack,
            text: |v| format!("{:.0}", ducker::normalized_to_attack(v)),
        },
        ParamDef {
            info: release,
            text: |v| format!("{:.0}", ducker::normalized_to_release(v)),
        },
    ]
}

/// Turns the signal down while the key is above a threshold: music under a
/// voice, a reverb return under the vocal that feeds it.
///
/// The key is the sidechain when one is connected, and the signal itself
/// when not.
struct DuckerDsp {
    sample_rate: f32,
    threshold_db: f64,
    amount_db: f64,
    attack_ms: f64,
    release_ms: f64,
    /// Linear versions of the above, recomputed when a parameter changes.
    threshold: f32,
    ducked: f32,
    attack: f32,
    release: f32,
    /// How fast the level detector lets go, so that it rides over the gaps
    /// between the peaks of a low note instead of chattering.
    detector_release: f32,
    envelope: f32,
    gain: f32,
    /// Gain for every frame of the current block.
    gains: Vec<f32>,
}

impl Default for DuckerDsp {
    fn default() -> Self {
        let mut dsp = Self {
            sample_rate: 48_000.0,
            threshold_db: -30.0,
            amount_db: 12.0,
            attack_ms: 10.0,
            release_ms: 400.0,
            threshold: 0.0,
            ducked: 1.0,
            attack: 1.0,
            release: 1.0,
            detector_release: 0.0,
            envelope: 0.0,
            gain: 1.0,
            gains: Vec::new(),
        };
        dsp.update();
        dsp
    }
}

impl DuckerDsp {
    /// Per-sample coefficient of a one-pole that covers ~63 % in `ms`.
    fn coefficient(&self, ms: f64) -> f32 {
        let samples = (ms / 1000.0 * f64::from(self.sample_rate)).max(1.0);
        (1.0 - (-1.0 / samples).exp()) as f32
    }

    fn update(&mut self) {
        self.threshold = db_to_gain(self.threshold_db as f32);
        self.ducked = db_to_gain(-self.amount_db as f32);
        self.attack = self.coefficient(self.attack_ms);
        self.release = self.coefficient(self.release_ms);
        self.detector_release = 1.0 - self.coefficient(30.0);
    }
}

impl Dsp for DuckerDsp {
    fn prepare(&mut self, config: &ActivateConfig) {
        self.sample_rate = config.sample_rate as f32;
        self.gains = vec![1.0; config.max_block];
        self.update();
    }

    fn set_param(&mut self, id: u32, value: f64) {
        match id {
            ducker::THRESHOLD => self.threshold_db = ducker::normalized_to_threshold(value),
            ducker::AMOUNT => self.amount_db = ducker::normalized_to_amount(value),
            ducker::ATTACK => self.attack_ms = ducker::normalized_to_attack(value),
            ducker::RELEASE => self.release_ms = ducker::normalized_to_release(value),
            _ => return,
        }
        self.update();
    }

    fn process(&mut self, audio: &mut AudioBuffer, sidechain: Option<&AudioBuffer>) {
        let frames = audio.frames().min(self.gains.len());
        // Follow the key: the sidechain if there is one, else the signal.
        let key: &AudioBuffer = match sidechain {
            Some(key) if key.channels() > 0 && key.frames() >= frames => key,
            _ => audio,
        };
        for (frame, gain) in self.gains[..frames].iter_mut().enumerate() {
            let mut level = 0.0_f32;
            for channel in key.iter() {
                level = level.max(channel[frame].abs());
            }
            self.envelope = level.max(self.envelope * self.detector_release);
            let target = if self.envelope > self.threshold {
                self.ducked
            } else {
                1.0
            };
            let rate = if target < self.gain {
                self.attack
            } else {
                self.release
            };
            self.gain += (target - self.gain) * rate;
            *gain = self.gain;
        }
        for channel in audio.iter_mut() {
            for (sample, gain) in channel[..frames].iter_mut().zip(&self.gains) {
                *sample *= gain;
            }
        }
    }

    fn reset(&mut self) {
        self.envelope = 0.0;
        self.gain = 1.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::{Event, EventQueue, Transport};

    fn run(proc: &mut dyn PluginProcessor, audio: &mut AudioBuffer, events: &[Event]) {
        run_keyed(proc, audio, None, events);
    }

    fn run_keyed(
        proc: &mut dyn PluginProcessor,
        audio: &mut AudioBuffer,
        sidechain: Option<&AudioBuffer>,
        events: &[Event],
    ) {
        let mut out = EventQueue::with_capacity(8);
        let transport = Transport::default();
        proc.process(&mut ProcessContext {
            audio,
            sidechain,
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
            input_channels: channels,
            sidechain_channels: 0,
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
    fn only_the_ducker_has_a_sidechain() {
        for desc in descriptors() {
            let mut inst = BuiltinLoader.instantiate(&desc).unwrap();
            let expected = if desc.id == "ducker" {
                (1, 2, 2)
            } else {
                (0, 0, 0)
            };
            assert_eq!(
                (
                    inst.sidechain_channels(1),
                    inst.sidechain_channels(2),
                    inst.sidechain_channels(8)
                ),
                expected,
                "{}",
                desc.name
            );
        }
    }

    /// Run `blocks` blocks of a constant signal and key through a ducker and
    /// return the last output sample.
    fn duck(proc: &mut dyn PluginProcessor, signal: f32, key: Option<f32>, blocks: usize) -> f32 {
        let mut audio = AudioBuffer::new(2, 256);
        let mut sidechain = AudioBuffer::new(1, 256);
        for _ in 0..blocks {
            audio.channel_mut(0).fill(signal);
            audio.channel_mut(1).fill(signal);
            if let Some(level) = key {
                sidechain.channel_mut(0).fill(level);
            }
            run_keyed(proc, &mut audio, key.map(|_| &sidechain), &[]);
        }
        audio.channel(1)[255]
    }

    #[test]
    fn the_ducker_turns_the_signal_down_while_the_key_is_loud() {
        let mut inst = instance("ducker");
        inst.param_changed_by_host(ducker::THRESHOLD, ducker::threshold_to_normalized(-30.0));
        inst.param_changed_by_host(ducker::AMOUNT, ducker::amount_to_normalized(12.0));
        inst.param_changed_by_host(ducker::ATTACK, ducker::attack_to_normalized(5.0));
        inst.param_changed_by_host(ducker::RELEASE, ducker::release_to_normalized(50.0));
        let mut proc = inst
            .activate(&ActivateConfig {
                sidechain_channels: 1,
                ..config(2)
            })
            .unwrap();

        // A quiet key: the signal passes untouched, however loud it is.
        let out = duck(proc.as_mut(), 0.5, Some(0.001), 20);
        assert!((out - 0.5).abs() < 1e-4, "{out}");

        // The key comes up: the signal settles 12 dB down.
        let out = duck(proc.as_mut(), 0.5, Some(0.5), 40);
        let ducked = 0.5 * db_to_gain(-12.0);
        assert!((out - ducked).abs() < 1e-3, "{out} instead of {ducked}");
        // On the way there it moved smoothly, not in one step.
        proc.reset();
        let mut audio = AudioBuffer::new(2, 256);
        audio.channel_mut(0).fill(0.5);
        audio.channel_mut(1).fill(0.5);
        let mut key = AudioBuffer::new(1, 256);
        key.channel_mut(0).fill(0.5);
        run_keyed(proc.as_mut(), &mut audio, Some(&key), &[]);
        let block = audio.channel(0);
        assert!(block[0] > 0.45 && block[255] < block[0], "{block:?}");
        assert!(block.windows(2).all(|w| w[1] <= w[0] + 1e-6));

        // The key goes away: the signal comes back.
        duck(proc.as_mut(), 0.5, Some(0.5), 40);
        let out = duck(proc.as_mut(), 0.5, Some(0.0), 200);
        assert!((out - 0.5).abs() < 1e-3, "{out}");
    }

    #[test]
    fn without_a_sidechain_the_ducker_listens_to_itself() {
        let mut inst = instance("ducker");
        inst.param_changed_by_host(ducker::THRESHOLD, ducker::threshold_to_normalized(-20.0));
        inst.param_changed_by_host(ducker::AMOUNT, ducker::amount_to_normalized(6.0));
        inst.param_changed_by_host(ducker::ATTACK, ducker::attack_to_normalized(2.0));
        let mut proc = inst.activate(&config(2)).unwrap();
        // Below the threshold nothing happens; above it, it turns itself down.
        let quiet = duck(proc.as_mut(), 0.05, None, 40);
        assert!((quiet - 0.05).abs() < 1e-4, "{quiet}");
        let loud = duck(proc.as_mut(), 0.5, None, 80);
        assert!((loud - 0.5 * db_to_gain(-6.0)).abs() < 2e-3, "{loud}");
    }

    #[test]
    fn ducker_times_are_spread_over_their_range() {
        for ms in [1.0, 10.0, 100.0, 500.0] {
            let back = ducker::normalized_to_attack(ducker::attack_to_normalized(ms));
            assert!((back - ms).abs() < 1e-6 * ms.max(1.0), "{ms} -> {back}");
        }
        for ms in [20.0, 400.0, 5000.0] {
            let back = ducker::normalized_to_release(ducker::release_to_normalized(ms));
            assert!((back - ms).abs() < 1e-6 * ms, "{ms} -> {back}");
        }
        assert_eq!(ducker::normalized_to_amount(1.0), ducker::MAX_AMOUNT_DB);
        assert_eq!(ducker::normalized_to_threshold(1.0), 0.0);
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

    fn play(inst: &mut Box<dyn PluginInstance>, events: &[[u8; 3]], blocks: usize) -> f32 {
        use crate::plugin::{Event, EventQueue, Transport};
        let config = ActivateConfig {
            sample_rate: 48_000.0,
            max_block: 64,
            channels: 2,
            input_channels: 2,
            sidechain_channels: 0,
        };
        let mut processor = inst.activate(&config).unwrap();
        let events: Vec<Event> = events.iter().map(|d| Event::midi(0, *d)).collect();
        let mut out = EventQueue::with_capacity(16);
        let mut audio = AudioBuffer::new(2, 64);
        let mut peak = 0.0_f32;
        for block in 0..blocks {
            audio.clear();
            processor.process(&mut ProcessContext {
                audio: &mut audio,
                sidechain: None,
                events_in: if block == 0 { &events } else { &[] },
                events_out: &mut out,
                transport: &Transport::default(),
            });
            if block == blocks - 1 {
                peak = audio.iter().flatten().fold(0.0, |p, s| p.max(s.abs()));
            }
        }
        inst.deactivate(processor);
        peak
    }

    #[test]
    fn the_test_synth_plays_what_midi_tells_it() {
        let mut inst = instance("synth");
        assert!(inst.accepts_midi());
        assert!(descriptor("synth").unwrap().is_instrument);
        assert!(!instance("tone").accepts_midi());
        // Silent until a note is played.
        assert_eq!(play(&mut inst, &[], 4), 0.0);
        // A note sounds, at about the level set (−12 dBFS at full velocity).
        let loud = play(&mut inst, &[[0x90, 69, 127]], 20);
        assert!((loud - db_to_gain(-12.0)).abs() < 0.02, "{loud}");
        // Softer when struck softly.
        let soft = play(&mut inst, &[[0x90, 69, 40]], 20);
        assert!(soft < loud * 0.2, "{soft}");
        // Let go, it dies away.
        let gone = play(&mut inst, &[[0x90, 69, 127], [0x80, 69, 0]], 400);
        assert!(gone < 1e-3, "{gone}");
        // Held by the pedal, it sounds on after the key is let go.
        let held = play(
            &mut inst,
            &[[0xB0, 64, 127], [0x90, 69, 127], [0x80, 69, 0]],
            400,
        );
        assert!(held > 0.1, "{held}");
        // All notes off stops it.
        let stopped = play(
            &mut inst,
            &[[0xB0, 64, 127], [0x90, 69, 127], [0xB0, 123, 0]],
            400,
        );
        assert!(stopped < 1e-3, "{stopped}");
    }
}
