//! # olh-audio
//!
//! Audio device and MIDI I/O for OpenLiveHost.
//!
//! * macOS: a native CoreAudio backend that runs input and output of one
//!   device in a **single** HAL IOProc. Duplex in one callback means no
//!   intermediate buffering between capture and playback — the lowest
//!   round-trip latency the hardware offers.
//! * everywhere: a null driver that runs the engine against a clock, so
//!   sessions can be built and plugins edited without an interface.
//!
//! Opening a device is split in two because the engine needs the final
//! sample rate, block size and channel counts before it can activate
//! plugins:
//!
//! ```no_run
//! # use olh_audio::{prepare, StreamRequest};
//! # use olh_core::{builtin::BuiltinLoader, Engine};
//! # let mut engine = Engine::new(Box::new(BuiltinLoader));
//! let prepared = prepare(&StreamRequest::default())?;       // configures the device
//! let processor = engine.start(prepared.info().engine_config())?; // activates plugins
//! let stream = prepared.start(processor)?;                   // audio is running
//! // ...
//! drop(stream);                                              // audio stopped
//! engine.stop()?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use olh_core::{AudioConfig, RtProcessor};

#[cfg(target_os = "macos")]
mod coreaudio;
pub mod midi;
mod null;

/// Identifier of the null driver in [`devices`] and [`StreamRequest`].
pub const NULL_DEVICE_ID: &str = "null";

/// Smallest engine block size plugins are activated with. Devices running
/// smaller buffers simply deliver shorter blocks.
const MIN_ENGINE_BLOCK: usize = 512;

#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("audio device not found: {0}")]
    DeviceNotFound(String),
    #[error("{0}")]
    Backend(String),
}

/// An audio device that can be opened.
#[derive(Clone, Debug, PartialEq)]
pub struct DeviceInfo {
    /// Stable identifier (the device UID on macOS).
    pub id: String,
    pub name: String,
    pub inputs: usize,
    pub outputs: usize,
    /// Nominal sample rates the device supports.
    pub sample_rates: Vec<f64>,
    /// Smallest and largest buffer size in frames.
    pub buffer_size_range: (u32, u32),
    pub sample_rate: f64,
    pub buffer_size: u32,
    pub is_default_input: bool,
    pub is_default_output: bool,
}

/// What to open and how.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StreamRequest {
    /// Device id from [`devices`]; `None` picks the system default output
    /// device (or the null driver if there is none).
    pub device: Option<String>,
    /// `None` keeps the device's current rate.
    pub sample_rate: Option<f64>,
    /// `None` keeps the device's current buffer size.
    pub buffer_size: Option<u32>,
}

/// The configuration a stream actually runs with.
#[derive(Clone, Debug, PartialEq)]
pub struct StreamInfo {
    pub device_id: String,
    pub device_name: String,
    pub sample_rate: f64,
    /// Frames per device callback.
    pub buffer_size: u32,
    pub inputs: usize,
    pub outputs: usize,
    /// Reported device latencies in frames, including the buffer itself.
    pub input_latency: u32,
    pub output_latency: u32,
}

impl StreamInfo {
    /// The configuration to start the engine with for this stream.
    pub fn engine_config(&self) -> AudioConfig {
        AudioConfig {
            sample_rate: self.sample_rate,
            max_block: (self.buffer_size as usize).max(MIN_ENGINE_BLOCK),
            inputs: self.inputs,
            outputs: self.outputs,
        }
    }

    /// Hardware round-trip latency in milliseconds (plugins not included).
    pub fn round_trip_ms(&self) -> f64 {
        (self.input_latency + self.output_latency) as f64 / self.sample_rate * 1000.0
    }
}

/// A running audio stream. Dropping it stops audio and releases the
/// engine's processor.
pub trait AudioStream {
    fn info(&self) -> &StreamInfo;

    /// Number of processing overloads (dropouts) the device has reported.
    fn xruns(&self) -> u64;

    /// `Some(reason)` once the stream can no longer run as configured —
    /// the device was unplugged or its format was changed from outside. The
    /// stream should then be dropped and reopened.
    fn failure(&self) -> Option<String>;
}

enum PreparedKind {
    Null(null::Prepared),
    #[cfg(target_os = "macos")]
    CoreAudio(coreaudio::Prepared),
}

/// A configured device, ready to start once the engine has been started
/// with [`StreamInfo::engine_config`].
pub struct PreparedStream {
    info: StreamInfo,
    kind: PreparedKind,
}

impl PreparedStream {
    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    /// Start calling `processor` from the device's audio thread.
    pub fn start(self, processor: RtProcessor) -> Result<Box<dyn AudioStream>, AudioError> {
        match self.kind {
            PreparedKind::Null(prepared) => Ok(Box::new(prepared.start(self.info, processor))),
            #[cfg(target_os = "macos")]
            PreparedKind::CoreAudio(prepared) => {
                Ok(Box::new(prepared.start(self.info, processor)?))
            }
        }
    }
}

/// List the devices that can be opened. The null driver is always last.
pub fn devices() -> Vec<DeviceInfo> {
    let mut list = hardware_devices();
    list.push(null::device_info());
    list
}

#[cfg(target_os = "macos")]
fn hardware_devices() -> Vec<DeviceInfo> {
    coreaudio::devices()
}

#[cfg(not(target_os = "macos"))]
fn hardware_devices() -> Vec<DeviceInfo> {
    Vec::new()
}

/// Configure a device for the request. Nothing is running yet.
pub fn prepare(request: &StreamRequest) -> Result<PreparedStream, AudioError> {
    if request.device.as_deref() == Some(NULL_DEVICE_ID) {
        return Ok(prepare_null(request));
    }
    #[cfg(target_os = "macos")]
    {
        match coreaudio::prepare(request) {
            Ok((info, prepared)) => Ok(PreparedStream {
                info,
                kind: PreparedKind::CoreAudio(prepared),
            }),
            // No default device at all (a headless machine): run on the clock.
            Err(AudioError::DeviceNotFound(_)) if request.device.is_none() => {
                Ok(prepare_null(request))
            }
            Err(err) => Err(err),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        match &request.device {
            None => Ok(prepare_null(request)),
            Some(id) => Err(AudioError::DeviceNotFound(id.clone())),
        }
    }
}

fn prepare_null(request: &StreamRequest) -> PreparedStream {
    let (info, prepared) = null::prepare(request);
    PreparedStream {
        info,
        kind: PreparedKind::Null(prepared),
    }
}
