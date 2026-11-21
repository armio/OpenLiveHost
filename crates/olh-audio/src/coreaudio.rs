//! Native CoreAudio backend (macOS).
//!
//! The device is driven through a single HAL IOProc, which receives the
//! input buffers and the output buffers of one I/O cycle in the same call.
//! There is no ring buffer between capture and playback, so the round trip
//! is exactly what the hardware and its buffer size dictate.

use std::ffi::c_void;
use std::mem::{size_of, MaybeUninit};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use objc2_core_audio::{
    kAudioDeviceProcessorOverload, kAudioDevicePropertyAvailableNominalSampleRates,
    kAudioDevicePropertyBufferFrameSize, kAudioDevicePropertyBufferFrameSizeRange,
    kAudioDevicePropertyDeviceIsAlive, kAudioDevicePropertyDeviceUID, kAudioDevicePropertyLatency,
    kAudioDevicePropertyNominalSampleRate, kAudioDevicePropertySafetyOffset,
    kAudioDevicePropertyStreamConfiguration, kAudioDevicePropertyStreams,
    kAudioHardwarePropertyDefaultInputDevice, kAudioHardwarePropertyDefaultOutputDevice,
    kAudioHardwarePropertyDevices, kAudioObjectPropertyElementMain, kAudioObjectPropertyName,
    kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyScopeInput,
    kAudioObjectPropertyScopeOutput, kAudioObjectSystemObject, kAudioStreamPropertyLatency,
    AudioDeviceCreateIOProcID, AudioDeviceDestroyIOProcID, AudioDeviceIOProc, AudioDeviceIOProcID,
    AudioDeviceStart, AudioDeviceStop, AudioObjectAddPropertyListener, AudioObjectGetPropertyData,
    AudioObjectGetPropertyDataSize, AudioObjectID, AudioObjectPropertyAddress,
    AudioObjectPropertyScope, AudioObjectPropertySelector, AudioObjectRemovePropertyListener,
    AudioObjectSetPropertyData,
};
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioTimeStamp, AudioValueRange};
use objc2_core_foundation::{CFRetained, CFString};
use olh_core::RtProcessor;

use crate::{AudioError, AudioStream, DeviceInfo, Latency, StreamInfo, StreamRequest};

type OSStatus = i32;

const SYSTEM_OBJECT: AudioObjectID = kAudioObjectSystemObject as AudioObjectID;
const COMMON_RATES: [f64; 8] = [
    44_100.0, 48_000.0, 88_200.0, 96_000.0, 176_400.0, 192_000.0, 352_800.0, 384_000.0,
];
/// How long to wait for a device to switch sample rate.
const RATE_CHANGE_TIMEOUT: Duration = Duration::from_secs(3);

fn status_string(status: OSStatus) -> String {
    let bytes = (status as u32).to_be_bytes();
    if bytes.iter().all(|b| (0x20..0x7F).contains(b)) {
        format!("'{}'", bytes.iter().map(|b| *b as char).collect::<String>())
    } else {
        status.to_string()
    }
}

fn address(
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    }
}

/// Read a fixed-size property.
///
/// # Safety
/// `T` must be the plain C type of the property, valid when zeroed.
unsafe fn get<T>(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
) -> Option<T> {
    let mut address = address(selector, scope);
    let mut value = MaybeUninit::<T>::zeroed();
    let mut size = size_of::<T>() as u32;
    let status = AudioObjectGetPropertyData(
        object,
        NonNull::from(&mut address),
        0,
        ptr::null(),
        NonNull::from(&mut size),
        NonNull::new_unchecked(value.as_mut_ptr().cast::<c_void>()),
    );
    (status == 0).then(|| value.assume_init())
}

/// Size in bytes of a variable-size property.
unsafe fn data_size(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
) -> Option<u32> {
    let mut address = address(selector, scope);
    let mut size = 0_u32;
    let status = AudioObjectGetPropertyDataSize(
        object,
        NonNull::from(&mut address),
        0,
        ptr::null(),
        NonNull::from(&mut size),
    );
    (status == 0).then_some(size)
}

/// Read an array property.
///
/// # Safety
/// `T` must be the plain C element type of the property, valid when zeroed.
unsafe fn get_vec<T: Clone>(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
) -> Vec<T> {
    let Some(size) = data_size(object, selector, scope) else {
        return Vec::new();
    };
    let count = size as usize / size_of::<T>();
    if count == 0 {
        return Vec::new();
    }
    let mut values: Vec<T> = vec![MaybeUninit::<T>::zeroed().assume_init(); count];
    let mut address = address(selector, scope);
    let mut size = (count * size_of::<T>()) as u32;
    let status = AudioObjectGetPropertyData(
        object,
        NonNull::from(&mut address),
        0,
        ptr::null(),
        NonNull::from(&mut size),
        NonNull::new_unchecked(values.as_mut_ptr().cast::<c_void>()),
    );
    if status != 0 {
        return Vec::new();
    }
    values.truncate(size as usize / size_of::<T>());
    values
}

/// Write a fixed-size property.
///
/// # Safety
/// `T` must be the plain C type of the property.
unsafe fn set<T>(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope,
    value: &T,
) -> Result<(), OSStatus> {
    let mut address = address(selector, scope);
    let status = AudioObjectSetPropertyData(
        object,
        NonNull::from(&mut address),
        0,
        ptr::null(),
        size_of::<T>() as u32,
        NonNull::from(value).cast::<c_void>(),
    );
    if status == 0 {
        Ok(())
    } else {
        Err(status)
    }
}

/// Read a string property (the HAL hands over an owned `CFString`).
unsafe fn get_string(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
) -> Option<String> {
    let string: *const CFString = get(object, selector, kAudioObjectPropertyScopeGlobal)?;
    let string = NonNull::new(string as *mut CFString)?;
    Some(CFRetained::from_raw(string).to_string())
}

/// Channels of each stream of a device, in the order the IOProc sees them.
unsafe fn stream_channels(device: AudioObjectID, scope: AudioObjectPropertyScope) -> Vec<usize> {
    let Some(size) = data_size(device, kAudioDevicePropertyStreamConfiguration, scope) else {
        return Vec::new();
    };
    if (size as usize) < size_of::<u32>() {
        return Vec::new();
    }
    // The property is a variable-length AudioBufferList.
    let mut storage = vec![0_u64; (size as usize).div_ceil(size_of::<u64>()).max(3)];
    let mut address = address(kAudioDevicePropertyStreamConfiguration, scope);
    let mut size_io = size;
    let status = AudioObjectGetPropertyData(
        device,
        NonNull::from(&mut address),
        0,
        ptr::null(),
        NonNull::from(&mut size_io),
        NonNull::new_unchecked(storage.as_mut_ptr().cast::<c_void>()),
    );
    if status != 0 {
        return Vec::new();
    }
    buffers(storage.as_ptr().cast::<AudioBufferList>())
        .iter()
        .map(|b| b.mNumberChannels as usize)
        .collect()
}

/// The buffers of a (possibly null) `AudioBufferList`.
///
/// # Safety
/// `list` must be null or point to a valid list that outlives `'a`.
unsafe fn buffers<'a>(list: *const AudioBufferList) -> &'a [AudioBuffer] {
    if list.is_null() {
        return &[];
    }
    let count = (*list).mNumberBuffers as usize;
    let first = ptr::addr_of!((*list).mBuffers).cast::<AudioBuffer>();
    std::slice::from_raw_parts(first, count)
}

unsafe fn sample_rates(device: AudioObjectID) -> Vec<f64> {
    let ranges: Vec<AudioValueRange> = get_vec(
        device,
        kAudioDevicePropertyAvailableNominalSampleRates,
        kAudioObjectPropertyScopeGlobal,
    );
    let mut rates = Vec::new();
    for range in ranges {
        if (range.mMaximum - range.mMinimum).abs() < 0.5 {
            rates.push(range.mMinimum);
        } else {
            // A continuous range: offer the standard rates inside it.
            rates.extend(
                COMMON_RATES
                    .iter()
                    .filter(|r| **r >= range.mMinimum && **r <= range.mMaximum),
            );
        }
    }
    rates.sort_by(|a, b| a.total_cmp(b));
    rates.dedup_by(|a, b| (*a - *b).abs() < 0.5);
    rates
}

unsafe fn default_device(selector: AudioObjectPropertySelector) -> Option<AudioObjectID> {
    get::<AudioObjectID>(SYSTEM_OBJECT, selector, kAudioObjectPropertyScopeGlobal)
        .filter(|id| *id != 0)
}

unsafe fn device_ids() -> Vec<AudioObjectID> {
    get_vec(
        SYSTEM_OBJECT,
        kAudioHardwarePropertyDevices,
        kAudioObjectPropertyScopeGlobal,
    )
}

unsafe fn describe(
    device: AudioObjectID,
    default_input: Option<AudioObjectID>,
    default_output: Option<AudioObjectID>,
) -> Option<DeviceInfo> {
    let id = get_string(device, kAudioDevicePropertyDeviceUID)?;
    let name = get_string(device, kAudioObjectPropertyName).unwrap_or_else(|| id.clone());
    let inputs: usize = stream_channels(device, kAudioObjectPropertyScopeInput)
        .iter()
        .sum();
    let outputs: usize = stream_channels(device, kAudioObjectPropertyScopeOutput)
        .iter()
        .sum();
    if inputs == 0 && outputs == 0 {
        return None;
    }
    let range: AudioValueRange = get(
        device,
        kAudioDevicePropertyBufferFrameSizeRange,
        kAudioObjectPropertyScopeGlobal,
    )
    .unwrap_or(AudioValueRange {
        mMinimum: 16.0,
        mMaximum: 4096.0,
    });
    let buffer_size: u32 = get(
        device,
        kAudioDevicePropertyBufferFrameSize,
        kAudioObjectPropertyScopeGlobal,
    )
    .unwrap_or(0);
    let direction = |channels: usize, scope| {
        if channels > 0 {
            latency(device, scope, buffer_size)
        } else {
            Latency::default()
        }
    };
    Some(DeviceInfo {
        id,
        name,
        inputs,
        outputs,
        sample_rates: sample_rates(device),
        buffer_size_range: (
            range.mMinimum.max(1.0) as u32,
            range.mMaximum.max(1.0) as u32,
        ),
        sample_rate: get(
            device,
            kAudioDevicePropertyNominalSampleRate,
            kAudioObjectPropertyScopeGlobal,
        )
        .unwrap_or(0.0),
        buffer_size,
        is_default_input: default_input == Some(device),
        is_default_output: default_output == Some(device),
        input_latency: direction(inputs, kAudioObjectPropertyScopeInput),
        output_latency: direction(outputs, kAudioObjectPropertyScopeOutput),
    })
}

/// Every CoreAudio device with at least one channel.
pub fn devices() -> Vec<DeviceInfo> {
    // SAFETY: plain property queries on the system object and its devices.
    unsafe {
        let default_input = default_device(kAudioHardwarePropertyDefaultInputDevice);
        let default_output = default_device(kAudioHardwarePropertyDefaultOutputDevice);
        device_ids()
            .into_iter()
            .filter_map(|device| describe(device, default_input, default_output))
            .collect()
    }
}

unsafe fn find_by_uid(uid: &str) -> Option<AudioObjectID> {
    device_ids()
        .into_iter()
        .find(|device| get_string(*device, kAudioDevicePropertyDeviceUID).as_deref() == Some(uid))
}

unsafe fn nominal_rate(device: AudioObjectID) -> Option<f64> {
    get(
        device,
        kAudioDevicePropertyNominalSampleRate,
        kAudioObjectPropertyScopeGlobal,
    )
}

/// What the driver reports for one direction at `buffer` frames: Apple's
/// own sum for when a sample is heard, of the device's latency, its safety
/// offset, the latency of its streams (where converters are reported), and
/// the buffer.
unsafe fn latency(device: AudioObjectID, scope: AudioObjectPropertyScope, buffer: u32) -> Latency {
    // A device with several streams in one direction plays them together;
    // the latest of them is the one that counts.
    let streams: Vec<AudioObjectID> = get_vec(device, kAudioDevicePropertyStreams, scope);
    let converter = streams
        .iter()
        .filter_map(|stream| {
            get::<u32>(
                *stream,
                kAudioStreamPropertyLatency,
                kAudioObjectPropertyScopeGlobal,
            )
        })
        .max()
        .unwrap_or(0);
    Latency {
        converter,
        device: get(device, kAudioDevicePropertyLatency, scope).unwrap_or(0),
        safety_offset: get(device, kAudioDevicePropertySafetyOffset, scope).unwrap_or(0),
        buffer,
    }
}

/// A configured, not yet running device.
pub struct Prepared {
    device: AudioObjectID,
}

/// Apply the request to the device and report the resulting configuration.
pub fn prepare(request: &StreamRequest) -> Result<(StreamInfo, Prepared), AudioError> {
    // SAFETY: property access on valid HAL objects with matching C types.
    unsafe {
        let device = match &request.device {
            Some(uid) => find_by_uid(uid).ok_or_else(|| AudioError::DeviceNotFound(uid.clone()))?,
            None => default_device(kAudioHardwarePropertyDefaultOutputDevice)
                .or_else(|| default_device(kAudioHardwarePropertyDefaultInputDevice))
                .ok_or_else(|| AudioError::DeviceNotFound("no default audio device".into()))?,
        };
        let device_id = get_string(device, kAudioDevicePropertyDeviceUID).unwrap_or_default();
        let device_name =
            get_string(device, kAudioObjectPropertyName).unwrap_or_else(|| device_id.clone());

        if let Some(wanted) = request.sample_rate {
            let current = nominal_rate(device).unwrap_or(0.0);
            if (current - wanted).abs() > 0.5 {
                match set(
                    device,
                    kAudioDevicePropertyNominalSampleRate,
                    kAudioObjectPropertyScopeGlobal,
                    &wanted,
                ) {
                    Ok(()) => {
                        // The switch is asynchronous: wait until it shows.
                        let deadline = Instant::now() + RATE_CHANGE_TIMEOUT;
                        while Instant::now() < deadline
                            && nominal_rate(device).is_none_or(|r| (r - wanted).abs() > 0.5)
                        {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                    }
                    Err(status) => log::warn!(
                        "{device_name}: could not set {wanted} Hz ({})",
                        status_string(status)
                    ),
                }
            }
        }

        if let Some(wanted) = request.buffer_size {
            let range: AudioValueRange = get(
                device,
                kAudioDevicePropertyBufferFrameSizeRange,
                kAudioObjectPropertyScopeGlobal,
            )
            .unwrap_or(AudioValueRange {
                mMinimum: wanted as f64,
                mMaximum: wanted as f64,
            });
            let size =
                (wanted as f64).clamp(range.mMinimum, range.mMaximum.max(range.mMinimum)) as u32;
            if let Err(status) = set(
                device,
                kAudioDevicePropertyBufferFrameSize,
                kAudioObjectPropertyScopeGlobal,
                &size,
            ) {
                log::warn!(
                    "{device_name}: could not set a buffer of {size} frames ({})",
                    status_string(status)
                );
            }
        }

        let sample_rate = nominal_rate(device).filter(|r| *r > 0.0).ok_or_else(|| {
            AudioError::Backend(format!("{device_name} did not report a sample rate"))
        })?;
        let buffer_size: u32 = get(
            device,
            kAudioDevicePropertyBufferFrameSize,
            kAudioObjectPropertyScopeGlobal,
        )
        .filter(|b| *b > 0)
        .unwrap_or(512);
        let inputs: usize = stream_channels(device, kAudioObjectPropertyScopeInput)
            .iter()
            .sum();
        let outputs: usize = stream_channels(device, kAudioObjectPropertyScopeOutput)
            .iter()
            .sum();
        if inputs == 0 && outputs == 0 {
            return Err(AudioError::Backend(format!(
                "{device_name} has no audio channels"
            )));
        }

        let info = StreamInfo {
            device_id,
            device_name,
            sample_rate,
            buffer_size,
            inputs,
            outputs,
            input_latency: if inputs > 0 {
                latency(device, kAudioObjectPropertyScopeInput, buffer_size)
            } else {
                Latency::default()
            },
            output_latency: if outputs > 0 {
                latency(device, kAudioObjectPropertyScopeOutput, buffer_size)
            } else {
                Latency::default()
            },
        };
        Ok((info, Prepared { device }))
    }
}

/// What the IOProc owns.
struct CallbackState {
    processor: RtProcessor,
}

/// The HAL calls this once per I/O cycle on its real-time thread with the
/// captured input and the output buffers to fill. Each `AudioBuffer` is one
/// stream of the device, holding its channels interleaved as 32-bit floats.
unsafe extern "C-unwind" fn io_proc(
    _device: AudioObjectID,
    _now: *const AudioTimeStamp,
    input: *const AudioBufferList,
    _input_time: *const AudioTimeStamp,
    output: *mut AudioBufferList,
    _output_time: *const AudioTimeStamp,
    client: *mut c_void,
) -> OSStatus {
    if client.is_null() {
        return 0;
    }
    let state = &mut *(client as *mut CallbackState);
    let inputs = buffers(input);
    let outputs = buffers(output as *const AudioBufferList);

    let frames_of = |b: &AudioBuffer| {
        (b.mNumberChannels > 0 && !b.mData.is_null())
            .then(|| b.mDataByteSize as usize / (size_of::<f32>() * b.mNumberChannels as usize))
    };
    let Some(frames) = outputs.iter().chain(inputs.iter()).find_map(frames_of) else {
        return 0;
    };

    let max_block = state.processor.config().max_block.max(1);
    let mut done = 0;
    while done < frames {
        let block = (frames - done).min(max_block);

        let hw_in = state.processor.begin_block(block);
        hw_in.clear();
        let engine_inputs = hw_in.channels();
        let mut channel = 0;
        for buffer in inputs {
            let width = buffer.mNumberChannels as usize;
            if let Some(available) = frames_of(buffer) {
                let data =
                    std::slice::from_raw_parts(buffer.mData as *const f32, available * width);
                let usable = block.min(available.saturating_sub(done));
                for c in 0..width.min(engine_inputs.saturating_sub(channel)) {
                    let destination = &mut hw_in.channel_mut(channel + c)[..usable];
                    for (i, sample) in destination.iter_mut().enumerate() {
                        *sample = data[(done + i) * width + c];
                    }
                }
            }
            channel += width;
        }

        state.processor.process_block();

        let engine_out = state.processor.output();
        let engine_outputs = engine_out.channels();
        let mut channel = 0;
        for buffer in outputs {
            let width = buffer.mNumberChannels as usize;
            if let Some(available) = frames_of(buffer) {
                let data =
                    std::slice::from_raw_parts_mut(buffer.mData as *mut f32, available * width);
                let usable = block.min(available.saturating_sub(done));
                for c in 0..width {
                    if channel + c < engine_outputs {
                        let source = &engine_out.channel(channel + c)[..usable];
                        for (i, sample) in source.iter().enumerate() {
                            data[(done + i) * width + c] = *sample;
                        }
                    } else {
                        for i in 0..usable {
                            data[(done + i) * width + c] = 0.0;
                        }
                    }
                }
            }
            channel += width;
        }

        done += block;
    }
    0
}

/// Counts processing overloads reported by the HAL.
unsafe extern "C-unwind" fn overload_listener(
    _object: AudioObjectID,
    _count: u32,
    _addresses: NonNull<AudioObjectPropertyAddress>,
    client: *mut c_void,
) -> OSStatus {
    if !client.is_null() {
        (*(client as *const AtomicU64)).fetch_add(1, Ordering::Relaxed);
    }
    0
}

impl Prepared {
    pub fn start(
        self,
        info: StreamInfo,
        processor: RtProcessor,
    ) -> Result<CoreAudioStream, AudioError> {
        let device = self.device;
        let xruns = Arc::new(AtomicU64::new(0));
        let state = Box::into_raw(Box::new(CallbackState { processor }));

        // SAFETY: `state` stays alive until the IOProc has been destroyed in
        // `CoreAudioStream::drop`; `io_proc` has the C signature of an
        // `AudioDeviceIOProc`, declared with raw pointers so that the HAL
        // passing a null buffer list is not undefined behaviour.
        unsafe {
            let callback: AudioDeviceIOProc = Some(std::mem::transmute::<
                unsafe extern "C-unwind" fn(
                    AudioObjectID,
                    *const AudioTimeStamp,
                    *const AudioBufferList,
                    *const AudioTimeStamp,
                    *mut AudioBufferList,
                    *const AudioTimeStamp,
                    *mut c_void,
                ) -> OSStatus,
                unsafe extern "C-unwind" fn(
                    AudioObjectID,
                    NonNull<AudioTimeStamp>,
                    NonNull<AudioBufferList>,
                    NonNull<AudioTimeStamp>,
                    NonNull<AudioBufferList>,
                    NonNull<AudioTimeStamp>,
                    *mut c_void,
                ) -> OSStatus,
            >(io_proc));

            let mut proc_id: AudioDeviceIOProcID = None;
            let status = AudioDeviceCreateIOProcID(
                device,
                callback,
                state.cast::<c_void>(),
                NonNull::from(&mut proc_id),
            );
            if status != 0 {
                drop(Box::from_raw(state));
                return Err(AudioError::Backend(format!(
                    "could not attach to {} ({})",
                    info.device_name,
                    status_string(status)
                )));
            }

            let mut overload = address(
                kAudioDeviceProcessorOverload,
                kAudioObjectPropertyScopeGlobal,
            );
            AudioObjectAddPropertyListener(
                device,
                NonNull::from(&mut overload),
                Some(overload_listener),
                Arc::as_ptr(&xruns) as *mut c_void,
            );

            let stream = CoreAudioStream {
                info,
                device,
                proc_id,
                state,
                xruns,
            };
            let status = AudioDeviceStart(device, proc_id);
            if status != 0 {
                let name = stream.info.device_name.clone();
                drop(stream);
                return Err(AudioError::Backend(format!(
                    "could not start {name} ({})",
                    status_string(status)
                )));
            }
            Ok(stream)
        }
    }
}

/// A running CoreAudio stream.
pub struct CoreAudioStream {
    info: StreamInfo,
    device: AudioObjectID,
    proc_id: AudioDeviceIOProcID,
    state: *mut CallbackState,
    xruns: Arc<AtomicU64>,
}

impl AudioStream for CoreAudioStream {
    fn info(&self) -> &StreamInfo {
        &self.info
    }

    fn xruns(&self) -> u64 {
        self.xruns.load(Ordering::Relaxed)
    }

    fn failure(&self) -> Option<String> {
        // SAFETY: plain property queries; a vanished device simply errors.
        unsafe {
            let alive: Option<u32> = get(
                self.device,
                kAudioDevicePropertyDeviceIsAlive,
                kAudioObjectPropertyScopeGlobal,
            );
            if alive != Some(1) {
                return Some(format!("{} was disconnected", self.info.device_name));
            }
            match nominal_rate(self.device) {
                Some(rate) if (rate - self.info.sample_rate).abs() > 0.5 => {
                    Some(format!("{} switched to {rate} Hz", self.info.device_name))
                }
                _ => None,
            }
        }
    }
}

impl Drop for CoreAudioStream {
    fn drop(&mut self) {
        // SAFETY: stopping and destroying the IOProc guarantees the HAL no
        // longer calls into `state`, after which it can be freed. The
        // listener context (`xruns`) outlives its removal.
        unsafe {
            AudioDeviceStop(self.device, self.proc_id);
            AudioDeviceDestroyIOProcID(self.device, self.proc_id);
            let mut overload = address(
                kAudioDeviceProcessorOverload,
                kAudioObjectPropertyScopeGlobal,
            );
            AudioObjectRemovePropertyListener(
                self.device,
                NonNull::from(&mut overload),
                Some(overload_listener),
                Arc::as_ptr(&self.xruns) as *mut c_void,
            );
            drop(Box::from_raw(self.state));
        }
    }
}
