//! VST3 hosting, exercised against a real plugin: the `olh-test-vst3`
//! crate is built alongside these tests and packaged into a `.vst3` bundle
//! here, the way a plugin is laid out on disk.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::SystemTime;

use olh_core::plugin::{
    ActivateConfig, Event, EventQueue, PluginDescriptor, PluginError, PluginFormat, PluginInstance,
    PluginLoader, PluginProcessor, ProcessContext, Transport, Widths,
};
use olh_core::session::Session;
use olh_core::{AudioBuffer, AudioConfig, Engine, SidechainPatch, SidechainSource};
use olh_plugins::scanner::{self, Rescan, RescanOptions, RescanReport, Worker};
use olh_plugins::{vst3, HostLoader};
use olh_test_vst3::{
    LATENCY_SAMPLES, PARAM_GAIN, PARAM_LEVEL, PARAM_MUTE, PLUGIN_NAME, PROCESSOR_ID,
    SUB_CATEGORIES, VENDOR, VERSION,
};

const BLOCK: usize = 128;

/// File name of the test plugin's library on this platform.
fn library_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "libolh_test_vst3.dylib"
    } else if cfg!(target_os = "windows") {
        "olh_test_vst3.dll"
    } else {
        "libolh_test_vst3.so"
    }
}

/// Every file called `name` below `folder`, with its modification time.
fn find_below(folder: &Path, name: &str, depth: usize, found: &mut Vec<(SystemTime, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if depth > 0 {
                find_below(&path, name, depth - 1, found);
            }
        } else if path.file_name().is_some_and(|n| n == name) {
            let modified = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            found.push((modified, path));
        }
    }
}

/// Find the library `name` that belongs to the test executable at
/// `executable`.
///
/// Where cargo puts a dependency's dynamic library relative to a test
/// executable depends on the cargo version (next to it in `deps/`, or in a
/// per-package build directory). So instead of assuming a layout, search
/// outwards from the executable, nearest folder first, and take the most
/// recently built copy.
fn locate_library(executable: &Path, name: &str) -> Option<PathBuf> {
    for (level, folder) in executable.ancestors().skip(1).take(7).enumerate() {
        let mut found = Vec::new();
        // Each step outwards may look one level deeper, enough to reach a
        // sibling package's output folder.
        find_below(folder, name, level + 1, &mut found);
        if let Some((_, newest)) = found.into_iter().max_by_key(|(time, _)| *time) {
            return Some(newest);
        }
        // Cargo marks the top of a target directory with this file; there
        // is nothing of ours above it.
        if folder.join("CACHEDIR.TAG").exists() {
            break;
        }
    }
    None
}

/// The plugin binary cargo built for the `olh-test-vst3` dependency.
fn plugin_library() -> PathBuf {
    static LIBRARY: OnceLock<PathBuf> = OnceLock::new();
    LIBRARY
        .get_or_init(|| {
            let executable = std::env::current_exe().expect("test executable path");
            locate_library(&executable, library_name()).unwrap_or_else(|| {
                panic!(
                    "{} was not found around {}; is olh-test-vst3 still a dev-dependency?",
                    library_name(),
                    executable.display()
                )
            })
        })
        .clone()
}

#[test]
fn the_test_plugin_is_found_in_either_cargo_layout() {
    let root = std::env::temp_dir().join(format!("olh-vst3-layout-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let touch = |path: &Path| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    };

    // Classic layout: everything side by side in `deps/`.
    let classic = root.join("classic");
    touch(&classic.join("CACHEDIR.TAG"));
    touch(&classic.join("debug/deps/vst3_host-0001"));
    touch(&classic.join("debug/deps/libplugin.so"));
    assert_eq!(
        locate_library(&classic.join("debug/deps/vst3_host-0001"), "libplugin.so"),
        Some(classic.join("debug/deps/libplugin.so"))
    );

    // Per-package layout: the library lives in a sibling package's folder,
    // possibly next to a stale copy from an earlier build.
    let packaged = root.join("packaged");
    touch(&packaged.join("CACHEDIR.TAG"));
    let executable = packaged.join("debug/build/olh-plugins/aaaa/out/vst3_host-aaaa");
    touch(&executable);
    let stale = packaged.join("debug/build/olh-test-vst3/bbbb/out/libplugin.so");
    let fresh = packaged.join("debug/build/olh-test-vst3/cccc/out/libplugin.so");
    touch(&stale);
    std::thread::sleep(std::time::Duration::from_millis(30));
    touch(&fresh);
    assert_eq!(locate_library(&executable, "libplugin.so"), Some(fresh));

    // A library outside the target directory is never picked up.
    let outside = root.join("outside");
    touch(&root.join("libstray.so"));
    touch(&outside.join("CACHEDIR.TAG"));
    touch(&outside.join("debug/deps/vst3_host-0002"));
    assert_eq!(
        locate_library(&outside.join("debug/deps/vst3_host-0002"), "libstray.so"),
        None
    );

    std::fs::remove_dir_all(&root).unwrap();
}

/// A scratch folder holding a freshly assembled bundle; removed on drop.
struct Fixture {
    root: PathBuf,
    bundle: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("olh-vst3-host-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let bundle = root.join("plugins").join("OLH Test Gain.vst3");
        let contents = bundle.join("Contents");
        let binary = if cfg!(target_os = "macos") {
            std::fs::create_dir_all(&contents).unwrap();
            std::fs::write(
                contents.join("Info.plist"),
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>OLH Test Gain</string>
    <key>CFBundleIdentifier</key><string>org.openlivehost.test-gain</string>
    <key>CFBundleName</key><string>OLH Test Gain</string>
    <key>CFBundlePackageType</key><string>BNDL</string>
    <key>CFBundleVersion</key><string>1.2.3</string>
</dict>
</plist>
"#,
            )
            .unwrap();
            contents.join("MacOS").join("OLH Test Gain")
        } else if cfg!(target_os = "windows") {
            contents
                .join(format!("{}-win", std::env::consts::ARCH))
                .join("OLH Test Gain.vst3")
        } else {
            contents
                .join(format!("{}-linux", std::env::consts::ARCH))
                .join("OLH Test Gain.so")
        };
        std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
        std::fs::copy(plugin_library(), &binary).unwrap();
        Self { root, bundle }
    }

    fn plugins_folder(&self) -> PathBuf {
        self.root.join("plugins")
    }

    fn cache_file(&self) -> PathBuf {
        self.root.join("cache").join("vst3.json")
    }

    fn widths_file(&self) -> PathBuf {
        self.root.join("cache").join("widths.json")
    }

    fn descriptor(&self) -> PluginDescriptor {
        let mut found = vst3::scan_bundle(&self.bundle).expect("scan bundle");
        assert_eq!(found.len(), 1, "{found:?}");
        found.remove(0)
    }

    fn instantiate(&self) -> Box<dyn PluginInstance> {
        HostLoader::new()
            .instantiate(&self.descriptor())
            .expect("instantiate")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn config(channels: usize) -> ActivateConfig {
    ActivateConfig {
        sample_rate: 48_000.0,
        max_block: BLOCK,
        channels,
        input_channels: channels,
        sidechain_channels: 0,
    }
}

/// Run one block of a constant `level` on every channel and return what
/// came out, per channel.
fn block(
    processor: &mut dyn PluginProcessor,
    channels: usize,
    level: f32,
    events: &[Event],
) -> Vec<f32> {
    let mut audio = AudioBuffer::new(channels, BLOCK);
    for ch in 0..channels {
        audio.channel_mut(ch).fill(level);
    }
    let mut out_events = EventQueue::with_capacity(16);
    let transport = Transport::default();
    processor.process(&mut ProcessContext {
        audio: &mut audio,
        sidechain: None,
        events_in: events,
        events_out: &mut out_events,
        transport: &transport,
    });
    (0..channels)
        .map(|ch| {
            let samples = audio.channel(ch);
            assert!(samples.iter().all(|s| (*s - samples[0]).abs() < 1e-6));
            samples[0]
        })
        .collect()
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-5
}

/// A rescan of the fixture's folder only, by real scanner processes.
fn rescan(fixture: &Fixture) -> RescanReport {
    let worker = Worker::program(
        env!("CARGO_BIN_EXE_olh-scan-worker"),
        [scanner::WORKER_FLAG],
    );
    let mut options = RescanOptions::new(worker);
    options.vst3_folders = vec![fixture.plugins_folder()];
    options.vst3_cache = Some(fixture.cache_file());
    options.widths_cache = Some(fixture.widths_file());
    options.audio_units = false;
    Rescan::start(options).wait()
}

#[test]
fn a_rescan_finds_the_plugin_and_its_widths_in_a_scanner_process() {
    let fixture = Fixture::new("scan");
    let report = rescan(&fixture);
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    // The bundle, then the plugin in it.
    assert_eq!(report.looked_at, 2);
    let found: Vec<&PluginDescriptor> = report
        .plugins
        .iter()
        .filter(|p| p.format == PluginFormat::Vst3)
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    let plugin = found[0];
    println!("{plugin:#?}");
    assert_eq!(plugin.id, PROCESSOR_ID);
    assert_eq!(plugin.name, PLUGIN_NAME);
    assert_eq!(plugin.vendor, VENDOR);
    assert_eq!(plugin.version, VERSION);
    assert_eq!(plugin.category, SUB_CATEGORIES);
    assert_eq!(plugin.path, fixture.bundle);
    assert!(!plugin.is_instrument);
    assert_eq!(plugin.widths, Some(Widths::of([1, 2])));
    // The built-ins are listed too.
    assert!(report
        .plugins
        .iter()
        .any(|p| p.format == PluginFormat::Builtin));

    // The next launch knows it all without loading anything...
    let mut listed = vst3::cached_in(&fixture.cache_file());
    olh_plugins::widths::apply_from(&fixture.widths_file(), &mut listed);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].widths, Some(Widths::of([1, 2])));
    // ...and the next rescan loads nothing it has seen.
    let again = rescan(&fixture);
    assert_eq!(again.looked_at, 0);
    assert!(again.failed.is_empty(), "{:?}", again.failed);
    assert_eq!(
        again
            .plugins
            .iter()
            .filter(|p| p.format == PluginFormat::Vst3)
            .count(),
        1
    );
}

#[test]
fn a_bundle_that_will_not_load_is_reported_and_the_rest_are_found() {
    let fixture = Fixture::new("broken");
    // Sorted before the real one, so the same scanner gets to it first.
    std::fs::create_dir_all(fixture.plugins_folder().join("Broken.vst3")).unwrap();
    // Left behind by a version that scanned inside the host: ignored.
    std::fs::create_dir_all(fixture.cache_file().parent().unwrap()).unwrap();
    std::fs::write(
        fixture.cache_file().with_extension("scanning"),
        fixture.bundle.display().to_string(),
    )
    .unwrap();
    let report = rescan(&fixture);
    assert_eq!(report.failed.len(), 1, "{:?}", report.failed);
    assert_eq!(report.failed[0].0, "Broken");
    assert!(report.plugins.iter().any(|p| p.id == PROCESSOR_ID));
    assert!(!fixture.cache_file().with_extension("scanning").exists());
    // Not kept: it is tried again next time.
    assert_eq!(vst3::cached_in(&fixture.cache_file()).len(), 1);
}

#[test]
fn parameters_are_described() {
    let fixture = Fixture::new("params");
    let mut instance = fixture.instantiate();
    let params = instance.params();
    println!("{params:#?}");
    assert_eq!(params.len(), 3);

    let gain = params.iter().find(|p| p.id == PARAM_GAIN).unwrap();
    assert_eq!(gain.name, "Gain");
    assert_eq!(gain.unit, "x");
    assert_eq!(gain.default, 0.5);
    assert!(gain.automatable && !gain.read_only && gain.steps == 0);

    let mute = params.iter().find(|p| p.id == PARAM_MUTE).unwrap();
    assert_eq!(mute.steps, 1);

    let level = params.iter().find(|p| p.id == PARAM_LEVEL).unwrap();
    assert!(level.read_only && !level.is_recallable());

    assert_eq!(instance.param_value(PARAM_GAIN), Some(0.5));
    assert_eq!(instance.param_text(PARAM_GAIN, 0.5), "1.00");
    assert_eq!(instance.param_text(PARAM_MUTE, 1.0), "Muted");
    assert_eq!(instance.latency_samples(), LATENCY_SAMPLES);
    assert!(instance.params().iter().all(|p| !p.name.is_empty()));
}

#[test]
fn audio_is_processed_and_follows_parameter_changes() {
    let fixture = Fixture::new("process");
    let mut instance = fixture.instantiate();
    let mut processor = instance.activate(&config(2)).expect("activate");

    // Default gain is unity.
    let out = block(processor.as_mut(), 2, 0.5, &[]);
    assert!(close(out[0], 0.5) && close(out[1], 0.5), "{out:?}");

    // A host change reaches the controller at once and the processor with
    // the next block.
    instance.param_changed_by_host(PARAM_GAIN, 0.25);
    assert_eq!(instance.param_value(PARAM_GAIN), Some(0.25));
    let out = block(
        processor.as_mut(),
        2,
        0.5,
        &[Event::param(PARAM_GAIN, 0.25)],
    );
    assert!(close(out[0], 0.25), "{out:?}");

    let out = block(processor.as_mut(), 2, 0.5, &[Event::param(PARAM_MUTE, 1.0)]);
    assert!(close(out[0], 0.0), "{out:?}");
    let out = block(processor.as_mut(), 2, 0.5, &[Event::param(PARAM_MUTE, 0.0)]);
    assert!(close(out[0], 0.25), "{out:?}");

    instance.deactivate(processor);
}

#[test]
fn values_reported_by_the_processor_reach_the_controller() {
    let fixture = Fixture::new("feedback");
    let mut instance = fixture.instantiate();
    let mut processor = instance.activate(&config(2)).unwrap();
    assert_eq!(instance.param_value(PARAM_LEVEL), Some(0.0));

    block(processor.as_mut(), 2, 0.4, &[]);
    // The meter value crosses from the audio side to the controller on the
    // next idle.
    let mut events = Vec::new();
    instance.idle(&mut events);
    let level = instance.param_value(PARAM_LEVEL).unwrap();
    assert!((level - 0.4).abs() < 1e-4, "{level}");
    instance.deactivate(processor);
}

#[test]
fn state_round_trips_through_a_fresh_instance() {
    let fixture = Fixture::new("state");
    let mut instance = fixture.instantiate();
    let mut processor = instance.activate(&config(2)).unwrap();
    instance.param_changed_by_host(PARAM_GAIN, 0.125);
    block(
        processor.as_mut(),
        2,
        0.5,
        &[
            Event::param(PARAM_GAIN, 0.125),
            Event::param(PARAM_MUTE, 0.0),
        ],
    );
    let state = instance.save_state().expect("save");
    println!("state: {} bytes", state.len());
    // Header, the component's 13 bytes, the controller's 4.
    assert_eq!(state.len(), 8 + 13 + 4);
    instance.deactivate(processor);

    let mut other = fixture.instantiate();
    assert_eq!(other.param_value(PARAM_GAIN), Some(0.5));
    other.load_state(&state).expect("load");
    // The controller shows the restored value...
    assert_eq!(other.param_value(PARAM_GAIN), Some(0.125));
    let mut events = Vec::new();
    other.idle(&mut events);
    assert!(events.contains(&olh_core::PluginEvent::ParamsChanged));
    // ...and the processor applies it without being told again.
    let mut processor = other.activate(&config(2)).unwrap();
    let out = block(processor.as_mut(), 2, 0.5, &[]);
    assert!(close(out[0], 0.125), "{out:?}");
    other.deactivate(processor);

    assert!(matches!(
        other.load_state(b"garbage"),
        Err(PluginError::State(_))
    ));
    assert!(other.load_state(&state[..10]).is_err());
}

#[test]
fn settings_travel_as_a_vstpreset_file() {
    let fixture = Fixture::new("preset");
    let mut instance = fixture.instantiate();
    // The component keeps the value once it has processed the change.
    let mut processor = instance.activate(&config(2)).unwrap();
    instance.param_changed_by_host(PARAM_GAIN, 0.25);
    block(
        processor.as_mut(),
        2,
        0.5,
        &[Event::param(PARAM_GAIN, 0.25)],
    );
    let file = instance.save_preset_file().expect("save a preset");
    instance.deactivate(processor);
    let preset = olh_plugins::vst3::preset::read(&file).expect("a valid preset");
    assert_eq!(preset.class_id, fixture.descriptor().id);

    let mut other = fixture.instantiate();
    other.load_preset_file(&file).expect("load the preset");
    assert!(close(other.param_value(PARAM_GAIN).unwrap() as f32, 0.25));

    // A preset of another plugin is refused.
    let foreign = olh_plugins::vst3::preset::write(&olh_plugins::vst3::preset::VstPreset {
        class_id: "0".repeat(32),
        ..preset
    });
    assert!(other.load_preset_file(&foreign).is_err());
    // The test plugin lists no programs.
    assert!(other.factory_presets().is_empty());
}

#[test]
fn a_plugin_runs_at_the_chain_width_or_not_at_all() {
    let fixture = Fixture::new("layout");
    let mut instance = fixture.instantiate();
    // The test plugin takes mono and stereo, and says so before it runs.
    assert_eq!(instance.channel_widths(), Some(Widths::of([1, 2])));

    // Mono: the plugin switches to mono.
    let mut processor = instance.activate(&config(1)).unwrap();
    let out = block(
        processor.as_mut(),
        1,
        0.5,
        &[Event::param(PARAM_GAIN, 0.25)],
    );
    assert!(close(out[0], 0.25), "{out:?}");
    instance.deactivate(processor);

    // Six channels: it cannot, so it does not run. Nothing is adapted
    // around it.
    let err = instance.activate(&config(6)).err().expect("refused");
    assert_eq!(
        err.to_string(),
        "plugin does not support this: it can't run with 6 channels in and out"
    );

    // Stereo, at another sample rate, after the refusal.
    let mut processor = instance
        .activate(&ActivateConfig {
            sample_rate: 96_000.0,
            max_block: 512,
            channels: 2,
            input_channels: 2,
            sidechain_channels: 0,
        })
        .unwrap();
    let out = block(processor.as_mut(), 2, 0.5, &[]);
    assert!(close(out[0], 0.25) && close(out[1], 0.25), "{out:?}");
    instance.deactivate(processor);
}

/// Run one block of `level` on every channel with `key` on every channel of
/// a sidechain `key_channels` wide, and return the first output sample.
fn keyed_block(processor: &mut dyn PluginProcessor, level: f32, key: Option<(usize, f32)>) -> f32 {
    let mut audio = AudioBuffer::new(2, BLOCK);
    for ch in 0..2 {
        audio.channel_mut(ch).fill(level);
    }
    let key = key.map(|(channels, value)| {
        let mut buffer = AudioBuffer::new(channels, BLOCK);
        for ch in 0..channels {
            buffer.channel_mut(ch).fill(value);
        }
        buffer
    });
    let mut out_events = EventQueue::with_capacity(16);
    let transport = Transport::default();
    processor.process(&mut ProcessContext {
        audio: &mut audio,
        sidechain: key.as_ref(),
        events_in: &[],
        events_out: &mut out_events,
        transport: &transport,
    });
    audio.channel(0)[0]
}

#[test]
fn a_sidechain_reaches_the_plugin_only_while_it_is_switched_on() {
    let fixture = Fixture::new("sidechain");
    let mut instance = fixture.instantiate();
    // The plugin's sidechain is mono.
    assert_eq!(instance.sidechain_channels(2), 1);

    // Off: the bus stays switched off, and a key the host has anyway is not
    // handed over.
    let mut processor = instance.activate(&config(2)).unwrap();
    assert!(close(keyed_block(processor.as_mut(), 0.5, None), 0.5));
    assert!(close(
        keyed_block(processor.as_mut(), 0.5, Some((1, 0.25))),
        0.5
    ));
    instance.deactivate(processor);

    // On, mono: the test plugin adds its key to its output.
    let keyed = ActivateConfig {
        sidechain_channels: 1,
        ..config(2)
    };
    let mut processor = instance.activate(&keyed).unwrap();
    assert!(close(
        keyed_block(processor.as_mut(), 0.5, Some((1, 0.25))),
        0.75
    ));
    // On, but nothing arrived this block: silence, not stale samples.
    assert!(close(keyed_block(processor.as_mut(), 0.5, None), 0.5));
    instance.deactivate(processor);

    // On, stereo: the plugin takes a stereo sidechain when asked.
    let keyed = ActivateConfig {
        sidechain_channels: 2,
        input_channels: 2,
        ..config(2)
    };
    let mut processor = instance.activate(&keyed).unwrap();
    assert!(close(
        keyed_block(processor.as_mut(), 0.5, Some((2, 0.125))),
        0.625
    ));
    instance.deactivate(processor);

    // And off again.
    let mut processor = instance.activate(&config(2)).unwrap();
    assert!(close(
        keyed_block(processor.as_mut(), 0.5, Some((1, 0.25))),
        0.5
    ));
    instance.deactivate(processor);
}

#[test]
fn the_engine_feeds_a_vst3_sidechain_from_another_chain() {
    let fixture = Fixture::new("engine-sidechain");
    let descriptor = fixture.descriptor();

    let mut engine = Engine::new(Box::new(HostLoader::new()));
    let key = engine.add_chain("Key", 1);
    engine.set_chain_input(key, Some(1)).unwrap();
    let program = engine.add_chain("Program", 1);
    engine.set_chain_input(program, Some(0)).unwrap();
    engine.set_chain_output(program, Some(0)).unwrap();
    let slot = engine.add_plugin(program, None, &descriptor).unwrap();
    assert_eq!(engine.slot(slot).unwrap().sidechain_inputs(), 1);

    let mut rt = engine
        .start(AudioConfig {
            sample_rate: 48_000.0,
            max_block: BLOCK,
            inputs: 2,
            outputs: 1,
        })
        .unwrap();
    let run = |rt: &mut olh_core::RtProcessor| -> f32 {
        let program = vec![0.5_f32; BLOCK * 4];
        let key = vec![0.25_f32; BLOCK * 4];
        let mut out = vec![0.0_f32; BLOCK * 4];
        rt.process_planar(&[&program, &key], &mut [&mut out]);
        *out.last().unwrap()
    };

    // Switching a sidechain bus on or off restarts the plugin: the audio
    // thread lets go of it, the engine re-activates it, and the audio thread
    // picks up the new graph.
    let settle = |engine: &mut Engine, rt: &mut olh_core::RtProcessor| {
        for _ in 0..3 {
            run(rt);
            engine.idle();
        }
    };

    assert!(close(run(&mut rt), 0.5));
    engine
        .set_sidechain(slot, Some(SidechainSource::Chain(key)))
        .unwrap();
    assert_eq!(
        engine.sidechain(slot),
        SidechainPatch::From(SidechainSource::Chain(key))
    );
    settle(&mut engine, &mut rt);
    assert!(close(run(&mut rt), 0.75));

    // Straight from a hardware input: the bus stays on, nothing restarts.
    engine
        .set_sidechain(slot, Some(SidechainSource::Hardware(1)))
        .unwrap();
    assert!(close(run(&mut rt), 0.75));

    engine.set_sidechain(slot, None).unwrap();
    assert_eq!(engine.sidechain(slot), SidechainPatch::None);
    settle(&mut engine, &mut rt);
    assert!(close(run(&mut rt), 0.5));

    drop(rt);
    engine.stop().unwrap();
}

#[test]
fn the_engine_hosts_vst3_plugins() {
    let fixture = Fixture::new("engine");
    let descriptor = fixture.descriptor();

    let mut engine = Engine::new(Box::new(HostLoader::new()));
    let chain = engine.add_chain("Bus", 2);
    engine.set_chain_input(chain, Some(0)).unwrap();
    engine.set_chain_output(chain, Some(0)).unwrap();
    let slot = engine.add_plugin(chain, None, &descriptor).unwrap();
    let second = engine.add_plugin(chain, None, &descriptor).unwrap();

    let mut rt = engine
        .start(AudioConfig {
            sample_rate: 48_000.0,
            max_block: BLOCK,
            inputs: 2,
            outputs: 2,
        })
        .unwrap();
    assert!(engine.slot(slot).unwrap().is_active());
    assert_eq!(engine.chain(chain).unwrap().latency(), 2 * LATENCY_SAMPLES);

    let run = |rt: &mut olh_core::RtProcessor| -> f32 {
        let input = vec![0.5_f32; BLOCK * 4];
        let mut left = vec![0.0_f32; BLOCK * 4];
        let mut right = vec![0.0_f32; BLOCK * 4];
        rt.process_planar(&[&input, &input], &mut [&mut left, &mut right]);
        *left.last().unwrap()
    };

    assert!(close(run(&mut rt), 0.5));
    engine.set_param(slot, PARAM_GAIN, 0.25).unwrap();
    engine.set_param(second, PARAM_GAIN, 0.25).unwrap();
    assert!(close(run(&mut rt), 0.125));
    let quiet = engine.capture_snapshot("Quiet");

    engine.set_param(slot, PARAM_GAIN, 0.5).unwrap();
    engine.set_param(second, PARAM_GAIN, 0.5).unwrap();
    assert!(close(run(&mut rt), 0.5));

    engine.recall_snapshot(quiet).unwrap();
    assert!(close(run(&mut rt), 0.125));

    // Save, and load into a fresh engine.
    let json = engine.to_session().to_json().unwrap();
    let mut other = Engine::new(Box::new(HostLoader::new()));
    let mut other_rt = other
        .start(AudioConfig {
            sample_rate: 48_000.0,
            max_block: BLOCK,
            inputs: 2,
            outputs: 2,
        })
        .unwrap();
    let warnings = other.load_session(Session::from_json(&json).unwrap());
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(close(run(&mut other_rt), 0.125));
    assert_eq!(other.param_value(slot, PARAM_GAIN), Some(0.25));

    // Removing a plugin while audio runs.
    engine.remove_plugin(second).unwrap();
    assert!(close(run(&mut rt), 0.25));
    engine.idle();

    drop(rt);
    engine.stop().unwrap();
    drop(other_rt);
    other.stop().unwrap();
}

#[test]
fn problems_are_reported_not_fatal() {
    let fixture = Fixture::new("errors");
    let mut loader = HostLoader::new();
    let good = fixture.descriptor();

    // A class id the bundle does not contain.
    let mut wrong_class = good.clone();
    wrong_class.id = "00000000000000000000000000000001".into();
    assert!(loader.instantiate(&wrong_class).is_err());

    // Not a class id at all.
    let mut malformed = good.clone();
    malformed.id = "nonsense".into();
    assert!(matches!(
        loader.instantiate(&malformed),
        Err(PluginError::NotFound(_))
    ));

    // A bundle that is not there (and not in any scan).
    let mut missing = good.clone();
    missing.id = "FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF".into();
    missing.path = Path::new("/nonexistent/Nope.vst3").to_path_buf();
    let err = loader.instantiate(&missing).err().expect("must fail");
    println!("{err}");
    assert!(matches!(err, PluginError::NotFound(_)));

    // And the loader still works afterwards.
    assert!(loader.instantiate(&good).is_ok());
}
