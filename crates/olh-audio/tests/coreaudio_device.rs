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
    }
    assert_eq!(list.last().unwrap().id, NULL_DEVICE_ID);
}

#[test]
fn the_default_device_runs_the_engine() {
    let has_hardware = devices().iter().any(|d| d.id != NULL_DEVICE_ID);
    let prepared = prepare(&StreamRequest::default()).expect("prepare default device");
    let info = prepared.info().clone();
    println!("opened: {info:?}");
    println!("round trip: {:.2} ms", info.round_trip_ms());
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
    while engine.stats().frames_processed < info.sample_rate as u64 / 4 && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(20));
        engine.idle();
    }
    let stats = engine.stats();
    println!(
        "processed {} frames, load {:.1} %, peak {:.1} %, xruns {}",
        stats.frames_processed,
        stats.load * 100.0,
        stats.load_peak * 100.0,
        stream.xruns()
    );
    assert!(
        stats.frames_processed >= info.sample_rate as u64 / 4,
        "the device callback should be running"
    );
    assert_eq!(stream.failure(), None);

    drop(stream);
    engine
        .stop()
        .expect("stream drop must release the processor");

    // The device can be reopened with an explicit configuration.
    if has_hardware {
        let again = prepare(&StreamRequest {
            device: Some(info.device_id.clone()),
            sample_rate: Some(info.sample_rate),
            buffer_size: Some(256),
        })
        .expect("reopen");
        println!("reopened with buffer {}", again.info().buffer_size);
        let processor = engine.start(again.info().engine_config()).unwrap();
        let stream = again.start(processor).expect("restart");
        std::thread::sleep(Duration::from_millis(100));
        drop(stream);
        engine.stop().unwrap();
    }
}
