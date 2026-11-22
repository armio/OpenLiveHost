//! Native CoreAudio backend (macOS).
//!
//! The device is driven through a single HAL IOProc, which receives the
//! input buffers and the output buffers of one I/O cycle in the same call.
//! There is no ring buffer between capture and playback, so the round trip
//! is exactly what the hardware and its buffer size dictate.
//!
//! Inputs and outputs on two different devices are combined in a private
//! aggregate device for as long as the stream runs: the output device is
//! its clock, the input device is drift-corrected to it, and the one
//! IOProc runs on the aggregate. The callback passes on only the input
//! device's inputs and fills only the output device's outputs.

use std::ffi::{c_void, CStr};
use std::mem::{size_of, MaybeUninit};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use objc2_core_audio::{
    kAudioAggregateDeviceIsPrivateKey, kAudioAggregateDeviceMainSubDeviceKey,
    kAudioAggregateDeviceNameKey, kAudioAggregateDeviceSubDeviceListKey,
    kAudioAggregateDeviceUIDKey, kAudioDeviceProcessorOverload,
    kAudioDevicePropertyAvailableNominalSampleRates, kAudioDevicePropertyBufferFrameSize,
    kAudioDevicePropertyBufferFrameSizeRange, kAudioDevicePropertyDeviceIsAlive,
    kAudioDevicePropertyDeviceUID, kAudioDevicePropertyLatency,
    kAudioDevicePropertyNominalSampleRate, kAudioDevicePropertySafetyOffset,
    kAudioDevicePropertyStreamConfiguration, kAudioDevicePropertyStreams,
    kAudioHardwarePropertyDefaultInputDevice, kAudioHardwarePropertyDefaultOutputDevice,
    kAudioHardwarePropertyDevices, kAudioObjectPropertyElementMain, kAudioObjectPropertyName,
    kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyScopeInput,
    kAudioObjectPropertyScopeOutput, kAudioObjectSystemObject, kAudioStreamPropertyLatency,
    kAudioSubDeviceDriftCompensationKey, kAudioSubDeviceUIDKey, AudioDeviceCreateIOProcID,
    AudioDeviceDestroyIOProcID, AudioDeviceIOProc, AudioDeviceIOProcID, AudioDeviceStart,
    AudioDeviceStop, AudioHardwareCreateAggregateDevice, AudioHardwareDestroyAggregateDevice,
    AudioObjectAddPropertyListener, AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize,
    AudioObjectID, AudioObjectPropertyAddress, AudioObjectPropertyScope,
    AudioObjectPropertySelector, AudioObjectRemovePropertyListener, AudioObjectSetPropertyData,
};
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioTimeStamp, AudioValueRange};
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use olh_core::RtProcessor;

use crate::cores::{self, Workgroup};

use crate::{
    AudioError, AudioStream, DeviceInfo, DeviceRef, Latency, StreamInfo, StreamRequest,
    NULL_DEVICE_ID,
};

type OSStatus = i32;

const SYSTEM_OBJECT: AudioObjectID = kAudioObjectSystemObject as AudioObjectID;
const COMMON_RATES: [f64; 8] = [
    44_100.0, 48_000.0, 88_200.0, 96_000.0, 176_400.0, 192_000.0, 352_800.0, 384_000.0,
];
/// How long to wait for a device to switch sample rate.
const RATE_CHANGE_TIMEOUT: Duration = Duration::from_secs(3);
/// How long to wait for a new aggregate device to show its channels.
const AGGREGATE_TIMEOUT: Duration = Duration::from_secs(3);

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

/// A private aggregate device, destroyed when this is dropped.
struct Aggregate {
    id: AudioObjectID,
}

impl Aggregate {
    /// Combine `input` and `output` into one device, the input first. The
    /// output is the clock; the input is resampled to follow it.
    ///
    /// # Safety
    /// Plain HAL calls; the UIDs must be devices that exist.
    unsafe fn create(input: &DeviceRef, output: &DeviceRef) -> Result<Self, AudioError> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let key = |key: &CStr| CFString::from_str(key.to_str().unwrap_or_default());
        let sub_device = |uid: &str, drift: bool| -> CFRetained<CFDictionary<CFString, CFType>> {
            let (uid_key, drift_key) = (
                key(kAudioSubDeviceUIDKey),
                key(kAudioSubDeviceDriftCompensationKey),
            );
            let uid = CFString::from_str(uid);
            let drift = CFNumber::new_i32(i32::from(drift));
            CFDictionary::from_slices(&[&*uid_key, &*drift_key], &[&**uid, &**drift])
        };
        let subs = [sub_device(&input.id, true), sub_device(&output.id, false)];
        let list: CFRetained<CFArray<CFDictionary<CFString, CFType>>> =
            CFArray::from_retained_objects(&subs);

        let uid = CFString::from_str(&format!(
            "org.openlivehost.aggregate.{}.{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let name = CFString::from_str(&format!("OpenLiveHost: {} → {}", input.name, output.name));
        let main = CFString::from_str(&output.id);
        let private = CFNumber::new_i32(1);
        let keys = [
            key(kAudioAggregateDeviceUIDKey),
            key(kAudioAggregateDeviceNameKey),
            key(kAudioAggregateDeviceSubDeviceListKey),
            key(kAudioAggregateDeviceMainSubDeviceKey),
            key(kAudioAggregateDeviceIsPrivateKey),
        ];
        let values: [&CFType; 5] = [&uid, &name, &list, &main, &private];
        let key_refs: Vec<&CFString> = keys.iter().map(|k| &**k).collect();
        let description = CFDictionary::<CFString, CFType>::from_slices(&key_refs, &values);

        let mut id: AudioObjectID = 0;
        let status =
            AudioHardwareCreateAggregateDevice(description.as_opaque(), NonNull::from(&mut id));
        if status != 0 || id == 0 {
            return Err(AudioError::Backend(format!(
                "could not combine {} and {} ({})",
                input.name,
                output.name,
                status_string(status)
            )));
        }
        Ok(Self { id })
    }
}

impl Drop for Aggregate {
    fn drop(&mut self) {
        // SAFETY: the aggregate is ours and no IOProc runs on it any more.
        unsafe {
            AudioHardwareDestroyAggregateDevice(self.id);
        }
    }
}

/// A configured, not yet running device.
pub struct Prepared {
    device: AudioObjectID,
    /// The aggregate `device` is, when input and output are two devices.
    aggregate: Option<Aggregate>,
    channels: ChannelMap,
    /// The devices whose loss ends the stream.
    watched: Vec<(AudioObjectID, String)>,
    /// The threads working towards the device's deadlines, for the helpers
    /// to join.
    workgroup: Option<Arc<Workgroup>>,
}

/// Where the engine's channels are among the device's: an aggregate has
/// both devices' inputs and outputs, of which only one each is used.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ChannelMap {
    pub input_offset: usize,
    pub inputs: usize,
    pub output_offset: usize,
    pub outputs: usize,
}

impl ChannelMap {
    /// The engine input a device input channel goes to, if any.
    pub fn engine_input(&self, device_channel: usize) -> Option<usize> {
        device_channel
            .checked_sub(self.input_offset)
            .filter(|c| *c < self.inputs)
    }

    /// The engine output a device output channel plays, if any.
    pub fn engine_output(&self, device_channel: usize) -> Option<usize> {
        device_channel
            .checked_sub(self.output_offset)
            .filter(|c| *c < self.outputs)
    }
}

/// The device a direction asks for: `None` when it has none.
unsafe fn resolve(
    wanted: Option<&str>,
    default: AudioObjectPropertySelector,
) -> Result<Option<AudioObjectID>, AudioError> {
    match wanted {
        Some(NULL_DEVICE_ID) => Ok(None),
        Some(uid) => find_by_uid(uid)
            .map(Some)
            .ok_or_else(|| AudioError::DeviceNotFound(uid.to_string())),
        None => Ok(default_device(default)),
    }
}

unsafe fn device_ref(device: AudioObjectID) -> DeviceRef {
    let id = get_string(device, kAudioDevicePropertyDeviceUID).unwrap_or_default();
    let name = get_string(device, kAudioObjectPropertyName).unwrap_or_else(|| id.clone());
    DeviceRef { id, name }
}

unsafe fn channel_count(device: AudioObjectID, scope: AudioObjectPropertyScope) -> usize {
    stream_channels(device, scope).iter().sum()
}

/// Apply the request to the device and report the resulting configuration.
pub fn prepare(request: &StreamRequest) -> Result<(StreamInfo, Prepared), AudioError> {
    // SAFETY: property access on valid HAL objects with matching C types.
    unsafe {
        let input = resolve(
            request.input.as_deref(),
            kAudioHardwarePropertyDefaultInputDevice,
        )?
        .filter(|d| channel_count(*d, kAudioObjectPropertyScopeInput) > 0);
        let output = resolve(
            request.output.as_deref(),
            kAudioHardwarePropertyDefaultOutputDevice,
        )?
        .filter(|d| channel_count(*d, kAudioObjectPropertyScopeOutput) > 0);
        let (input_ref, output_ref) = (input.map(|d| device_ref(d)), output.map(|d| device_ref(d)));
        let input_channels = input.map_or(0, |d| channel_count(d, kAudioObjectPropertyScopeInput));
        let output_channels =
            output.map_or(0, |d| channel_count(d, kAudioObjectPropertyScopeOutput));

        // One device, or two combined.
        let (device, aggregate, channels, device_id, device_name) = match (input, output) {
            (None, None) => {
                return Err(AudioError::DeviceNotFound("no audio device".into()));
            }
            (Some(a), Some(b)) if a != b => {
                let (i, o) = (input_ref.clone().unwrap(), output_ref.clone().unwrap());
                let aggregate = Aggregate::create(&i, &o)?;
                // The aggregate lists the input device's channels first in
                // both directions; its outputs, if it has any, come before
                // the output device's.
                let channels = ChannelMap {
                    input_offset: 0,
                    inputs: input_channels,
                    output_offset: channel_count(a, kAudioObjectPropertyScopeOutput),
                    outputs: output_channels,
                };
                // A new aggregate takes a moment to show its streams.
                let deadline = Instant::now() + AGGREGATE_TIMEOUT;
                while Instant::now() < deadline
                    && channel_count(aggregate.id, kAudioObjectPropertyScopeOutput)
                        < channels.output_offset + channels.outputs
                {
                    std::thread::sleep(Duration::from_millis(20));
                }
                (
                    aggregate.id,
                    Some(aggregate),
                    channels,
                    format!("{}+{}", i.id, o.id),
                    format!("{} → {}", i.name, o.name),
                )
            }
            (Some(device), _) | (None, Some(device)) => {
                let reference = device_ref(device);
                (
                    device,
                    None,
                    ChannelMap {
                        input_offset: 0,
                        inputs: input_channels,
                        output_offset: 0,
                        outputs: output_channels,
                    },
                    reference.id,
                    reference.name,
                )
            }
        };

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

        // Each direction's latency is its own device's: an aggregate's
        // figures say less about its parts than they do.
        let info = StreamInfo {
            device_id,
            device_name,
            input_device: input_ref.clone(),
            output_device: output_ref.clone(),
            sample_rate,
            buffer_size,
            inputs: channels.inputs,
            outputs: channels.outputs,
            input_latency: match input {
                Some(d) => latency(d, kAudioObjectPropertyScopeInput, buffer_size),
                None => Latency::default(),
            },
            output_latency: match output {
                Some(d) => latency(d, kAudioObjectPropertyScopeOutput, buffer_size),
                None => Latency::default(),
            },
            threads: 1,
        };
        let workgroup = io_workgroup(device);
        let info = StreamInfo {
            threads: cores::threads_for(
                request.threads,
                workgroup.as_ref().and_then(|w| w.max_parallel_threads()),
            ),
            ..info
        };
        let mut watched = vec![(device, info.device_name.clone())];
        for (d, r) in [(input, &input_ref), (output, &output_ref)] {
            if let (Some(d), Some(r)) = (d, r) {
                if !watched.iter().any(|(w, _)| *w == d) {
                    watched.push((d, r.name.clone()));
                }
            }
        }
        Ok((
            info,
            Prepared {
                device,
                aggregate,
                channels,
                watched,
                workgroup: workgroup.map(Arc::new),
            },
        ))
    }
}

/// The workgroup of the device's I/O thread: the threads working towards
/// its deadlines (macOS 11 and later).
fn io_workgroup(device: AudioObjectID) -> Option<Workgroup> {
    const IO_THREAD_OS_WORKGROUP: AudioObjectPropertySelector = u32::from_be_bytes(*b"oswg");
    // SAFETY: the property is a retained os_workgroup_t, which `Workgroup`
    // takes over; a null pointer is a valid zeroed value.
    unsafe {
        let raw: *mut c_void = get(
            device,
            IO_THREAD_OS_WORKGROUP,
            kAudioObjectPropertyScopeGlobal,
        )?;
        Workgroup::from_retained(raw)
    }
}

/// What the IOProc owns.
struct CallbackState {
    processor: RtProcessor,
    channels: ChannelMap,
    /// Set if processing ever panicked: from then on the outputs are
    /// silent and the engine is not touched (its state may be torn), until
    /// the stream is reopened.
    crashed: Arc<AtomicBool>,
}

/// Zero every output buffer the HAL gave us.
unsafe fn silence(outputs: &[AudioBuffer]) {
    for buffer in outputs {
        if !buffer.mData.is_null() {
            std::ptr::write_bytes(buffer.mData as *mut u8, 0, buffer.mDataByteSize as usize);
        }
    }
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
    if state.crashed.load(Ordering::Relaxed) {
        silence(outputs);
        return 0;
    }
    // A panic must never unwind into the HAL's frames (undefined behaviour:
    // a crash, or a dead I/O thread mid-show). Caught here, it silences the
    // outputs and is reported through `failure`, which reopens the stream.
    let processed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        process_cycle(state, inputs, outputs)
    }));
    if processed.is_err() {
        state.crashed.store(true, Ordering::Relaxed);
        silence(outputs);
    }
    0
}

/// One I/O cycle: the inputs into the engine, block by block, and its
/// outputs back.
unsafe fn process_cycle(
    state: &mut CallbackState,
    inputs: &[AudioBuffer],
    outputs: &[AudioBuffer],
) {
    let frames_of = |b: &AudioBuffer| {
        (b.mNumberChannels > 0 && !b.mData.is_null())
            .then(|| b.mDataByteSize as usize / (size_of::<f32>() * b.mNumberChannels as usize))
    };
    let Some(frames) = outputs.iter().chain(inputs.iter()).find_map(frames_of) else {
        return;
    };

    let max_block = state.processor.config().max_block.max(1);
    let mut done = 0;
    while done < frames {
        let block = (frames - done).min(max_block);

        let map = state.channels;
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
                for c in 0..width {
                    let Some(to) = map.engine_input(channel + c).filter(|e| *e < engine_inputs)
                    else {
                        continue;
                    };
                    let destination = &mut hw_in.channel_mut(to)[..usable];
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
                    let from = map
                        .engine_output(channel + c)
                        .filter(|e| *e < engine_outputs);
                    if let Some(from) = from {
                        let source = &engine_out.channel(from)[..usable];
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
        mut processor: RtProcessor,
    ) -> Result<CoreAudioStream, AudioError> {
        let Prepared {
            device,
            aggregate,
            channels,
            watched,
            workgroup,
        } = self;
        // Helpers work like the device's own I/O thread: real time with its
        // cycle, in its workgroup.
        let period = Duration::from_secs_f64(info.buffer_size as f64 / info.sample_rate);
        processor.set_core_probe(cores::core_probe());
        processor.start_helpers(
            info.threads.saturating_sub(1),
            Some(cores::helper_setup(workgroup, period)),
        );
        let xruns = Arc::new(AtomicU64::new(0));
        let crashed = Arc::new(AtomicBool::new(false));
        let state = Box::into_raw(Box::new(CallbackState {
            processor,
            channels,
            crashed: crashed.clone(),
        }));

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
                crashed,
                watched,
                aggregate,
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
    crashed: Arc<AtomicBool>,
    watched: Vec<(AudioObjectID, String)>,
    /// Destroyed after the IOProc, when the stream is dropped.
    aggregate: Option<Aggregate>,
}

impl AudioStream for CoreAudioStream {
    fn info(&self) -> &StreamInfo {
        &self.info
    }

    fn xruns(&self) -> u64 {
        self.xruns.load(Ordering::Relaxed)
    }

    fn failure(&self) -> Option<String> {
        if self.crashed.load(Ordering::Relaxed) {
            return Some("audio processing stopped after an internal error".into());
        }
        // SAFETY: plain property queries; a vanished device simply errors.
        unsafe {
            for (device, name) in &self.watched {
                let alive: Option<u32> = get(
                    *device,
                    kAudioDevicePropertyDeviceIsAlive,
                    kAudioObjectPropertyScopeGlobal,
                );
                if alive != Some(1) {
                    return Some(format!("{name} was disconnected"));
                }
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
        // Only now that nothing runs on it.
        drop(self.aggregate.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In the order a stream does it: the workgroup is read while the device
    /// is not running yet, and helpers join it before it starts.
    #[test]
    fn helpers_join_the_workgroup_of_a_device_that_has_not_started() {
        println!(
            "performance cores {:?}, automatic threads {}, core probe {}",
            cores::performance_cores(),
            cores::automatic_threads(),
            cores::core_probe().is_some()
        );
        // SAFETY: a plain property query.
        let Some(device) = (unsafe { default_device(kAudioHardwarePropertyDefaultOutputDevice) })
        else {
            println!("no output device: nothing to check");
            return;
        };
        let workgroup = io_workgroup(device).expect("an output device has an I/O workgroup");
        println!(
            "the device's workgroup says {:?} threads can run at once",
            workgroup.max_parallel_threads()
        );
        let setup = cores::helper_setup(Some(Arc::new(workgroup)), Duration::from_millis(5));
        let joined = std::thread::spawn(move || {
            let prepared = setup();
            cores::joined(&prepared)
        })
        .join()
        .unwrap();
        assert!(joined, "the helper did not join the workgroup");
    }
}
