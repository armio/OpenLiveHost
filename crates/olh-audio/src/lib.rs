//! # olh-audio
//!
//! Audio device, MIDI and OSC I/O for OpenLiveHost.
//!
//! * macOS: a native CoreAudio backend that runs input and output in a
//!   **single** HAL IOProc. Duplex in one callback means no intermediate
//!   buffering between capture and playback — the lowest round-trip latency
//!   the hardware offers. Input and output can be different devices: they
//!   are then combined in a private aggregate device, clocked by the output,
//!   and still run in one callback.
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
//!
//! [`AudioManager`] keeps the two in step for a program that restarts audio
//! with other settings while it runs.

use olh_core::{AudioConfig, RtProcessor};

pub use manager::{AudioManager, RestartError};

#[cfg(target_os = "macos")]
mod coreaudio;
pub mod cores;
mod manager;
pub mod midi;
mod null;
pub mod osc;
pub mod osc_control;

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
    /// What the driver reports for each direction at the current buffer
    /// size; see [`Latency::with_buffer`] for another.
    pub input_latency: Latency,
    pub output_latency: Latency,
}

/// How late one direction of an audio interface is, in frames, as its
/// driver reports it. The parts add up: a signal is `total()` frames late
/// between the converter and the engine, or the engine and the converter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Latency {
    /// The converters and anything else the driver puts in the stream.
    pub converter: u32,
    /// The device itself: its transport, its own buffering.
    pub device: u32,
    /// The margin the driver keeps between its position and the engine's.
    pub safety_offset: u32,
    /// The buffer the engine fills or empties in one go.
    pub buffer: u32,
}

impl Latency {
    pub fn total(&self) -> u32 {
        self.converter + self.device + self.safety_offset + self.buffer
    }

    pub fn ms(&self, sample_rate: f64) -> f64 {
        if sample_rate > 0.0 {
            f64::from(self.total()) / sample_rate * 1000.0
        } else {
            0.0
        }
    }

    /// The same interface at another buffer size: only the buffer changes.
    pub fn with_buffer(self, buffer: u32) -> Self {
        Self { buffer, ..self }
    }
}

/// What to open and how.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StreamRequest {
    /// The device the inputs come from: an id from [`devices`],
    /// [`NULL_DEVICE_ID`] for no inputs, or `None` for the system's default
    /// input.
    pub input: Option<String>,
    /// The device the outputs go to, the same way: [`NULL_DEVICE_ID`] for no
    /// outputs, `None` for the system's default output. With neither a
    /// device, the null driver runs the session against a clock.
    pub output: Option<String>,
    /// `None` keeps the device's current rate.
    pub sample_rate: Option<f64>,
    /// `None` keeps the device's current buffer size.
    pub buffer_size: Option<u32>,
    /// Threads to process audio on, the device's own included: chains that
    /// do not feed each other run on separate cores. `None` for automatic
    /// (see [`cores::automatic_threads`]).
    pub threads: Option<usize>,
}

impl StreamRequest {
    /// One device for both directions.
    pub fn device(id: impl Into<String>) -> Self {
        let id = id.into();
        Self {
            input: Some(id.clone()),
            output: Some(id),
            ..Self::default()
        }
    }

    /// Neither direction has a device: the null driver.
    pub fn is_null(&self) -> bool {
        self.input.as_deref() == Some(NULL_DEVICE_ID)
            && self.output.as_deref() == Some(NULL_DEVICE_ID)
    }

    /// Whether a particular device was asked for, rather than the system's
    /// defaults.
    pub fn names_a_device(&self) -> bool {
        [&self.input, &self.output]
            .into_iter()
            .any(|d| d.as_deref().is_some_and(|id| id != NULL_DEVICE_ID))
    }
}

/// One of the devices a stream uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceRef {
    pub id: String,
    pub name: String,
}

/// The configuration a stream actually runs with.
#[derive(Clone, Debug, PartialEq)]
pub struct StreamInfo {
    /// What runs: one device's id, or both ids for two devices.
    pub device_id: String,
    /// What runs, in words: a device's name, or `Input → Output`.
    pub device_name: String,
    /// The device each direction uses, if any.
    pub input_device: Option<DeviceRef>,
    pub output_device: Option<DeviceRef>,
    pub sample_rate: f64,
    /// Frames per device callback.
    pub buffer_size: u32,
    pub inputs: usize,
    pub outputs: usize,
    /// What the driver reports for each direction, the buffer included.
    /// Zero frames in a direction the stream does not use.
    pub input_latency: Latency,
    pub output_latency: Latency,
    /// Threads processing audio: the device's own and its helpers.
    pub threads: usize,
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

    /// Hardware round-trip latency in milliseconds (plugins not included):
    /// from a signal reaching the input converter to it leaving the output
    /// converter, through an engine that adds nothing.
    pub fn round_trip_ms(&self) -> f64 {
        self.input_latency.ms(self.sample_rate) + self.output_latency.ms(self.sample_rate)
    }

    /// Hardware round-trip latency in frames.
    pub fn round_trip(&self) -> u32 {
        self.input_latency.total() + self.output_latency.total()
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
    if request.is_null() {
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
            Err(AudioError::DeviceNotFound(_)) if !request.names_a_device() => {
                Ok(prepare_null(request))
            }
            Err(err) => Err(err),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let named = [&request.input, &request.output]
            .into_iter()
            .flatten()
            .find(|id| id.as_str() != NULL_DEVICE_ID);
        match named {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_interfaces_latency_is_the_sum_of_its_parts() {
        let input = Latency {
            converter: 32,
            device: 24,
            safety_offset: 16,
            buffer: 128,
        };
        assert_eq!(input.total(), 200);
        assert!((input.ms(48_000.0) - 4.1667).abs() < 1e-3);
        assert_eq!(input.ms(0.0), 0.0);
        // Another buffer size changes only the buffer.
        let smaller = input.with_buffer(64);
        assert_eq!(smaller.total(), 136);
        assert_eq!(smaller.converter, 32);

        let info = StreamInfo {
            device_id: "x".into(),
            device_name: "X".into(),
            input_device: None,
            output_device: None,
            sample_rate: 48_000.0,
            buffer_size: 128,
            inputs: 2,
            outputs: 2,
            input_latency: input,
            output_latency: Latency {
                converter: 40,
                buffer: 128,
                ..Latency::default()
            },
            threads: 1,
        };
        assert_eq!(info.round_trip(), 368);
        assert!((info.round_trip_ms() - 368.0 / 48.0).abs() < 1e-9);
    }

    #[test]
    fn a_request_says_which_device_each_way() {
        let both = StreamRequest::device("scarlett");
        assert_eq!(both.input.as_deref(), Some("scarlett"));
        assert_eq!(both.output.as_deref(), Some("scarlett"));
        assert!(both.names_a_device());
        // Neither: the null driver.
        let none = StreamRequest::device(NULL_DEVICE_ID);
        assert!(none.is_null() && !none.names_a_device());
        // The system's defaults name no device, and are not the null driver.
        let defaults = StreamRequest::default();
        assert!(!defaults.is_null() && !defaults.names_a_device());
        // An input and no output.
        let input_only = StreamRequest {
            input: Some("mic".into()),
            output: Some(NULL_DEVICE_ID.into()),
            ..StreamRequest::default()
        };
        assert!(!input_only.is_null() && input_only.names_a_device());
    }

    #[test]
    fn the_null_driver_is_what_runs_with_no_device_either_way() {
        let prepared = prepare(&StreamRequest::device(NULL_DEVICE_ID)).unwrap();
        assert_eq!(prepared.info().device_id, NULL_DEVICE_ID);
        // Off macOS there is nothing else to open; a named device is an
        // error rather than a silent fallback.
        #[cfg(not(target_os = "macos"))]
        {
            let missing = StreamRequest {
                input: Some(NULL_DEVICE_ID.into()),
                output: Some("scarlett".into()),
                ..StreamRequest::default()
            };
            assert!(matches!(
                prepare(&missing),
                Err(AudioError::DeviceNotFound(id)) if id == "scarlett"
            ));
            assert_eq!(
                prepare(&StreamRequest::default()).unwrap().info().device_id,
                NULL_DEVICE_ID
            );
        }
    }
}
