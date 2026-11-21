//! The null driver: runs the engine against the system clock with silent
//! inputs and discarded outputs.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use olh_core::RtProcessor;

use crate::{cores, AudioStream, DeviceInfo, Latency, StreamInfo, StreamRequest, NULL_DEVICE_ID};

const NAME: &str = "No audio device";
const CHANNELS: usize = 2;
const DEFAULT_RATE: f64 = 48_000.0;
const DEFAULT_BUFFER: u32 = 512;
const RATES: [f64; 4] = [44_100.0, 48_000.0, 88_200.0, 96_000.0];
const BUFFER_RANGE: (u32, u32) = (32, 4096);

pub fn device_info() -> DeviceInfo {
    DeviceInfo {
        id: NULL_DEVICE_ID.to_string(),
        name: NAME.to_string(),
        inputs: CHANNELS,
        outputs: CHANNELS,
        sample_rates: RATES.to_vec(),
        buffer_size_range: BUFFER_RANGE,
        sample_rate: DEFAULT_RATE,
        buffer_size: DEFAULT_BUFFER,
        is_default_input: false,
        is_default_output: false,
        input_latency: buffer_only(DEFAULT_BUFFER),
        output_latency: buffer_only(DEFAULT_BUFFER),
    }
}

/// The null driver has no converters and no device: only its buffer.
fn buffer_only(buffer: u32) -> Latency {
    Latency {
        buffer,
        ..Latency::default()
    }
}

pub struct Prepared;

pub fn prepare(request: &StreamRequest) -> (StreamInfo, Prepared) {
    let sample_rate = request
        .sample_rate
        .filter(|r| r.is_finite() && *r >= 8_000.0 && *r <= 384_000.0)
        .unwrap_or(DEFAULT_RATE);
    let buffer_size = request
        .buffer_size
        .unwrap_or(DEFAULT_BUFFER)
        .clamp(BUFFER_RANGE.0, BUFFER_RANGE.1);
    let info = StreamInfo {
        device_id: NULL_DEVICE_ID.to_string(),
        device_name: NAME.to_string(),
        input_device: None,
        output_device: None,
        sample_rate,
        buffer_size,
        inputs: CHANNELS,
        outputs: CHANNELS,
        input_latency: buffer_only(buffer_size),
        output_latency: buffer_only(buffer_size),
        threads: cores::threads_for(request.threads, None),
    };
    (info, Prepared)
}

impl Prepared {
    pub fn start(self, info: StreamInfo, mut processor: RtProcessor) -> NullStream {
        processor.set_core_probe(cores::core_probe());
        processor.start_helpers(info.threads.saturating_sub(1), None);
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let frames = info.buffer_size as usize;
        let period = Duration::from_secs_f64(frames as f64 / info.sample_rate);
        let outputs = info.outputs;
        let thread = std::thread::Builder::new()
            .name("olh-null-audio".into())
            .spawn(move || {
                let mut processor = processor;
                let mut output = vec![0.0_f32; frames * outputs];
                let mut next = Instant::now();
                while !thread_stop.load(Ordering::Relaxed) {
                    processor.process_interleaved(&[], 0, &mut output, outputs);
                    next += period;
                    let now = Instant::now();
                    if next > now {
                        std::thread::sleep(next - now);
                    } else if now - next > Duration::from_millis(250) {
                        // The machine slept or stalled: do not try to catch up.
                        next = now;
                    }
                }
                // `processor` is dropped here, on this thread, before the
                // stream's `drop` returns from `join`.
            })
            .expect("failed to spawn the null audio thread");
        NullStream {
            info,
            stop,
            thread: Some(thread),
        }
    }
}

pub struct NullStream {
    info: StreamInfo,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl AudioStream for NullStream {
    fn info(&self) -> &StreamInfo {
        &self.info
    }

    fn xruns(&self) -> u64 {
        0
    }

    fn failure(&self) -> Option<String> {
        None
    }
}

impl Drop for NullStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
