//! The null driver runs a real engine on its own thread.

use std::time::{Duration, Instant};

use olh_audio::{devices, prepare, StreamRequest, NULL_DEVICE_ID};
use olh_core::builtin::{self, tone, BuiltinLoader};
use olh_core::Engine;

#[test]
fn the_null_driver_is_always_listed_last() {
    let list = devices();
    let null = list.last().expect("at least the null driver");
    assert_eq!(null.id, NULL_DEVICE_ID);
    assert!(null.outputs >= 2);
    assert!(null.sample_rates.contains(&48_000.0));
}

#[test]
fn engine_runs_on_the_null_driver() {
    let mut engine = Engine::new(Box::new(BuiltinLoader));
    let chain = engine.add_chain("Tone", 2);
    engine.set_chain_output(chain, Some(0)).unwrap();
    let slot = engine
        .add_plugin(chain, None, &builtin::descriptor("tone").unwrap())
        .unwrap();
    engine.set_param(slot, tone::ENABLED, 1.0).unwrap();

    let prepared = prepare(&StreamRequest {
        sample_rate: Some(44_100.0),
        buffer_size: Some(64),
        ..StreamRequest::device(NULL_DEVICE_ID)
    })
    .unwrap();
    let info = prepared.info().clone();
    assert_eq!(info.sample_rate, 44_100.0);
    assert_eq!(info.buffer_size, 64);
    assert!(info.round_trip_ms() > 0.0);
    // No converters and no device: only its buffer, each way.
    assert_eq!(info.input_latency.total(), 64);
    assert_eq!(info.output_latency.buffer, 64);
    assert_eq!(info.round_trip(), 128);
    let listed = olh_audio::devices();
    let null = listed.iter().find(|d| d.id == NULL_DEVICE_ID).unwrap();
    assert_eq!(null.input_latency.buffer, null.buffer_size);
    let config = info.engine_config();
    assert!(config.max_block >= 64);

    let processor = engine.start(config).unwrap();
    let stream = prepared.start(processor).unwrap();
    assert_eq!(stream.info(), &info);
    assert_eq!(stream.failure(), None);

    // The audio thread is really running: meters move.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut peak = 0.0_f32;
    while peak < 0.05 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
        engine.idle();
        peak = peak.max(engine.take_meters(chain).unwrap().output[0]);
    }
    assert!(peak > 0.05, "tone should reach the meters, got {peak}");
    let stats = engine.stats();
    assert!(stats.running);
    // Each buffer the driver asks for is timed against its own duration.
    assert!(
        (stats.buffer_time - 64.0 / 44_100.0).abs() < 1e-7,
        "{stats:?}"
    );
    assert!(stats.processing_time > 0.0, "{stats:?}");
    assert!(stats.processing_peak >= stats.processing_time, "{stats:?}");

    // Stopping is synchronous: once the stream is dropped the engine can stop.
    drop(stream);
    engine.stop().unwrap();
    assert!(!engine.stats().running);
}

#[test]
fn unknown_devices_are_an_error() {
    let err = prepare(&StreamRequest::device("no-such-device"))
        .err()
        .expect("must fail");
    assert!(err.to_string().contains("no-such-device"), "{err}");
    // Either direction alone is enough to fail: nothing silently stands in.
    for request in [
        StreamRequest {
            input: Some("no-such-input".into()),
            output: Some(NULL_DEVICE_ID.into()),
            ..StreamRequest::default()
        },
        StreamRequest {
            input: Some(NULL_DEVICE_ID.into()),
            output: Some("no-such-output".into()),
            ..StreamRequest::default()
        },
    ] {
        assert!(prepare(&request).is_err(), "{request:?}");
    }
}

#[test]
fn odd_requests_are_clamped() {
    let prepared = prepare(&StreamRequest {
        sample_rate: Some(f64::NAN),
        buffer_size: Some(1),
        ..StreamRequest::device(NULL_DEVICE_ID)
    })
    .unwrap();
    assert_eq!(prepared.info().sample_rate, 48_000.0);
    assert!(prepared.info().buffer_size >= 32);
}

#[test]
fn chains_are_spread_over_the_threads_asked_for() {
    let mut engine = Engine::new(Box::new(BuiltinLoader));
    let mut chains = Vec::new();
    for name in ["Tone A", "Tone B", "Tone C"] {
        let chain = engine.add_chain(name, 2);
        engine.set_chain_output(chain, Some(0)).unwrap();
        let slot = engine
            .add_plugin(chain, None, &builtin::descriptor("tone").unwrap())
            .unwrap();
        engine.set_param(slot, tone::ENABLED, 1.0).unwrap();
        chains.push(chain);
    }
    let prepared = prepare(&StreamRequest {
        buffer_size: Some(64),
        threads: Some(3),
        ..StreamRequest::device(NULL_DEVICE_ID)
    })
    .unwrap();
    assert_eq!(prepared.info().threads, 3);
    let processor = engine.start(prepared.info().engine_config()).unwrap();
    let stream = prepared.start(processor).unwrap();
    assert_eq!(engine.stats().threads, 3);

    // Every chain is processed.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut peaks = [0.0_f32; 3];
    while peaks.iter().any(|p| *p < 0.05) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
        engine.idle();
        for (peak, chain) in peaks.iter_mut().zip(&chains) {
            *peak = peak.max(engine.take_meters(*chain).unwrap().output[0]);
        }
    }
    assert!(peaks.iter().all(|p| *p >= 0.05), "{peaks:?}");

    // Automatic is at least one thread.
    assert!(olh_audio::cores::automatic_threads() >= 1);
    drop(stream);
    engine.stop().unwrap();
}
