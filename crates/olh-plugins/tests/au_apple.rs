//! Audio Unit hosting, exercised against the Audio Units Apple ships with
//! every Mac. These tests only exist on macOS.
#![cfg(target_os = "macos")]

use olh_core::plugin::{
    ActivateConfig, Event, EventQueue, ParamInfo, PluginDescriptor, PluginEvent, PluginFormat,
    PluginInstance, PluginLoader, PluginProcessor, ProcessContext, Transport,
};
use olh_core::session::Session;
use olh_core::{AudioBuffer, AudioConfig, Engine};
use olh_plugins::{au, HostLoader};

const SAMPLE_RATE: f64 = 48_000.0;
const BLOCK: usize = 256;

fn apple(kind: &str, subtype: &str) -> PluginDescriptor {
    PluginDescriptor {
        format: PluginFormat::AudioUnit,
        id: format!("{kind}:{subtype}:appl"),
        name: format!("Apple {subtype}"),
        vendor: "Apple".into(),
        version: String::new(),
        category: String::new(),
        path: Default::default(),
        is_instrument: kind == "aumu",
        widths: None,
        widens: None,
    }
}

fn config(channels: usize) -> ActivateConfig {
    ActivateConfig {
        sample_rate: SAMPLE_RATE,
        max_block: BLOCK,
        channels,
        input_channels: channels,
        sidechain_channels: 0,
    }
}

/// Drives a processor block by block with a sine input.
struct Runner {
    audio: AudioBuffer,
    /// What the plugin's sidechain is fed with, if anything.
    key: Option<AudioBuffer>,
    out_events: EventQueue,
    transport: Transport,
    phase: f64,
}

impl Runner {
    fn new(channels: usize) -> Self {
        Self {
            audio: AudioBuffer::new(channels, BLOCK),
            key: None,
            out_events: EventQueue::with_capacity(64),
            transport: Transport {
                sample_rate: SAMPLE_RATE,
                ..Transport::default()
            },
            phase: 0.0,
        }
    }

    /// Process one block of a sine at `hz` (0 = silence). Returns the RMS of
    /// the input and of the output, over all channels.
    fn block(
        &mut self,
        processor: &mut dyn PluginProcessor,
        hz: f64,
        events: &[Event],
    ) -> (f32, f32) {
        self.audio.set_frames(BLOCK);
        let step = hz / SAMPLE_RATE;
        let start = self.phase;
        for ch in 0..self.audio.channels() {
            let mut phase = start;
            for sample in self.audio.channel_mut(ch) {
                *sample = if hz > 0.0 {
                    (phase * std::f64::consts::TAU).sin() as f32 * 0.5
                } else {
                    0.0
                };
                phase += step;
            }
            self.phase = phase.fract();
        }
        let input = rms(&self.audio);
        self.out_events.clear();
        processor.process(&mut ProcessContext {
            audio: &mut self.audio,
            sidechain: self.key.as_ref(),
            events_in: events,
            events_out: &mut self.out_events,
            transport: &self.transport,
        });
        self.transport.sample_pos += BLOCK as u64;
        (input, rms(&self.audio))
    }
}

fn rms(audio: &AudioBuffer) -> f32 {
    let mut sum = 0.0_f64;
    let mut count = 0_usize;
    for ch in audio.iter() {
        for s in ch {
            assert!(s.is_finite(), "non-finite sample from an Audio Unit");
            sum += (*s as f64) * (*s as f64);
            count += 1;
        }
    }
    if count == 0 {
        0.0
    } else {
        (sum / count as f64).sqrt() as f32
    }
}

fn find_param(params: &[ParamInfo], needle: &str) -> ParamInfo {
    params
        .iter()
        .find(|p| p.name.to_lowercase().contains(needle))
        .unwrap_or_else(|| {
            panic!(
                "no parameter containing {needle:?} in {:?}",
                params.iter().map(|p| &p.name).collect::<Vec<_>>()
            )
        })
        .clone()
}

#[test]
fn scan_lists_apples_audio_units() {
    let found = au::scan();
    println!("found {} Audio Units", found.len());
    for plugin in found.iter().filter(|p| p.vendor == "Apple") {
        println!(
            "  {:<16} {:<12} {}",
            plugin.id, plugin.category, plugin.name
        );
    }
    let delay = found
        .iter()
        .find(|p| p.id == "aufx:dely:appl")
        .expect("AUDelay should be installed");
    assert_eq!(delay.format, PluginFormat::AudioUnit);
    assert_eq!(delay.vendor, "Apple");
    assert_eq!(delay.name, "AUDelay");
    assert_eq!(delay.category, "Effect");
    assert!(!delay.version.is_empty());
    assert!(!delay.is_instrument);
    assert!(
        found.iter().any(|p| p.is_instrument),
        "at least one instrument (e.g. DLSMusicDevice) should be found"
    );
    // The combined scan lists them alongside the built-ins.
    let all = olh_plugins::scan();
    assert!(all.iter().any(|p| p.id == "aufx:dely:appl"));
    assert!(all.iter().any(|p| p.format == PluginFormat::Builtin));
}

#[test]
fn unknown_units_are_reported_as_not_found() {
    let err = au::instantiate(&apple("aufx", "zzzz"))
        .err()
        .expect("must fail");
    println!("{err}");
    assert!(err.to_string().contains("not found"));
    assert!(au::instantiate(&PluginDescriptor {
        id: "garbage".into(),
        ..apple("aufx", "dely")
    })
    .is_err());
}

#[test]
fn lowpass_actually_filters() {
    let mut instance = au::instantiate(&apple("aufx", "lpas")).expect("AULowpass");
    let params = instance.params();
    println!("AULowpass parameters:");
    for p in &params {
        let value = instance.param_value(p.id).unwrap();
        println!(
            "  [{}] {} = {} {} (normalized {value:.3}, default {:.3})",
            p.id,
            p.name,
            instance.param_text(p.id, value),
            p.unit,
            p.default
        );
    }
    let cutoff = find_param(&params, "cutoff");
    assert_eq!(cutoff.unit, "Hz");
    assert!(cutoff.automatable && !cutoff.read_only);

    // Cutoff at the bottom of its range: a 6 kHz tone must be mostly gone.
    instance.param_changed_by_host(cutoff.id, 0.0);
    assert!(instance.param_value(cutoff.id).unwrap() < 0.01);
    let mut processor = instance.activate(&config(2)).expect("activate");
    let mut runner = Runner::new(2);
    let mut closed = (0.0, 0.0);
    for _ in 0..40 {
        closed = runner.block(processor.as_mut(), 6_000.0, &[]);
    }
    println!("cutoff closed: in {:.4} out {:.6}", closed.0, closed.1);
    assert!(closed.0 > 0.3);
    assert!(closed.1 < closed.0 * 0.05, "tone should be filtered out");

    // Cutoff fully open: the same tone passes. The change is made from the
    // main thread while the unit is rendering, as it is in the host.
    instance.param_changed_by_host(cutoff.id, 1.0);
    assert!(instance.param_value(cutoff.id).unwrap() > 0.99);
    let mut open = (0.0, 0.0);
    for _ in 0..40 {
        open = runner.block(processor.as_mut(), 6_000.0, &[]);
    }
    println!("cutoff open:   in {:.4} out {:.6}", open.0, open.1);
    assert!(open.1 > open.0 * 0.7, "tone should pass");

    processor.reset();
    instance.deactivate(processor);
}

#[test]
fn state_round_trips_and_parameters_follow() {
    let mut instance = au::instantiate(&apple("aufx", "dely")).expect("AUDelay");
    let params = instance.params();
    assert!(params.len() >= 3, "{params:?}");
    let time = find_param(&params, "time");

    instance.param_changed_by_host(time.id, 0.25);
    let quarter = instance.param_value(time.id).unwrap();
    assert!((quarter - 0.25).abs() < 0.01, "{quarter}");
    let text = instance.param_text(time.id, quarter);
    println!("delay time at 25%: {text} {}", time.unit);
    assert!(!text.is_empty());

    let state = instance.save_state().expect("save");
    println!("state is {} bytes", state.len());
    assert!(state.len() > 16);

    instance.param_changed_by_host(time.id, 0.75);
    assert!((instance.param_value(time.id).unwrap() - 0.75).abs() < 0.01);

    instance.load_state(&state).expect("load");
    let restored = instance.param_value(time.id).unwrap();
    assert!((restored - 0.25).abs() < 0.01, "{restored}");

    // Loading a state announces that parameters changed.
    let mut events = Vec::new();
    instance.idle(&mut events);
    assert!(events.contains(&PluginEvent::ParamsChanged), "{events:?}");

    // A fresh instance takes the same state.
    let mut other = au::instantiate(&apple("aufx", "dely")).unwrap();
    other.load_state(&state).unwrap();
    assert!((other.param_value(time.id).unwrap() - 0.25).abs() < 0.01);

    assert!(instance
        .load_state(b"definitely not a property list")
        .is_err());
}

#[test]
fn presets_come_with_some_units_and_travel_as_aupreset_files() {
    // AUDelay's settings as an .aupreset: its class info, as XML.
    let mut instance = au::instantiate(&apple("aufx", "dely")).expect("AUDelay");
    let time = find_param(&instance.params(), "time");
    instance.param_changed_by_host(time.id, 0.3);
    let file = instance.save_preset_file().expect("save a preset");
    assert!(file.starts_with(b"<?xml"), "an XML property list");
    let mut other = au::instantiate(&apple("aufx", "dely")).unwrap();
    other.load_preset_file(&file).expect("load the preset");
    assert!((other.param_value(time.id).unwrap() - 0.3).abs() < 0.01);
    assert!(other.load_preset_file(b"not a preset").is_err());

    // AUMatrixReverb comes with rooms and halls.
    if let Ok(mut reverb) = au::instantiate(&apple("aufx", "mrev")) {
        let presets = reverb.factory_presets();
        println!("AUMatrixReverb presets: {presets:?}");
        assert!(!presets.is_empty());
        assert_eq!(reverb.load_factory_preset(presets.len() - 1).unwrap(), None);
        let mut events = Vec::new();
        reverb.idle(&mut events);
        assert!(events.contains(&PluginEvent::ParamsChanged), "{events:?}");
        assert!(reverb.load_factory_preset(presets.len()).is_err());
    }
}

#[test]
fn delay_delays() {
    let mut instance = au::instantiate(&apple("aufx", "dely")).expect("AUDelay");
    let params = instance.params();
    let mix = find_param(&params, "mix");
    let time = find_param(&params, "time");
    let feedback = find_param(&params, "feedback");
    // 100 % wet, no feedback, shortest non-zero delay we can express.
    instance.param_changed_by_host(mix.id, 1.0);
    instance.param_changed_by_host(feedback.id, 0.5);
    instance.param_changed_by_host(time.id, 0.1);
    println!(
        "mix {} / time {} / feedback {}",
        instance.param_text(mix.id, 1.0),
        instance.param_text(time.id, 0.1),
        instance.param_text(feedback.id, 0.5)
    );

    let mut processor = instance.activate(&config(2)).expect("activate");
    let mut runner = Runner::new(2);
    // Fully wet: the first block cannot contain the tone yet.
    let (input, first) = runner.block(processor.as_mut(), 440.0, &[]);
    println!("first block: in {input:.4} out {first:.6}");
    assert!(first < input * 0.1);
    // Eventually the delayed tone arrives.
    let mut loudest = 0.0_f32;
    for _ in 0..400 {
        loudest = loudest.max(runner.block(processor.as_mut(), 440.0, &[]).1);
    }
    println!("loudest later block: {loudest:.4}");
    assert!(loudest > input * 0.5);
    instance.deactivate(processor);
}

#[test]
fn units_can_be_reactivated_with_another_layout() {
    let mut instance = au::instantiate(&apple("aufx", "lpas")).expect("AULowpass");
    for (channels, rate) in [(2, 48_000.0), (1, 44_100.0), (2, 96_000.0), (6, 48_000.0)] {
        let mut processor = instance
            .activate(&ActivateConfig {
                sample_rate: rate,
                max_block: BLOCK,
                channels,
                input_channels: channels,
                sidechain_channels: 0,
            })
            .unwrap_or_else(|e| panic!("activate {channels} ch @ {rate}: {e}"));
        let mut runner = Runner::new(channels);
        for _ in 0..8 {
            runner.block(processor.as_mut(), 200.0, &[]);
        }
        println!(
            "{channels} ch @ {rate}: latency {} samples",
            instance.latency_samples()
        );
        instance.deactivate(processor);
    }
}

/// A constant on every channel: easy to recognise at a mixer's output.
fn steady(channels: usize, level: f32) -> AudioBuffer {
    let mut buffer = AudioBuffer::new(channels, BLOCK);
    for ch in 0..channels {
        buffer.channel_mut(ch).fill(level);
    }
    buffer
}

/// Apple's multichannel mixer keeps a level and a switch on each of its
/// buses, and on a Mac the levels start at zero: open them all, as a session
/// that used the mixer would.
fn open_mixer(mixer: &mut au::AuInstance) {
    const VOLUME: u32 = 0;
    const ENABLE: u32 = 1;
    for bus in [au::Bus::Input(0), au::Bus::Input(1), au::Bus::Output(0)] {
        let before = mixer.bus_parameter(VOLUME, bus);
        mixer.set_bus_parameter(VOLUME, bus, 1.0).expect("volume");
        println!(
            "{bus:?}: level {before:?} -> {:?}",
            mixer.bus_parameter(VOLUME, bus)
        );
    }
    for bus in [au::Bus::Input(0), au::Bus::Input(1)] {
        mixer.set_bus_parameter(ENABLE, bus, 1.0).expect("enable");
    }
}

#[test]
fn a_second_input_bus_is_fed_as_the_sidechain() {
    // None of Apple's effects has a sidechain, but its mixer has more than
    // one input bus, and what arrives on the second one comes out of it:
    // that is the same plumbing a compressor's key input uses.
    let mut instance = au::instantiate_unit(&apple("aumx", "mcmx")).expect("AUMultiChannelMixer");
    let width = instance.sidechain_channels(2);
    println!("the mixer's second input bus: {width} channels");
    assert!((1..=2).contains(&width), "no second input bus");

    let settle = |runner: &mut Runner, processor: &mut dyn PluginProcessor, hz: f64| -> f32 {
        let mut out = 0.0;
        for _ in 0..12 {
            out = runner.block(processor, hz, &[]).1;
        }
        out
    };

    // Not connected: only the main input is heard.
    let mut processor = instance.activate(&config(2)).expect("activate");
    open_mixer(&mut instance);
    let mut runner = Runner::new(2);
    assert!(settle(&mut runner, processor.as_mut(), 0.0) < 1e-4);
    runner.key = Some(steady(width, 0.25));
    let ignored = settle(&mut runner, processor.as_mut(), 0.0);
    println!("unconnected, key present: {ignored}");
    assert!(ignored < 1e-4, "a sidechain that is switched off was heard");
    let main_only = settle(&mut runner, processor.as_mut(), 440.0);
    println!("unconnected, main input playing: {main_only}");
    assert!(main_only > 0.05, "the main input went missing: {main_only}");
    instance.deactivate(processor);

    // Connected: silence on the main input, a signal on the second bus.
    for key_channels in [width, 1] {
        let keyed = ActivateConfig {
            sidechain_channels: key_channels,
            input_channels: key_channels,
            ..config(2)
        };
        let mut processor = instance
            .activate(&keyed)
            .expect("activate with a sidechain");
        open_mixer(&mut instance);
        let mut runner = Runner::new(2);
        runner.key = Some(steady(key_channels, 0.25));
        let heard = settle(&mut runner, processor.as_mut(), 0.0);
        println!("connected, {key_channels} key channel(s): {heard}");
        assert!(heard > 0.05, "the second input bus was not fed: {heard}");

        // Nothing arriving for a block is silence, not stale samples.
        runner.key = None;
        let quiet = settle(&mut runner, processor.as_mut(), 0.0);
        assert!(quiet < 1e-4, "stale sidechain samples: {quiet}");
        instance.deactivate(processor);
    }

    // And disconnected again.
    let mut processor = instance.activate(&config(2)).expect("reactivate");
    open_mixer(&mut instance);
    let mut runner = Runner::new(2);
    runner.key = Some(steady(width, 0.25));
    assert!(settle(&mut runner, processor.as_mut(), 0.0) < 1e-4);
    instance.deactivate(processor);
}

#[test]
fn asking_an_effect_for_a_sidechain_it_may_not_have_is_harmless() {
    for subtype in ["lpas", "dely", "dcmp"] {
        let mut instance = au::instantiate(&apple("aufx", subtype)).expect(subtype);
        let width = instance.sidechain_channels(2);
        println!("{subtype}: sidechain of {width} channel(s)");
        if subtype != "dcmp" {
            assert_eq!(width, 0, "{subtype}");
        }
        // Asking for one anyway still renders.
        let keyed = ActivateConfig {
            sidechain_channels: 2,
            input_channels: 2,
            ..config(2)
        };
        let mut processor = instance.activate(&keyed).expect("activate");
        let mut runner = Runner::new(2);
        runner.key = Some(steady(2, 0.25));
        let (input, output) = runner.block(processor.as_mut(), 200.0, &[]);
        assert!(input > 0.0 && output.is_finite());
        instance.deactivate(processor);
    }
}

#[test]
fn apples_effects_all_render() {
    // Effects that are safe to run unattended (no network, no ML models).
    let subtypes = [
        "dely", "lpas", "hpas", "bpas", "lmtr", "dcmp", "mrev", "nbeq", "greq", "filt", "dist",
        "pmeq", "lshf", "hshf", "sdly", "mcmp",
    ];
    let installed = au::scan();
    let mut tested = 0;
    for subtype in subtypes {
        let id = format!("aufx:{subtype}:appl");
        let Some(descriptor) = installed.iter().find(|p| p.id == id) else {
            println!("{id}: not installed, skipped");
            continue;
        };
        let mut instance = au::instantiate(descriptor)
            .unwrap_or_else(|e| panic!("{}: instantiate: {e}", descriptor.name));
        // What it says it takes, before it runs, is what activation then
        // accepts and refuses.
        let widths = instance
            .channel_widths()
            .unwrap_or_else(|| panic!("{}: says nothing about its widths", descriptor.name));
        println!("{:<24} {}", descriptor.name, widths.describe());
        assert!(
            widths.contains(2),
            "{}: every Apple effect runs in stereo",
            descriptor.name
        );
        let params = instance.params();
        for channels in [2, 1] {
            let activated = instance.activate(&config(channels));
            if !widths.contains(channels) {
                assert!(
                    activated.is_err(),
                    "{}: said it cannot take {channels} channels, yet activated",
                    descriptor.name
                );
                println!("{:<24} {channels} ch: refused, as it said", descriptor.name);
                continue;
            }
            let mut processor = activated
                .unwrap_or_else(|e| panic!("{}: activate {channels} ch: {e}", descriptor.name));
            let mut runner = Runner::new(channels);
            let mut out = 0.0;
            for _ in 0..16 {
                out = runner.block(processor.as_mut(), 1_000.0, &[]).1;
            }
            println!(
                "{:<24} {channels} ch: {} params, latency {:>4}, out rms {out:.4}",
                descriptor.name,
                params.len(),
                instance.latency_samples()
            );
            instance.deactivate(processor);
        }
        // Every parameter can be read, formatted and written.
        for p in &params {
            let value = instance.param_value(p.id).unwrap_or_else(|| {
                panic!("{}: parameter {} has no value", descriptor.name, p.name)
            });
            assert!((0.0..=1.0).contains(&value), "{} {}", p.name, value);
            let _ = instance.param_text(p.id, value);
            if !p.read_only {
                instance.param_changed_by_host(p.id, value);
            }
        }
        let state = instance.save_state().expect("state");
        instance.load_state(&state).expect("reload own state");
        tested += 1;
    }
    assert!(tested >= 8, "only {tested} of Apple's effects were found");
}

#[test]
fn instruments_play_midi() {
    let mut instance = au::instantiate(&apple("aumu", "dls ")).expect("DLSMusicDevice");
    let mut processor = instance.activate(&config(2)).expect("activate");
    let mut runner = Runner::new(2);
    let note_on = [Event::midi(0, [0x90, 60, 110])];
    let mut loudest = runner.block(processor.as_mut(), 0.0, &note_on).1;
    for _ in 0..60 {
        loudest = loudest.max(runner.block(processor.as_mut(), 0.0, &[]).1);
    }
    println!("loudest block after note-on: {loudest:.5}");
    assert!(loudest > 1e-4, "the synth should make sound");
    instance.deactivate(processor);
}

#[test]
fn engine_runs_audio_units_in_a_chain() {
    let mut engine = Engine::new(Box::new(HostLoader::new()));
    let chain = engine.add_chain("Vox", 2);
    engine.set_chain_input(chain, Some(0)).unwrap();
    engine.set_chain_output(chain, Some(0)).unwrap();
    let slot = engine
        .add_plugin(chain, None, &apple("aufx", "lpas"))
        .unwrap();

    let mut rt = engine
        .start(AudioConfig {
            sample_rate: SAMPLE_RATE,
            max_block: BLOCK,
            inputs: 2,
            outputs: 2,
        })
        .unwrap();
    assert!(engine.slot(slot).unwrap().is_active());

    let params = engine.params(slot).unwrap();
    let cutoff = find_param(&params, "cutoff");

    let tone: Vec<f32> = (0..BLOCK * 40)
        .map(|i| (i as f64 * 6_000.0 / SAMPLE_RATE * std::f64::consts::TAU).sin() as f32 * 0.5)
        .collect();
    let run = |rt: &mut olh_core::RtProcessor| -> f32 {
        let mut left = vec![0.0_f32; tone.len()];
        let mut right = vec![0.0_f32; tone.len()];
        rt.process_planar(&[&tone, &tone], &mut [&mut left, &mut right]);
        let tail = &left[left.len() - BLOCK..];
        (tail.iter().map(|s| s * s).sum::<f32>() / tail.len() as f32).sqrt()
    };

    engine.set_param(slot, cutoff.id, 1.0).unwrap();
    let open = run(&mut rt);
    let open_snapshot = engine.capture_snapshot("Open");
    assert!(open > 0.2, "open filter should pass the tone, got {open}");

    // AULowpass glides to a new cutoff rather than jumping, so give it time
    // to arrive (each `run` is about 0.2 s of audio).
    engine.set_param(slot, cutoff.id, 0.0).unwrap();
    let mut closed = open;
    for pass in 0..20 {
        closed = run(&mut rt);
        println!("closing, pass {pass}: {closed:.6}");
        if closed < open * 0.1 {
            break;
        }
    }
    assert!(closed < open * 0.1, "closed filter should remove the tone");

    // Snapshot recall brings the filter back.
    engine.recall_snapshot(open_snapshot).unwrap();
    assert!(engine.param_value(slot, cutoff.id).unwrap() > 0.99);
    let mut reopened = 0.0;
    for _ in 0..20 {
        reopened = run(&mut rt);
        if reopened > 0.2 {
            break;
        }
    }
    assert!(reopened > 0.2, "recalled snapshot should reopen the filter");

    // Bypass passes the dry signal, whatever the filter is doing.
    engine.set_param(slot, cutoff.id, 0.0).unwrap();
    engine.set_bypass(slot, true).unwrap();
    run(&mut rt);
    assert!(run(&mut rt) > 0.3);

    // The whole thing survives a save and a load into a fresh engine.
    let json = engine.to_session().to_json().unwrap();
    println!("session is {} bytes of JSON", json.len());
    let mut other = Engine::new(Box::new(HostLoader::new()));
    let warnings = other.load_session(Session::from_json(&json).unwrap());
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(other.param_value(slot, cutoff.id).unwrap() < 0.01);
    assert!(other.slot(slot).unwrap().bypass());

    // Removing the unit while audio runs tears it down cleanly.
    engine.remove_plugin(slot).unwrap();
    run(&mut rt);
    engine.idle();
    drop(rt);
    engine.stop().unwrap();
}

#[test]
fn loader_refuses_formats_it_cannot_host_yet() {
    let mut loader = HostLoader::new();
    let mut descriptor = apple("aufx", "dely");
    descriptor.format = PluginFormat::Vst3;
    assert!(loader.instantiate(&descriptor).is_err());
}

fn delay_and_lowpass(plugin: &PluginDescriptor) -> bool {
    plugin.id == "aufx:dely:appl" || plugin.id == "aufx:lpas:appl"
}

#[test]
fn a_rescan_asks_audio_units_their_widths_in_scanner_processes() {
    use olh_plugins::scanner::{Rescan, RescanOptions, Worker, WORKER_FLAG};
    let root = std::env::temp_dir().join(format!("olh-au-rescan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let worker = Worker::program(env!("CARGO_BIN_EXE_olh-scan-worker"), [WORKER_FLAG]);
    let mut options = RescanOptions::new(worker);
    options.vst3_folders = Vec::new();
    options.vst3_cache = Some(root.join("vst3.json"));
    options.widths_cache = Some(root.join("widths.json"));
    options.audio_unit_filter = Some(delay_and_lowpass);
    let report = Rescan::start(options).wait();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(report.looked_at, 2);
    for id in ["aufx:dely:appl", "aufx:lpas:appl"] {
        let plugin = report.plugins.iter().find(|p| p.id == id).expect(id);
        assert!(
            plugin.widths.is_some_and(|w| w.contains(2)),
            "{id}: {:?}",
            plugin.widths
        );
    }
    // Kept for the next launch.
    let mut listed = vec![apple("aufx", "dely")];
    listed[0].version = report
        .plugins
        .iter()
        .find(|p| p.id == "aufx:dely:appl")
        .unwrap()
        .version
        .clone();
    olh_plugins::widths::apply_from(&root.join("widths.json"), &mut listed);
    assert!(listed[0].widths.is_some());
    let _ = std::fs::remove_dir_all(&root);
}
