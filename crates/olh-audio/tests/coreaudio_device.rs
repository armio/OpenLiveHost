//! The CoreAudio backend against whatever hardware the machine has. On a
//! machine without any audio device the test reports that and passes.
#![cfg(target_os = "macos")]

use std::time::{Duration, Instant};

use olh_audio::{devices, prepare, StreamRequest, NULL_DEVICE_ID};
use olh_core::builtin::{self, tone, BuiltinLoader};
use olh_core::Engine;

#[test]
fn devices_are_listed_with_their_capabilities() {
    let list = devices();
    println!("{} audio devices:", list.len());
    for d in &list {
        println!(
            "  {:<40} {:>2} in / {:>2} out  {:>6} Hz  buffer {:>4} ({}..{})  rates {:?}{}{}",
            d.name,
            d.inputs,
            d.outputs,
            d.sample_rate,
            d.buffer_size,
            d.buffer_size_range.0,
            d.buffer_size_range.1,
            d.sample_rates,
            if d.is_default_input {
                "  [default in]"
            } else {
                ""
            },
            if d.is_default_output {
                "  [default out]"
            } else {
                ""
            },
        );
        assert!(!d.id.is_empty());
        assert!(!d.name.is_empty());
        assert!(d.inputs + d.outputs > 0);
        println!(
            "      latency in {:?} = {:.2} ms, out {:?} = {:.2} ms",
            d.input_latency,
            d.input_latency.ms(d.sample_rate),
            d.output_latency,
            d.output_latency.ms(d.sample_rate)
        );
        // A direction the device has includes its buffer; one it lacks is
        // nothing at all.
        for (latency, channels) in [(d.input_latency, d.inputs), (d.output_latency, d.outputs)] {
            if channels > 0 {
                assert_eq!(latency.buffer, d.buffer_size, "{}", d.name);
            } else {
                assert_eq!(latency.total(), 0, "{}", d.name);
            }
        }
    }
    assert_eq!(list.last().unwrap().id, NULL_DEVICE_ID);
}

#[test]
fn the_default_device_runs_the_engine() {
    let has_hardware = devices().iter().any(|d| d.id != NULL_DEVICE_ID);
    let prepared = prepare(&StreamRequest::default()).expect("prepare default device");
    let info = prepared.info().clone();
    println!("opened: {info:?}");
    println!(
        "round trip: {:.2} ms (in {:?}, out {:?})",
        info.round_trip_ms(),
        info.input_latency,
        info.output_latency
    );
    // The buffer is part of each way it runs, and nothing more is assumed.
    if info.inputs > 0 {
        assert_eq!(info.input_latency.buffer, info.buffer_size);
    }
    if info.outputs > 0 {
        assert_eq!(info.output_latency.buffer, info.buffer_size);
    }
    assert!(info.round_trip() >= info.buffer_size);
    if !has_hardware {
        println!("no audio hardware on this machine; the null driver was used");
        assert_eq!(info.device_id, NULL_DEVICE_ID);
    }
    assert!(info.sample_rate > 0.0);
    assert!(info.buffer_size > 0);

    // A muted test tone: the engine does real work without making noise.
    let mut engine = Engine::new(Box::new(BuiltinLoader));
    let chain = engine.add_chain("Tone", 2);
    engine.set_chain_output(chain, Some(0)).unwrap();
    engine.set_chain_mute(chain, true).unwrap();
    let slot = engine
        .add_plugin(chain, None, &builtin::descriptor("tone").unwrap())
        .unwrap();
    engine.set_param(slot, tone::ENABLED, 1.0).unwrap();

    let processor = engine.start(info.engine_config()).unwrap();
    let stream = prepared.start(processor).expect("start stream");

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut stats = engine.stats();
    // Peaks are "since the last look": keep the worst of them.
    let (mut worst_load, mut slowest) = (0.0_f32, 0.0_f32);
    while stats.frames_processed < info.sample_rate as u64 / 4 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        engine.idle();
        stats = engine.stats();
        worst_load = worst_load.max(stats.load_peak);
        slowest = slowest.max(stats.processing_peak);
    }
    println!(
        "processed {} frames, load {:.1} %, peak {:.1} %, \
         processing {:.3} ms, slowest {:.3} ms of {:.3} ms, xruns {}",
        stats.frames_processed,
        stats.load * 100.0,
        worst_load * 100.0,
        stats.processing_time * 1000.0,
        slowest * 1000.0,
        stats.buffer_time * 1000.0,
        stream.xruns()
    );
    assert!(
        stats.frames_processed >= info.sample_rate as u64 / 4,
        "the device callback should be running"
    );
    // Every device buffer is timed, against a duration no longer than the
    // largest buffer the engine was started for.
    assert!(stats.processing_time > 0.0 && slowest > 0.0, "{stats:?}");
    let longest = info.engine_config().max_block as f32 / info.sample_rate as f32;
    assert!(
        stats.buffer_time > 0.0 && stats.buffer_time <= longest * 1.001,
        "a buffer of {} s, expected at most {longest} s",
        stats.buffer_time
    );
    assert_eq!(stream.failure(), None);

    drop(stream);
    engine
        .stop()
        .expect("stream drop must release the processor");

    // The device can be reopened with an explicit configuration.
    if has_hardware {
        let again = prepare(&StreamRequest {
            input: info.input_device.as_ref().map(|d| d.id.clone()),
            output: info.output_device.as_ref().map(|d| d.id.clone()),
            sample_rate: Some(info.sample_rate),
            buffer_size: Some(256),
            threads: Some(2),
        })
        .expect("reopen");
        assert_eq!(again.info().threads, 2);
        println!("reopened with buffer {}", again.info().buffer_size);
        let processor = engine.start(again.info().engine_config()).unwrap();
        let stream = again.start(processor).expect("restart");
        std::thread::sleep(Duration::from_millis(100));
        // The device's thread and one helper, which joined its workgroup.
        assert_eq!(engine.stats().threads, 2);
        drop(stream);
        engine.stop().unwrap();
    }
}

#[test]
fn an_input_and_an_output_on_different_devices_run_together() {
    // Needs a device with inputs and another with outputs, which a Mac with
    // a microphone and speakers has, and a CI machine may not.
    let list = devices();
    let input = list.iter().find(|d| d.id != NULL_DEVICE_ID && d.inputs > 0);
    let output = input.and_then(|i| {
        list.iter()
            .find(|d| d.id != NULL_DEVICE_ID && d.outputs > 0 && d.id != i.id)
    });
    let (Some(input), Some(output)) = (input, output) else {
        println!("no two separate devices to combine on this machine");
        return;
    };
    println!("combining {} and {}", input.name, output.name);
    let prepared = prepare(&StreamRequest {
        input: Some(input.id.clone()),
        output: Some(output.id.clone()),
        ..StreamRequest::default()
    })
    .expect("combine two devices");
    let info = prepared.info().clone();
    println!("opened: {info:?}");
    // The stream has exactly the input device's inputs and the output
    // device's outputs, and says which device each direction uses.
    assert_eq!(info.inputs, input.inputs);
    assert_eq!(info.outputs, output.outputs);
    assert_eq!(info.input_device.as_ref().unwrap().id, input.id);
    assert_eq!(info.output_device.as_ref().unwrap().id, output.id);
    assert!(info.device_name.contains('→'));

    let mut engine = Engine::new(Box::new(BuiltinLoader));
    let processor = engine.start(info.engine_config()).unwrap();
    let stream = prepared
        .start(processor)
        .expect("start the combined device");
    let started = Instant::now();
    while engine.stats().frames_processed == 0 && started.elapsed() < Duration::from_secs(2) {
        engine.idle();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(engine.stats().frames_processed > 0, "no audio ran");
    assert_eq!(stream.failure(), None);
    drop(stream);
    engine.stop().unwrap();

    // The private aggregate goes with the stream.
    assert!(!devices()
        .iter()
        .any(|d| d.name.starts_with("OpenLiveHost:")));
}

#[test]
fn one_direction_can_have_no_device() {
    let Some(output) = devices()
        .into_iter()
        .find(|d| d.id != NULL_DEVICE_ID && d.outputs > 0)
    else {
        println!("no output device on this machine");
        return;
    };
    let prepared = prepare(&StreamRequest {
        input: Some(NULL_DEVICE_ID.into()),
        output: Some(output.id.clone()),
        ..StreamRequest::default()
    })
    .expect("outputs only");
    assert_eq!(prepared.info().inputs, 0);
    assert_eq!(prepared.info().outputs, output.outputs);
    assert!(prepared.info().input_device.is_none());
    assert_eq!(prepared.info().input_latency.total(), 0);
}
