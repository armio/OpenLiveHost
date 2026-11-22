//! One hosted Audio Unit: the main-thread [`AuInstance`] and the
//! audio-thread [`AuProcessor`].

use std::any::Any;
use std::ffi::{c_void, CStr};
use std::mem::{offset_of, size_of};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2_audio_toolbox::{
    kAUParameterListener_AnyParameter, kAudioUnitProperty_ClassInfo,
    kAudioUnitProperty_ElementCount, kAudioUnitProperty_FactoryPresets,
    kAudioUnitProperty_HostCallbacks, kAudioUnitProperty_Latency,
    kAudioUnitProperty_MIDIOutputCallback, kAudioUnitProperty_MIDIOutputCallbackInfo,
    kAudioUnitProperty_MaximumFramesPerSlice, kAudioUnitProperty_ParameterInfo,
    kAudioUnitProperty_ParameterList, kAudioUnitProperty_ParameterStringFromValue,
    kAudioUnitProperty_ParameterValueStrings, kAudioUnitProperty_PresentPreset,
    kAudioUnitProperty_SetRenderCallback, kAudioUnitProperty_StreamFormat,
    kAudioUnitProperty_SupportedNumChannels, kAudioUnitScope_Global, kAudioUnitScope_Input,
    kAudioUnitScope_Output, AUChannelInfo, AUListenerAddParameter, AUListenerCreate,
    AUListenerDispose, AUParameterListenerNotify, AUParameterListenerRef, AUParameterSet,
    AUParameterValueFromLinear, AUParameterValueToLinear, AUPreset, AURenderCallbackStruct,
    AudioComponent, AudioComponentFindNext, AudioComponentFlags, AudioComponentGetDescription,
    AudioComponentInstance, AudioComponentInstanceDispose, AudioComponentInstanceNew,
    AudioComponentInstantiate, AudioComponentInstantiationOptions, AudioUnit,
    AudioUnitAddPropertyListener, AudioUnitElement, AudioUnitGetParameter, AudioUnitGetProperty,
    AudioUnitInitialize, AudioUnitParameter, AudioUnitParameterInfo, AudioUnitParameterOptions,
    AudioUnitParameterStringFromValue, AudioUnitParameterValue, AudioUnitPropertyID,
    AudioUnitRemovePropertyListenerWithUserData, AudioUnitRender, AudioUnitRenderActionFlags,
    AudioUnitReset, AudioUnitScope, AudioUnitSetParameter, AudioUnitUninitialize, HostCallbackInfo,
    MusicDeviceMIDIEvent,
};
use objc2_core_audio_types::{
    kAudioFormatFlagIsFloat, kAudioFormatFlagIsNonInterleaved, kAudioFormatFlagIsPacked,
    kAudioFormatLinearPCM, AudioBuffer, AudioBufferList, AudioStreamBasicDescription,
    AudioTimeStamp, AudioTimeStampFlags,
};
use objc2_core_foundation::{
    kCFRunLoopDefaultMode, CFArray, CFData, CFPropertyList, CFPropertyListCreateData,
    CFPropertyListCreateWithData, CFPropertyListFormat, CFRetained, CFRunLoop, CFString,
};
use olh_core::plugin::{
    ActivateConfig, EventKind, ParamInfo, ParentWindow, PluginDescriptor, PluginError, PluginEvent,
    PluginInstance, PluginProcessor, PortBuffers, ProcessContext, Widths,
};
use olh_core::util::AtomicF64;

use super::view::AuEditor;
use super::{
    empty_description, get_property, property_info, set_property, status_string, take_cf_string,
    OSStatus,
};
use crate::au_id::{
    choose_layout, layout_for, parse_id, widens_from_supported, widths_from_supported,
    TYPE_INSTRUMENT, TYPE_MUSIC_EFFECT,
};

const UNIT_INDEXED: u32 = 1;
const UNIT_BOOLEAN: u32 = 2;

/// How long to wait for an Audio Unit that must be instantiated
/// asynchronously (v3 units living in an app extension).
const INSTANTIATE_TIMEOUT: Duration = Duration::from_secs(20);

/// State shared with the C callbacks registered on the Audio Unit. Its
/// address is handed out as callback context, so it lives in an `Arc` that
/// both the instance and its processor keep alive.
pub(super) struct Shared {
    /// Parameter changes reported by the unit (typically from its editor).
    events: Mutex<Vec<PluginEvent>>,
    params_dirty: AtomicBool,
    latency_dirty: AtomicBool,
    tempo: AtomicF64,
    /// Position in quarter notes, for tempo-synced plugins.
    beat: AtomicF64,
    /// Where the current bar started, in quarter notes.
    bar_start: AtomicF64,
    /// Samples to the next beat from the start of the block.
    to_next_beat: AtomicU32,
    /// The time signature, numerator above denominator in 16 bits each.
    time_sig: AtomicU32,
    playing: AtomicBool,
    /// Whether the unit has been told the transport plays, to say when it
    /// changed.
    reported_playing: AtomicBool,
    /// Samples played since the transport was at zero.
    song_sample: AtomicF64,
}

struct AuParam {
    info: ParamInfo,
    min: f32,
    max: f32,
    unit: u32,
    values_have_strings: bool,
}

/// The main-thread side of a hosted Audio Unit.
pub struct AuInstance {
    descriptor: PluginDescriptor,
    unit: AudioUnit,
    shared: Arc<Shared>,
    listener: AUParameterListenerRef,
    params: Vec<AuParam>,
    is_v3: bool,
    has_input: bool,
    /// The unit has a second input bus: its sidechain.
    has_sidechain: bool,
    /// The sidechain is connected (it has a render callback to clear).
    keyed: bool,
    wants_midi: bool,
    initialized: bool,
    sample_rate: f64,
    /// The chain widths it can run at, once worked out.
    widths: Option<Widths>,
    /// Whether it takes one channel in and gives two out, once worked out.
    widens: Option<bool>,
    editor: Option<AuEditor>,
}

/// The input bus a sidechain arrives on. Bus 0 is the main input.
const SIDECHAIN_BUS: u32 = 1;

/// Find a component by plugin id and instantiate it.
pub fn instantiate(descriptor: &PluginDescriptor) -> Result<Box<dyn PluginInstance>, PluginError> {
    Ok(Box::new(instantiate_with(descriptor, false)?))
}

/// Like [`instantiate`], but returns the Audio Unit itself rather than a
/// plugin of any format, for what only an Audio Unit has: see
/// [`AuInstance::set_bus_parameter`].
pub fn instantiate_unit(descriptor: &PluginDescriptor) -> Result<AuInstance, PluginError> {
    instantiate_with(descriptor, false)
}

/// Like [`instantiate`], but always through the asynchronous
/// `AudioComponentInstantiate` path that v3 Audio Units require. The calling
/// thread's run loop is serviced while waiting.
pub fn instantiate_async(
    descriptor: &PluginDescriptor,
) -> Result<Box<dyn PluginInstance>, PluginError> {
    Ok(Box::new(instantiate_with(descriptor, true)?))
}

fn instantiate_with(
    descriptor: &PluginDescriptor,
    force_async: bool,
) -> Result<AuInstance, PluginError> {
    let (component_type, subtype, manufacturer) = parse_id(&descriptor.id)
        .ok_or_else(|| PluginError::NotFound(format!("invalid Audio Unit id {}", descriptor.id)))?;
    let mut wanted = empty_description();
    wanted.componentType = component_type;
    wanted.componentSubType = subtype;
    wanted.componentManufacturer = manufacturer;

    // SAFETY: `wanted` outlives the call.
    let component = unsafe { AudioComponentFindNext(ptr::null_mut(), NonNull::from(&mut wanted)) };
    if component.is_null() {
        return Err(PluginError::NotFound(format!(
            "{} (Audio Unit {})",
            descriptor.name, descriptor.id
        )));
    }

    let mut actual = empty_description();
    // SAFETY: `component` is valid; `actual` outlives the call.
    unsafe { AudioComponentGetDescription(component, NonNull::from(&mut actual)) };
    let flags = AudioComponentFlags(actual.componentFlags);
    let is_v3 = flags.contains(AudioComponentFlags::IsV3AudioUnit);

    // SAFETY: `component` is valid.
    let unit = unsafe {
        if force_async {
            create_unit_async(component)
        } else {
            create_unit(component, flags)
        }
    }?;

    let shared = Arc::new(Shared {
        events: Mutex::new(Vec::new()),
        params_dirty: AtomicBool::new(false),
        latency_dirty: AtomicBool::new(false),
        tempo: AtomicF64::new(120.0),
        beat: AtomicF64::new(0.0),
        bar_start: AtomicF64::new(0.0),
        to_next_beat: AtomicU32::new(0),
        time_sig: AtomicU32::new((4 << 16) | 4),
        playing: AtomicBool::new(false),
        reported_playing: AtomicBool::new(false),
        song_sample: AtomicF64::new(0.0),
    });

    let mut instance = AuInstance {
        descriptor: descriptor.clone(),
        unit,
        shared,
        listener: ptr::null_mut(),
        params: Vec::new(),
        is_v3,
        has_input: false,
        has_sidechain: false,
        keyed: false,
        wants_midi: component_type == TYPE_INSTRUMENT || component_type == TYPE_MUSIC_EFFECT,
        initialized: false,
        sample_rate: 48_000.0,
        widths: None,
        widens: None,
        editor: None,
    };
    // SAFETY: the unit was just created and is exclusively ours.
    unsafe { instance.setup() };
    Ok(instance)
}

/// One of an Audio Unit's buses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bus {
    Input(u32),
    Output(u32),
}

impl Bus {
    fn address(self) -> (AudioUnitScope, AudioUnitElement) {
        match self {
            Bus::Input(bus) => (kAudioUnitScope_Input, bus),
            Bus::Output(bus) => (kAudioUnitScope_Output, bus),
        }
    }
}

/// Create an instance of `component`, asynchronously if the unit demands it.
///
/// # Safety
/// `component` must be a valid `AudioComponent`.
unsafe fn create_unit(
    component: AudioComponent,
    flags: AudioComponentFlags,
) -> Result<AudioUnit, PluginError> {
    if !flags.contains(AudioComponentFlags::RequiresAsyncInstantiation) {
        let mut unit: AudioUnit = ptr::null_mut();
        let status = AudioComponentInstanceNew(component, NonNull::from(&mut unit));
        if status == 0 && !unit.is_null() {
            return Ok(unit);
        }
        log::debug!(
            "AudioComponentInstanceNew failed ({}), trying asynchronous instantiation",
            status_string(status)
        );
    }
    create_unit_async(component)
}

/// Instantiate through `AudioComponentInstantiate`, spinning the run loop
/// until the completion handler has run.
///
/// # Safety
/// `component` must be a valid `AudioComponent`.
unsafe fn create_unit_async(component: AudioComponent) -> Result<AudioUnit, PluginError> {
    let (tx, rx) = mpsc::channel::<(usize, OSStatus)>();
    let handler = RcBlock::new(move |instance: AudioComponentInstance, status: OSStatus| {
        let _ = tx.send((instance as usize, status));
    });
    AudioComponentInstantiate(
        component,
        AudioComponentInstantiationOptions::empty(),
        &handler,
    );

    let deadline = Instant::now() + INSTANTIATE_TIMEOUT;
    loop {
        match rx.try_recv() {
            Ok((unit, status)) => {
                let unit = unit as AudioUnit;
                return if status == 0 && !unit.is_null() {
                    Ok(unit)
                } else {
                    Err(PluginError::Load(format!(
                        "the Audio Unit could not be instantiated ({})",
                        status_string(status)
                    )))
                };
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                return Err(PluginError::Load(
                    "the Audio Unit could not be instantiated".into(),
                ))
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
        if Instant::now() >= deadline {
            return Err(PluginError::Load(
                "timed out waiting for the Audio Unit to load".into(),
            ));
        }
        // The completion handler may be delivered through the main run loop,
        // so keep it turning while we wait.
        CFRunLoop::run_in_mode(kCFRunLoopDefaultMode, 0.01, false);
    }
}

unsafe extern "C-unwind" fn parameter_listener(
    user_data: *mut c_void,
    _object: *mut c_void,
    parameter: NonNull<AudioUnitParameter>,
    value: AudioUnitParameterValue,
) {
    if user_data.is_null() {
        return;
    }
    let shared = &*(user_data as *const Shared);
    let mut parameter = *parameter.as_ref();
    if parameter.mScope != kAudioUnitScope_Global {
        return;
    }
    let id = parameter.mParameterID;
    let normalized = AUParameterValueToLinear(value, NonNull::from(&mut parameter)) as f64;
    let Ok(mut events) = shared.events.lock() else {
        return;
    };
    // Coalesce: only the latest value of each parameter matters.
    for event in events.iter_mut().rev() {
        if let PluginEvent::ParamChanged { id: other, value } = event {
            if *other == id {
                *value = normalized;
                return;
            }
        }
    }
    if events.len() < 8192 {
        events.push(PluginEvent::ParamChanged {
            id,
            value: normalized,
        });
    }
}

unsafe extern "C-unwind" fn property_listener(
    refcon: NonNull<c_void>,
    _unit: AudioUnit,
    property: AudioUnitPropertyID,
    _scope: AudioUnitScope,
    _element: AudioUnitElement,
) {
    // May be called on any thread: only touch atomics.
    let shared = &*(refcon.as_ptr() as *const Shared);
    if property == kAudioUnitProperty_Latency {
        shared.latency_dirty.store(true, Ordering::Release);
    } else {
        shared.params_dirty.store(true, Ordering::Release);
    }
}

unsafe extern "C-unwind" fn host_beat_and_tempo(
    user_data: *mut c_void,
    out_beat: *mut f64,
    out_tempo: *mut f64,
) -> OSStatus {
    if user_data.is_null() {
        return -1;
    }
    let shared = &*(user_data as *const Shared);
    if !out_beat.is_null() {
        *out_beat = shared.beat.get();
    }
    if !out_tempo.is_null() {
        *out_tempo = shared.tempo.get();
    }
    0
}

unsafe extern "C-unwind" fn host_musical_time(
    user_data: *mut c_void,
    out_offset_to_next_beat: *mut u32,
    out_time_sig_numerator: *mut f32,
    out_time_sig_denominator: *mut u32,
    out_current_measure_downbeat: *mut f64,
) -> OSStatus {
    if user_data.is_null() {
        return -1;
    }
    let shared = &*(user_data as *const Shared);
    let sig = shared.time_sig.load(Ordering::Relaxed);
    if !out_offset_to_next_beat.is_null() {
        *out_offset_to_next_beat = shared.to_next_beat.load(Ordering::Relaxed);
    }
    if !out_time_sig_numerator.is_null() {
        *out_time_sig_numerator = (sig >> 16) as f32;
    }
    if !out_time_sig_denominator.is_null() {
        *out_time_sig_denominator = sig & 0xFFFF;
    }
    if !out_current_measure_downbeat.is_null() {
        *out_current_measure_downbeat = shared.bar_start.get();
    }
    0
}

unsafe extern "C-unwind" fn host_transport_state(
    user_data: *mut c_void,
    out_is_playing: *mut u8,
    out_transport_state_changed: *mut u8,
    out_current_sample_in_timeline: *mut f64,
    out_is_cycling: *mut u8,
    out_cycle_start_beat: *mut f64,
    out_cycle_end_beat: *mut f64,
) -> OSStatus {
    if user_data.is_null() {
        return -1;
    }
    let shared = &*(user_data as *const Shared);
    let playing = shared.playing.load(Ordering::Relaxed);
    if !out_is_playing.is_null() {
        *out_is_playing = playing as u8;
    }
    if !out_transport_state_changed.is_null() {
        let was = shared.reported_playing.swap(playing, Ordering::Relaxed);
        *out_transport_state_changed = (was != playing) as u8;
    }
    if !out_current_sample_in_timeline.is_null() {
        *out_current_sample_in_timeline = shared.song_sample.get();
    }
    if !out_is_cycling.is_null() {
        *out_is_cycling = 0;
    }
    if !out_cycle_start_beat.is_null() {
        *out_cycle_start_beat = 0.0;
    }
    if !out_cycle_end_beat.is_null() {
        *out_cycle_end_beat = 0.0;
    }
    0
}

/// 32-bit float, native-endian, non-interleaved PCM: the canonical format
/// between a host and an Audio Unit.
fn stream_format(sample_rate: f64, channels: usize) -> AudioStreamBasicDescription {
    AudioStreamBasicDescription {
        mSampleRate: sample_rate,
        mFormatID: kAudioFormatLinearPCM,
        mFormatFlags: kAudioFormatFlagIsFloat
            | kAudioFormatFlagIsPacked
            | kAudioFormatFlagIsNonInterleaved,
        mBytesPerPacket: 4,
        mFramesPerPacket: 1,
        mBytesPerFrame: 4,
        mChannelsPerFrame: channels as u32,
        mBitsPerChannel: 32,
        mReserved: 0,
    }
}

fn unit_label(unit: u32) -> &'static str {
    match unit {
        3 => "%",
        4 => "s",
        5 => "samples",
        6 | 15 => "°",
        8 => "Hz",
        9 | 20 => "cents",
        10 => "st",
        13 => "dB",
        19 => "m",
        21 => "oct",
        22 => "BPM",
        23 => "beats",
        24 => "ms",
        _ => "",
    }
}

impl AuInstance {
    /// Set a parameter that belongs to one of the unit's buses rather than
    /// to the unit as a whole: the level of one input of a mixer, say.
    ///
    /// The parameters a host lists, automates and saves are the unit-wide
    /// ones ([`PluginInstance::params`]); this reaches the others.
    pub fn set_bus_parameter(&mut self, id: u32, bus: Bus, value: f32) -> Result<(), PluginError> {
        let (scope, element) = bus.address();
        // SAFETY: `self.unit` is valid for the lifetime of `self`.
        let status = unsafe { AudioUnitSetParameter(self.unit, id, scope, element, value, 0) };
        if status == 0 {
            Ok(())
        } else {
            Err(PluginError::failed(format!(
                "could not set parameter {id} on {bus:?} ({})",
                status_string(status)
            )))
        }
    }

    /// The value of a parameter that belongs to one of the unit's buses.
    pub fn bus_parameter(&self, id: u32, bus: Bus) -> Option<f32> {
        let (scope, element) = bus.address();
        let mut value: AudioUnitParameterValue = 0.0;
        // SAFETY: `self.unit` is valid; the out-pointer outlives the call.
        let status = unsafe {
            AudioUnitGetParameter(self.unit, id, scope, element, NonNull::from(&mut value))
        };
        (status == 0).then_some(value)
    }

    /// The unit's class info (its complete state) as a property list in
    /// `format`.
    fn class_info(&mut self, format: CFPropertyListFormat) -> Result<Vec<u8>, PluginError> {
        // SAFETY: `self.unit` is valid. ClassInfo hands back a property list
        // we own a reference to.
        unsafe {
            let mut plist: *const CFPropertyList = ptr::null();
            let mut size = size_of::<*const c_void>() as u32;
            let status = AudioUnitGetProperty(
                self.unit,
                kAudioUnitProperty_ClassInfo,
                kAudioUnitScope_Global,
                0,
                NonNull::from(&mut plist).cast::<c_void>(),
                NonNull::from(&mut size),
            );
            let plist = NonNull::new(plist as *mut CFPropertyList)
                .filter(|_| status == 0)
                .ok_or_else(|| {
                    PluginError::State(format!(
                        "the Audio Unit did not provide its state ({})",
                        status_string(status)
                    ))
                })?;
            let plist = CFRetained::from_raw(plist);
            let data = CFPropertyListCreateData(None, Some(&plist), format, 0, ptr::null_mut())
                .ok_or_else(|| PluginError::State("the state could not be serialized".into()))?;
            Ok(data.to_vec())
        }
    }

    /// The presets the unit comes with: their numbers and names.
    ///
    /// # Safety
    /// `self.unit` must be valid.
    unsafe fn factory_preset_list(&self) -> Vec<(i32, String)> {
        let mut array: *const CFArray = ptr::null();
        let mut size = size_of::<*const c_void>() as u32;
        let status = AudioUnitGetProperty(
            self.unit,
            kAudioUnitProperty_FactoryPresets,
            kAudioUnitScope_Global,
            0,
            NonNull::from(&mut array).cast::<c_void>(),
            NonNull::from(&mut size),
        );
        // The unit hands over a reference to the array.
        let Some(array) = NonNull::new(array as *mut CFArray).filter(|_| status == 0) else {
            return Vec::new();
        };
        let array = CFRetained::from_raw(array);
        (0..array.count())
            .filter_map(|index| {
                let preset = (array.value_at_index(index) as *const AUPreset).as_ref()?;
                let name = if preset.presetName.is_null() {
                    format!("Preset {}", preset.presetNumber)
                } else {
                    (*preset.presetName).to_string()
                };
                Some((preset.presetNumber, name))
            })
            .collect()
    }

    /// Tell the unit's own view, and the host, that every parameter may
    /// have changed.
    ///
    /// # Safety
    /// `self.unit` and the listener must be valid.
    unsafe fn everything_changed(&mut self) {
        let mut any = self.parameter(kAUParameterListener_AnyParameter);
        AUParameterListenerNotify(
            self.listener,
            self.listener_object(),
            NonNull::from(&mut any),
        );
        self.shared.params_dirty.store(true, Ordering::Release);
    }

    fn listener_object(&self) -> *mut c_void {
        Arc::as_ptr(&self.shared) as *mut c_void
    }

    fn parameter(&self, id: u32) -> AudioUnitParameter {
        AudioUnitParameter {
            mAudioUnit: self.unit,
            mParameterID: id,
            mScope: kAudioUnitScope_Global,
            mElement: 0,
        }
    }

    /// One-time setup after instantiation.
    ///
    /// # Safety
    /// `self.unit` must be valid; called once, before any other method.
    unsafe fn setup(&mut self) {
        let unit = self.unit;
        let context = self.listener_object();

        let input_buses: u32 = get_property(
            unit,
            kAudioUnitProperty_ElementCount,
            kAudioUnitScope_Input,
            0,
        )
        .unwrap_or(0);
        self.has_input = input_buses > 0;
        self.has_sidechain = input_buses > SIDECHAIN_BUS;

        // Tempo for delay/modulation plugins that sync to the host.
        let callbacks = HostCallbackInfo {
            hostUserData: context,
            beatAndTempoProc: Some(host_beat_and_tempo),
            musicalTimeLocationProc: Some(host_musical_time),
            transportStateProc: Some(host_transport_state),
            transportStateProc2: None,
        };
        // Optional: plenty of units do not implement it.
        let _ = set_property(
            unit,
            kAudioUnitProperty_HostCallbacks,
            kAudioUnitScope_Global,
            0,
            &callbacks,
        );

        if let Some(context) = NonNull::new(context) {
            for property in [
                kAudioUnitProperty_ParameterList,
                kAudioUnitProperty_PresentPreset,
                kAudioUnitProperty_Latency,
            ] {
                AudioUnitAddPropertyListener(
                    unit,
                    property,
                    Some(property_listener),
                    context.as_ptr(),
                );
            }

            let mut listener: AUParameterListenerRef = ptr::null_mut();
            let status = AUListenerCreate(
                Some(parameter_listener),
                context,
                None,
                None,
                0.03,
                NonNull::from(&mut listener),
            );
            if status == 0 {
                self.listener = listener;
            } else {
                log::warn!(
                    "{}: no parameter notifications ({})",
                    self.descriptor.name,
                    status_string(status)
                );
            }
        }

        self.rescan_params();
    }

    /// Re-read the parameter list and subscribe to every parameter.
    ///
    /// # Safety
    /// `self.unit` must be valid.
    unsafe fn rescan_params(&mut self) {
        self.params = read_params(self.unit);
        if self.listener.is_null() {
            return;
        }
        let object = self.listener_object();
        for param in &self.params {
            let mut parameter = self.parameter(param.info.id);
            // Adding a parameter twice is harmless.
            AUListenerAddParameter(self.listener, object, NonNull::from(&mut parameter));
        }
    }

    fn param(&self, id: u32) -> Option<&AuParam> {
        self.params.iter().find(|p| p.info.id == id)
    }

    fn supported_channels(&self) -> Vec<(i16, i16)> {
        // SAFETY: `self.unit` is valid; the buffer is sized from the
        // property's own reported size.
        unsafe {
            let Some((size, _)) = property_info(
                self.unit,
                kAudioUnitProperty_SupportedNumChannels,
                kAudioUnitScope_Global,
                0,
            ) else {
                return Vec::new();
            };
            let count = size as usize / size_of::<AUChannelInfo>();
            if count == 0 {
                return Vec::new();
            }
            let mut infos = vec![
                AUChannelInfo {
                    inChannels: 0,
                    outChannels: 0
                };
                count
            ];
            let mut size = (count * size_of::<AUChannelInfo>()) as u32;
            let status = AudioUnitGetProperty(
                self.unit,
                kAudioUnitProperty_SupportedNumChannels,
                kAudioUnitScope_Global,
                0,
                NonNull::new_unchecked(infos.as_mut_ptr().cast::<c_void>()),
                NonNull::from(&mut size),
            );
            if status != 0 {
                return Vec::new();
            }
            infos.truncate(size as usize / size_of::<AUChannelInfo>());
            infos
                .iter()
                .map(|i| (i.inChannels, i.outChannels))
                .collect()
        }
    }

    /// Try to configure the unit's main buses.
    ///
    /// # Safety
    /// `self.unit` must be valid and uninitialized.
    unsafe fn set_formats(&self, sample_rate: f64, inputs: usize, outputs: usize) -> bool {
        if inputs > 0 {
            let format = stream_format(sample_rate, inputs);
            if set_property(
                self.unit,
                kAudioUnitProperty_StreamFormat,
                kAudioUnitScope_Input,
                0,
                &format,
            )
            .is_err()
            {
                return false;
            }
        }
        let format = stream_format(sample_rate, outputs);
        set_property(
            self.unit,
            kAudioUnitProperty_StreamFormat,
            kAudioUnitScope_Output,
            0,
            &format,
        )
        .is_ok()
    }

    /// Channel count the unit currently has on one of its buses.
    ///
    /// # Safety
    /// `self.unit` must be valid.
    unsafe fn bus_channels(&self, scope: AudioUnitScope, bus: u32) -> usize {
        get_property::<AudioStreamBasicDescription>(
            self.unit,
            kAudioUnitProperty_StreamFormat,
            scope,
            bus,
        )
        .map(|f| f.mChannelsPerFrame as usize)
        .unwrap_or(0)
    }

    /// Configure the sidechain bus for a key `wanted` channels wide, or as
    /// wide as the unit insists on. Returns the width it ended up with; zero
    /// if the unit will not take a sidechain at this sample rate.
    ///
    /// # Safety
    /// `self.unit` must be valid and uninitialized.
    unsafe fn set_sidechain_format(&self, sample_rate: f64, wanted: usize) -> usize {
        let own = self.bus_channels(kAudioUnitScope_Input, SIDECHAIN_BUS);
        for channels in [wanted, own] {
            if channels == 0 {
                continue;
            }
            let format = stream_format(sample_rate, channels);
            if set_property(
                self.unit,
                kAudioUnitProperty_StreamFormat,
                kAudioUnitScope_Input,
                SIDECHAIN_BUS,
                &format,
            )
            .is_ok()
            {
                return channels;
            }
        }
        0
    }

    /// Connect or disconnect one input bus. A unit with nothing connected to
    /// its sidechain bus keys from its main input.
    ///
    /// # Safety
    /// `self.unit` must be valid and not rendering; `state`, if given, must
    /// stay valid until the bus is disconnected.
    /// Unregister every callback whose context lives in a processor: its
    /// input and sidechain render callbacks and its MIDI output callback.
    /// Called before a processor is dropped, whatever happened, so the unit
    /// can never call into freed memory. Clearing what was never set is
    /// harmless.
    ///
    /// # Safety
    /// `self.unit` must be valid and not rendering.
    unsafe fn clear_callbacks(&mut self) {
        if self.has_input {
            let _ = self.connect_input(0, None);
        }
        if self.has_sidechain || self.keyed {
            let _ = self.connect_input(SIDECHAIN_BUS, None);
        }
        self.keyed = false;
        let none = MidiOutputCallback {
            callback: None,
            user_data: ptr::null_mut(),
        };
        let _ = super::set_property(
            self.unit,
            kAudioUnitProperty_MIDIOutputCallback,
            kAudioUnitScope_Global,
            0,
            &none,
        );
    }

    unsafe fn connect_input(&self, bus: u32, state: Option<&mut RenderState>) -> OSStatus {
        let callback = match state {
            Some(state) => AURenderCallbackStruct {
                inputProc: Some(input_callback),
                inputProcRefCon: (state as *mut RenderState).cast::<c_void>(),
            },
            None => AURenderCallbackStruct {
                inputProc: None,
                inputProcRefCon: ptr::null_mut(),
            },
        };
        match set_property(
            self.unit,
            kAudioUnitProperty_SetRenderCallback,
            kAudioUnitScope_Input,
            bus,
            &callback,
        ) {
            Ok(()) => 0,
            Err(status) => status,
        }
    }
}

/// Read the unit's global-scope parameters.
///
/// # Safety
/// `unit` must be a valid Audio Unit.
unsafe fn read_params(unit: AudioUnit) -> Vec<AuParam> {
    let Some((size, _)) = property_info(
        unit,
        kAudioUnitProperty_ParameterList,
        kAudioUnitScope_Global,
        0,
    ) else {
        return Vec::new();
    };
    let count = size as usize / size_of::<u32>();
    if count == 0 {
        return Vec::new();
    }
    let mut ids = vec![0_u32; count];
    let mut size = (count * size_of::<u32>()) as u32;
    let status = AudioUnitGetProperty(
        unit,
        kAudioUnitProperty_ParameterList,
        kAudioUnitScope_Global,
        0,
        NonNull::new_unchecked(ids.as_mut_ptr().cast::<c_void>()),
        NonNull::from(&mut size),
    );
    if status != 0 {
        return Vec::new();
    }
    ids.truncate(size as usize / size_of::<u32>());

    let mut params = Vec::with_capacity(ids.len());
    for id in ids {
        let Ok(raw) = get_property::<AudioUnitParameterInfo>(
            unit,
            kAudioUnitProperty_ParameterInfo,
            kAudioUnitScope_Global,
            id,
        ) else {
            continue;
        };
        let flags = raw.flags;

        let mut name = String::new();
        if flags.contains(AudioUnitParameterOptions::Flag_HasCFNameString)
            && !raw.cfNameString.is_null()
        {
            if flags.contains(AudioUnitParameterOptions::Flag_CFNameRelease) {
                // The unit handed us a reference to release.
                name = take_cf_string(raw.cfNameString).unwrap_or_default();
            } else {
                name = (*raw.cfNameString).to_string();
            }
        }
        if name.is_empty() {
            let bytes: &[u8] =
                std::slice::from_raw_parts(raw.name.as_ptr().cast::<u8>(), raw.name.len());
            name = CStr::from_bytes_until_nul(bytes)
                .map(|c| c.to_string_lossy().into_owned())
                .unwrap_or_default();
        }
        if name.is_empty() {
            name = format!("Parameter {id}");
        }

        let unit_kind = raw.unit.0;
        let (min, max) = (raw.minValue, raw.maxValue);
        let mut info = ParamInfo::new(id, name);
        info.unit = unit_label(unit_kind).to_string();
        info.steps = match unit_kind {
            UNIT_BOOLEAN => 1,
            UNIT_INDEXED => (max - min).round().max(0.0) as u32,
            _ => 0,
        };
        let writable = flags.contains(AudioUnitParameterOptions::Flag_IsWritable);
        info.read_only = !writable;
        info.automatable =
            writable && !flags.contains(AudioUnitParameterOptions::Flag_MeterReadOnly);
        info.hidden = flags.contains(AudioUnitParameterOptions::Flag_ExpertMode);
        let mut parameter = AudioUnitParameter {
            mAudioUnit: unit,
            mParameterID: id,
            mScope: kAudioUnitScope_Global,
            mElement: 0,
        };
        info.default = if max > min {
            (AUParameterValueToLinear(raw.defaultValue, NonNull::from(&mut parameter)) as f64)
                .clamp(0.0, 1.0)
        } else {
            0.0
        };

        params.push(AuParam {
            info,
            min,
            max,
            unit: unit_kind,
            values_have_strings: flags.contains(AudioUnitParameterOptions::Flag_ValuesHaveStrings),
        });
    }
    params
}

impl PluginInstance for AuInstance {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }

    fn accepts_midi(&self) -> bool {
        // Instruments and music effects take MIDI through
        // `MusicDeviceMIDIEvent`; plain effects do not.
        self.wants_midi
    }

    fn produces_midi(&self) -> bool {
        // A unit that sends MIDI names its outputs.
        // SAFETY: the unit is valid while the instance lives.
        unsafe {
            super::property_info(
                self.unit,
                kAudioUnitProperty_MIDIOutputCallbackInfo,
                kAudioUnitScope_Global,
                0,
            )
        }
        .is_some_and(|(size, _)| size > 0)
    }

    fn activate(
        &mut self,
        config: &ActivateConfig,
    ) -> Result<Box<dyn PluginProcessor>, PluginError> {
        // SAFETY: `self.unit` is valid for the lifetime of `self`; the unit
        // is not rendering (the engine never activates an active plugin).
        unsafe {
            if self.initialized {
                AudioUnitUninitialize(self.unit);
                self.initialized = false;
            }
            self.sample_rate = config.sample_rate;

            // The width asked for in and out (out only, for an instrument),
            // or not at all: nothing is summed, spread or passed around it.
            // In is one channel for the plugin that widens a mono-in chain.
            let supported = self.supported_channels();
            let wanted_inputs = config.input_channels.clamp(1, config.channels);
            let layout = choose_layout(&supported, wanted_inputs, config.channels, self.has_input)
                .filter(|(inputs, outputs)| {
                    self.set_formats(config.sample_rate, *inputs, *outputs)
                });
            let Some((inputs, outputs)) = layout else {
                return Err(PluginError::Unsupported(
                    match (self.has_input, wanted_inputs < config.channels) {
                        (false, _) => format!("it can't run with {} channels out", config.channels),
                        (true, false) => {
                            format!("it can't run with {} channels in and out", config.channels)
                        }
                        (true, true) => format!(
                            "it can't run with {} channel in and {} out",
                            wanted_inputs, config.channels
                        ),
                    },
                ));
            };

            let max_frames = config.max_block as u32;
            if let Err(status) = set_property(
                self.unit,
                kAudioUnitProperty_MaximumFramesPerSlice,
                kAudioUnitScope_Global,
                0,
                &max_frames,
            ) {
                log::warn!(
                    "{}: could not set the maximum block size ({})",
                    self.descriptor.name,
                    status_string(status)
                );
            }

            // The sidechain is connected only while the host has something
            // to feed it with.
            let key_channels = if config.sidechain_channels > 0 && self.has_sidechain {
                self.set_sidechain_format(config.sample_rate, config.sidechain_channels)
            } else {
                0
            };

            let mut processor = Box::new(AuProcessor::new(
                self.unit,
                self.shared.clone(),
                inputs,
                outputs,
                key_channels,
                config,
                self.wants_midi,
            ));

            // What it sends out is collected while it renders, for the
            // MIDI routes.
            if self.produces_midi() {
                let callback = MidiOutputCallback {
                    callback: Some(collect_midi_sent),
                    user_data: (&mut *processor.midi_sent as *mut MidiSent).cast(),
                };
                processor.sends_midi = super::set_property(
                    self.unit,
                    kAudioUnitProperty_MIDIOutputCallback,
                    kAudioUnitScope_Global,
                    0,
                    &callback,
                )
                .is_ok();
            }

            if inputs > 0 {
                let status = self.connect_input(0, Some(&mut *processor.render));
                if status != 0 {
                    // The processor is dropped with this error: nothing may
                    // keep pointing into it.
                    self.clear_callbacks();
                    return Err(PluginError::failed(format!(
                        "could not connect the input ({})",
                        status_string(status)
                    )));
                }
            }
            if key_channels > 0 {
                let status = self.connect_input(SIDECHAIN_BUS, Some(&mut *processor.render));
                if status == 0 {
                    self.keyed = true;
                } else {
                    // The plugin still works, keyed from its own input.
                    log::warn!(
                        "{}: could not connect the sidechain ({})",
                        self.descriptor.name,
                        status_string(status)
                    );
                }
            }

            let status = AudioUnitInitialize(self.unit);
            if status != 0 {
                self.clear_callbacks();
                return Err(PluginError::failed(format!(
                    "AudioUnitInitialize failed ({})",
                    status_string(status)
                )));
            }
            self.initialized = true;
            Ok(processor)
        }
    }

    fn channel_widths(&mut self) -> Option<Widths> {
        if self.widths.is_some() {
            return self.widths;
        }
        // Formats can only be tried on a unit that is not running.
        if self.initialized {
            return None;
        }
        let supported = self.supported_channels();
        let widths = widths_from_supported(&supported, self.has_input).unwrap_or_else(|| {
            // Not published: try each width on the unit itself.
            let rate = self.sample_rate;
            let has_input = self.has_input;
            Widths::probe(|n| {
                let (inputs, outputs) = layout_for(n, has_input);
                // SAFETY: the unit is valid and not initialized.
                unsafe { self.set_formats(rate, inputs, outputs) }
            })
        });
        self.widths = Some(widths);
        Some(widths)
    }

    fn widens(&mut self) -> Option<bool> {
        if self.widens.is_some() {
            return self.widens;
        }
        // Formats can only be tried on a unit that is not running.
        if self.initialized {
            return None;
        }
        let supported = self.supported_channels();
        let rate = self.sample_rate;
        let widens = widens_from_supported(&supported, self.has_input).unwrap_or_else(|| {
            // Not published: try it on the unit itself.
            // SAFETY: the unit is valid and not initialized.
            unsafe { self.set_formats(rate, 1, 2) }
        });
        self.widens = Some(widens);
        Some(widens)
    }

    fn deactivate(&mut self, processor: Box<dyn PluginProcessor>) {
        // SAFETY: the engine guarantees the audio thread has released the
        // processor, so nothing is rendering.
        unsafe {
            if self.initialized {
                AudioUnitUninitialize(self.unit);
                self.initialized = false;
            }
            // The callback contexts die with the processor: all of them are
            // cleared, not only those it is thought to have now.
            self.clear_callbacks();
        }
        drop(processor);
    }

    fn sidechain_channels(&mut self, _channels: usize) -> usize {
        if !self.has_sidechain {
            return 0;
        }
        // SAFETY: `self.unit` is valid.
        let own = unsafe { self.bus_channels(kAudioUnitScope_Input, SIDECHAIN_BUS) };
        // Wider sidechains exist, but a key is mono or stereo.
        own.clamp(1, 2)
    }

    fn latency_samples(&mut self) -> u32 {
        // SAFETY: `self.unit` is valid.
        let seconds: f64 = unsafe {
            get_property(
                self.unit,
                kAudioUnitProperty_Latency,
                kAudioUnitScope_Global,
                0,
            )
        }
        .unwrap_or(0.0);
        if seconds.is_finite() && seconds > 0.0 {
            (seconds * self.sample_rate).round() as u32
        } else {
            0
        }
    }

    fn params(&mut self) -> Vec<ParamInfo> {
        self.params.iter().map(|p| p.info.clone()).collect()
    }

    fn param_value(&mut self, id: u32) -> Option<f64> {
        let param = self.param(id)?;
        if param.max <= param.min {
            return Some(0.0);
        }
        let mut value: AudioUnitParameterValue = 0.0;
        let mut parameter = self.parameter(id);
        // SAFETY: `self.unit` is valid; out-pointers outlive the calls.
        unsafe {
            let status = AudioUnitGetParameter(
                self.unit,
                id,
                kAudioUnitScope_Global,
                0,
                NonNull::from(&mut value),
            );
            if status != 0 {
                return None;
            }
            Some(
                (AUParameterValueToLinear(value, NonNull::from(&mut parameter)) as f64)
                    .clamp(0.0, 1.0),
            )
        }
    }

    fn param_text(&mut self, id: u32, value: f64) -> String {
        let Some(param) = self.param(id) else {
            return String::new();
        };
        let (min, max, unit, has_strings) =
            (param.min, param.max, param.unit, param.values_have_strings);
        let mut parameter = self.parameter(id);
        // SAFETY: `self.unit` is valid; all pointers outlive the calls and
        // returned CoreFoundation objects are owned by us.
        unsafe {
            let mut raw = AUParameterValueFromLinear(
                value.clamp(0.0, 1.0) as f32,
                NonNull::from(&mut parameter),
            );

            if has_strings {
                let mut request = AudioUnitParameterStringFromValue {
                    inParamID: id,
                    inValue: NonNull::from(&mut raw),
                    outString: ptr::null(),
                };
                let mut size = size_of::<AudioUnitParameterStringFromValue>() as u32;
                let status = AudioUnitGetProperty(
                    self.unit,
                    kAudioUnitProperty_ParameterStringFromValue,
                    kAudioUnitScope_Global,
                    0,
                    NonNull::from(&mut request).cast::<c_void>(),
                    NonNull::from(&mut size),
                );
                if status == 0 {
                    if let Some(text) = take_cf_string(request.outString) {
                        return text;
                    }
                }
            }

            match unit {
                UNIT_BOOLEAN => return if raw >= 0.5 { "On" } else { "Off" }.to_string(),
                UNIT_INDEXED => {
                    let mut names: *const CFArray<CFString> = ptr::null();
                    let mut size = size_of::<*const c_void>() as u32;
                    let status = AudioUnitGetProperty(
                        self.unit,
                        kAudioUnitProperty_ParameterValueStrings,
                        kAudioUnitScope_Global,
                        id,
                        NonNull::from(&mut names).cast::<c_void>(),
                        NonNull::from(&mut size),
                    );
                    if status == 0 {
                        if let Some(names) = NonNull::new(names as *mut CFArray<CFString>) {
                            let names = CFRetained::from_raw(names);
                            let index = (raw - min).round().max(0.0) as usize;
                            if let Some(name) = names.get(index) {
                                return name.to_string();
                            }
                        }
                    }
                    return format!("{}", raw.round() as i64);
                }
                _ => {}
            }

            let range = (max - min).abs();
            if range >= 1000.0 {
                format!("{raw:.0}")
            } else if range >= 100.0 {
                format!("{raw:.1}")
            } else {
                format!("{raw:.2}")
            }
        }
    }

    fn param_changed_by_host(&mut self, id: u32, value: f64) {
        if self.param(id).is_none() {
            return;
        }
        let mut parameter = self.parameter(id);
        // SAFETY: `self.unit` is valid. `AUParameterSet` sets the value
        // (thread-safe by the Audio Unit contract) and notifies the unit's
        // own view, but not our listener, which is named as the sender.
        unsafe {
            let raw = AUParameterValueFromLinear(
                value.clamp(0.0, 1.0) as f32,
                NonNull::from(&mut parameter),
            );
            AUParameterSet(
                self.listener,
                self.listener_object(),
                NonNull::from(&mut parameter),
                raw,
                0,
            );
        }
    }

    fn save_state(&mut self) -> Result<Vec<u8>, PluginError> {
        self.class_info(CFPropertyListFormat::BinaryFormat_v1_0)
    }

    fn factory_presets(&mut self) -> Vec<String> {
        // SAFETY: `self.unit` is valid.
        unsafe { self.factory_preset_list() }
            .into_iter()
            .map(|(_, name)| name)
            .collect()
    }

    fn load_factory_preset(&mut self, index: usize) -> Result<Option<(u32, f64)>, PluginError> {
        // SAFETY: `self.unit` is valid; the preset's name outlives the call.
        unsafe {
            let presets = self.factory_preset_list();
            let (number, name) = presets
                .get(index)
                .ok_or_else(|| PluginError::failed("there is no such preset"))?;
            let name = CFString::from_str(name);
            let preset = AUPreset {
                presetNumber: *number,
                presetName: &*name as *const CFString,
            };
            set_property(
                self.unit,
                kAudioUnitProperty_PresentPreset,
                kAudioUnitScope_Global,
                0,
                &preset,
            )
            .map_err(|status| {
                PluginError::State(format!(
                    "the Audio Unit would not load the preset ({})",
                    status_string(status)
                ))
            })?;
            self.everything_changed();
        }
        Ok(None)
    }

    fn load_preset_file(&mut self, data: &[u8]) -> Result<(), PluginError> {
        // An .aupreset is the unit's class info, written as a property list.
        self.load_state(data)
    }

    fn save_preset_file(&mut self) -> Result<Vec<u8>, PluginError> {
        self.class_info(CFPropertyListFormat::XMLFormat_v1_0)
    }

    fn load_state(&mut self, data: &[u8]) -> Result<(), PluginError> {
        // SAFETY: `self.unit` is valid; the property list outlives the call.
        unsafe {
            let data = CFData::from_bytes(data);
            let plist = CFPropertyListCreateWithData(
                None,
                Some(&data),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
            )
            .ok_or_else(|| PluginError::State("not a valid Audio Unit state".into()))?;
            let pointer: *const CFPropertyList = &*plist;
            set_property(
                self.unit,
                kAudioUnitProperty_ClassInfo,
                kAudioUnitScope_Global,
                0,
                &pointer,
            )
            .map_err(|status| {
                PluginError::State(format!(
                    "the Audio Unit rejected the state ({})",
                    status_string(status)
                ))
            })?;

            // Tell the unit's own view that every parameter may have changed.
            let mut any = self.parameter(kAUParameterListener_AnyParameter);
            AUParameterListenerNotify(
                self.listener,
                self.listener_object(),
                NonNull::from(&mut any),
            );
        }
        self.shared.params_dirty.store(true, Ordering::Release);
        Ok(())
    }

    fn has_editor(&mut self) -> bool {
        // Every Audio Unit gets at least the system's generic view.
        true
    }

    fn open_editor(&mut self, parent: ParentWindow) -> Result<(u32, u32), PluginError> {
        let ParentWindow::Cocoa(parent) = parent else {
            return Err(PluginError::Unsupported(
                "Audio Unit editors need a Cocoa view".into(),
            ));
        };
        self.close_editor();
        // SAFETY: called on the main thread with a valid parent `NSView`.
        let editor = unsafe { AuEditor::open(self.unit, self.is_v3, parent) }?;
        let size = editor.size();
        self.editor = Some(editor);
        Ok(size)
    }

    fn close_editor(&mut self) {
        if let Some(editor) = self.editor.take() {
            editor.close();
        }
    }

    fn editor_is_open(&self) -> bool {
        self.editor.is_some()
    }

    fn editor_can_resize(&mut self) -> bool {
        self.editor.as_ref().is_some_and(|e| e.can_resize())
    }

    fn resize_editor(&mut self, width: u32, height: u32) -> (u32, u32) {
        match self.editor.as_mut() {
            Some(editor) => editor.set_size(width, height),
            None => (width, height),
        }
    }

    fn idle(&mut self, events: &mut Vec<PluginEvent>) {
        if let Ok(mut pending) = self.shared.events.lock() {
            events.append(&mut pending);
        }
        if self.shared.params_dirty.swap(false, Ordering::AcqRel) {
            // SAFETY: `self.unit` is valid.
            unsafe { self.rescan_params() };
            events.push(PluginEvent::ParamsChanged);
        }
        if self.shared.latency_dirty.swap(false, Ordering::AcqRel) {
            events.push(PluginEvent::LatencyChanged);
        }
        if let Some((width, height)) = self.editor.as_mut().and_then(|e| e.poll_resize()) {
            events.push(PluginEvent::EditorResized { width, height });
        }
    }
}

impl Drop for AuInstance {
    fn drop(&mut self) {
        self.close_editor();
        // SAFETY: we own the unit; nothing else uses it any more.
        unsafe {
            if !self.listener.is_null() {
                AUListenerDispose(self.listener);
            }
            let context = self.listener_object();
            for property in [
                kAudioUnitProperty_ParameterList,
                kAudioUnitProperty_PresentPreset,
                kAudioUnitProperty_Latency,
            ] {
                AudioUnitRemovePropertyListenerWithUserData(
                    self.unit,
                    property,
                    Some(property_listener),
                    context,
                );
            }
            if self.initialized {
                AudioUnitUninitialize(self.unit);
            }
            AudioComponentInstanceDispose(self.unit);
        }
    }
}

/// An `AudioBufferList` with room for any number of buffers.
struct BufferList {
    /// `u64` storage gives the 8-byte alignment `AudioBufferList` needs.
    storage: Vec<u64>,
    count: usize,
}

impl BufferList {
    fn new(count: usize) -> Self {
        let bytes = offset_of!(AudioBufferList, mBuffers) + count.max(1) * size_of::<AudioBuffer>();
        let mut list = Self {
            storage: vec![0; bytes.div_ceil(size_of::<u64>())],
            count,
        };
        // SAFETY: the storage is large enough and suitably aligned.
        unsafe { (*list.as_ptr().as_ptr()).mNumberBuffers = count as u32 };
        list
    }

    fn as_ptr(&mut self) -> NonNull<AudioBufferList> {
        // SAFETY: a Vec's pointer is never null.
        unsafe { NonNull::new_unchecked(self.storage.as_mut_ptr().cast::<AudioBufferList>()) }
    }

    fn buffers(&mut self) -> &mut [AudioBuffer] {
        // SAFETY: the storage holds `count` buffers after the header.
        unsafe {
            let first = ptr::addr_of_mut!((*self.as_ptr().as_ptr()).mBuffers).cast::<AudioBuffer>();
            std::slice::from_raw_parts_mut(first, self.count)
        }
    }
}

/// What the input render callback needs: where this block's input lives.
struct RenderState {
    channels: Vec<*const f32>,
    /// The same for the sidechain bus; empty if it is not connected.
    key: Vec<*const f32>,
    frames: u32,
}

/// The Audio Unit pulls its input through this callback, from inside
/// `AudioUnitRender` on the audio thread.
unsafe extern "C-unwind" fn input_callback(
    refcon: NonNull<c_void>,
    _flags: NonNull<AudioUnitRenderActionFlags>,
    _timestamp: NonNull<AudioTimeStamp>,
    bus: u32,
    frames: u32,
    io_data: *mut AudioBufferList,
) -> OSStatus {
    let state = &*(refcon.as_ptr() as *const RenderState);
    if io_data.is_null() {
        return 0;
    }
    let channels = if bus == SIDECHAIN_BUS {
        &state.key
    } else {
        &state.channels
    };
    let count = (*io_data).mNumberBuffers as usize;
    let first = ptr::addr_of_mut!((*io_data).mBuffers).cast::<AudioBuffer>();
    let buffers = std::slice::from_raw_parts_mut(first, count);
    let bytes = frames as usize * size_of::<f32>();
    for (index, buffer) in buffers.iter_mut().enumerate() {
        match channels.get(index) {
            Some(&source) if frames <= state.frames => {
                if buffer.mData.is_null() {
                    // The unit asks us to supply the memory.
                    buffer.mData = source as *mut c_void;
                } else {
                    ptr::copy_nonoverlapping(source, buffer.mData.cast::<f32>(), frames as usize);
                }
                buffer.mDataByteSize = bytes as u32;
            }
            _ => {
                if !buffer.mData.is_null() {
                    let len = bytes.min(buffer.mDataByteSize as usize);
                    ptr::write_bytes(buffer.mData.cast::<u8>(), 0, len);
                }
            }
        }
    }
    0
}

/// The audio-thread side of a hosted Audio Unit.
pub(super) struct AuProcessor {
    unit: AudioUnit,
    shared: Arc<Shared>,
    ports: PortBuffers,
    /// The sidechain bus, if it is connected: its channels are the unit's,
    /// and the host's key signal is adapted to them like the main input.
    key: Option<PortBuffers>,
    output: BufferList,
    render: Box<RenderState>,
    timestamp: AudioTimeStamp,
    wants_midi: bool,
    /// What the unit sends out while it renders, and whether it was given
    /// the callback that collects it.
    midi_sent: Box<MidiSent>,
    sends_midi: bool,
}

/// MIDI an Audio Unit sent out during one render, collected by
/// [`collect_midi_sent`].
struct MidiSent {
    messages: Vec<[u8; 3]>,
}

/// Messages an Audio Unit can send out in one block.
const MAX_MIDI_SENT: usize = 512;

/// `AUMIDIOutputCallbackStruct`.
#[repr(C)]
struct MidiOutputCallback {
    callback: Option<
        unsafe extern "C-unwind" fn(
            *mut c_void,
            *const AudioTimeStamp,
            u32,
            *const coremidi_sys::MIDIPacketList,
        ) -> i32,
    >,
    user_data: *mut c_void,
}

/// Called by the unit, during `AudioUnitRender` on the audio thread, with
/// the MIDI it sends out. Allocation-free: messages beyond the capacity are
/// dropped.
unsafe extern "C-unwind" fn collect_midi_sent(
    user_data: *mut c_void,
    _time: *const AudioTimeStamp,
    _output: u32,
    list: *const coremidi_sys::MIDIPacketList,
) -> i32 {
    if user_data.is_null() || list.is_null() {
        return 0;
    }
    let sent = &mut *user_data.cast::<MidiSent>();
    let count = ptr::addr_of!((*list).numPackets).read_unaligned();
    let mut packet = ptr::addr_of!((*list).packet).cast::<coremidi_sys::MIDIPacket>();
    for _ in 0..count {
        let len = ptr::addr_of!((*packet).length).read_unaligned() as usize;
        let data =
            std::slice::from_raw_parts(ptr::addr_of!((*packet).data).cast::<u8>(), len.min(256));
        olh_core::midi::split_messages(data, |message| {
            if sent.messages.len() < MAX_MIDI_SENT {
                let mut bytes = [0; 3];
                bytes[..message.len()].copy_from_slice(message);
                sent.messages.push(bytes);
            }
        });
        packet = coremidi_sys::MIDIPacketNext(packet);
    }
    0
}

// SAFETY: the processor is used by one thread at a time (the engine moves
// it to the audio thread and back); the raw pointers it holds refer to its
// own heap buffers and to the Audio Unit, which may be rendered from any
// single thread.
unsafe impl Send for AuProcessor {}

impl AuProcessor {
    fn new(
        unit: AudioUnit,
        shared: Arc<Shared>,
        inputs: usize,
        outputs: usize,
        key_channels: usize,
        config: &ActivateConfig,
        wants_midi: bool,
    ) -> Self {
        let mut ports = PortBuffers::new(inputs, outputs, config.max_block);
        let channels = (0..inputs)
            .map(|ch| ports.inputs.channel_ptr(ch) as *const f32)
            .collect();
        let mut key =
            (key_channels > 0).then(|| PortBuffers::new(key_channels, 0, config.max_block));
        let key_pointers = match key.as_mut() {
            Some(key) => (0..key_channels)
                .map(|ch| key.inputs.channel_ptr(ch) as *const f32)
                .collect(),
            None => Vec::new(),
        };
        // SAFETY: an all-zero `AudioTimeStamp` is valid.
        let mut timestamp: AudioTimeStamp = unsafe { std::mem::zeroed() };
        timestamp.mFlags = AudioTimeStampFlags::SampleTimeValid;
        Self {
            unit,
            shared,
            ports,
            key,
            output: BufferList::new(outputs),
            render: Box::new(RenderState {
                channels,
                key: key_pointers,
                frames: 0,
            }),
            timestamp,
            wants_midi,
            midi_sent: Box::new(MidiSent {
                messages: Vec::with_capacity(MAX_MIDI_SENT),
            }),
            sends_midi: false,
        }
    }
}

impl PluginProcessor for AuProcessor {
    fn process(&mut self, ctx: &mut ProcessContext<'_>) {
        let frames = ctx.audio.frames();
        if frames == 0 {
            return;
        }

        // Parameter changes are applied by the main-thread side through
        // `AUParameterSet`, so only MIDI is delivered here.
        if self.wants_midi {
            for event in ctx.events_in {
                if let EventKind::Midi(data) = event.kind {
                    // SAFETY: `self.unit` is valid while the processor lives.
                    unsafe {
                        MusicDeviceMIDIEvent(
                            self.unit,
                            data[0] as u32,
                            data[1] as u32,
                            data[2] as u32,
                            event.offset,
                        );
                    }
                }
            }
        }

        let transport = ctx.transport;
        let shared = &self.shared;
        shared.tempo.set(transport.tempo_bpm);
        shared.beat.set(transport.beats);
        shared.bar_start.set(transport.bar_start);
        let samples_per_beat = transport.sample_rate * 60.0 / transport.tempo_bpm.max(1.0);
        let to_next = (transport.beats.ceil() - transport.beats) * samples_per_beat;
        shared
            .to_next_beat
            .store(to_next.round() as u32, Ordering::Relaxed);
        shared.time_sig.store(
            ((transport.time_sig_num as u32) << 16) | transport.time_sig_den as u32,
            Ordering::Relaxed,
        );
        shared.playing.store(transport.playing, Ordering::Relaxed);
        shared.song_sample.set(transport.song_samples as f64);

        self.ports.load(ctx.audio);
        if let Some(key) = self.key.as_mut() {
            match ctx.sidechain {
                Some(signal) => key.load(signal),
                None => {
                    key.inputs.set_frames(frames);
                    key.inputs.clear();
                }
            }
        }
        self.render.frames = frames as u32;

        let bytes = (frames * size_of::<f32>()) as u32;
        let channels = self.ports.outputs.channels();
        for (ch, buffer) in self.output.buffers().iter_mut().enumerate() {
            buffer.mNumberChannels = 1;
            buffer.mDataByteSize = bytes;
            buffer.mData = if ch < channels {
                self.ports.outputs.channel_ptr(ch).cast::<c_void>()
            } else {
                ptr::null_mut()
            };
        }

        let mut flags = AudioUnitRenderActionFlags(0);
        // SAFETY: the unit is initialized for `frames <= max_block`; the
        // buffer list and timestamp outlive the call; the input callback
        // reads `self.render`, which is not otherwise touched during it.
        let status = unsafe {
            AudioUnitRender(
                self.unit,
                &mut flags,
                NonNull::from(&mut self.timestamp),
                0,
                frames as u32,
                self.output.as_ptr(),
            )
        };
        self.timestamp.mSampleTime += frames as f64;
        if self.sends_midi {
            for data in self.midi_sent.messages.drain(..) {
                ctx.events_out.push(olh_core::plugin::Event::midi(0, data));
            }
        }
        if status != 0 {
            // Leave the chain's audio untouched: a failing effect passes
            // signal rather than dropping it.
            return;
        }

        // The unit may have rendered into its own buffers and replaced our
        // pointers, so read the result from wherever the list points now.
        for ch in 0..channels {
            let source = self.output.buffers()[ch].mData as *const f32;
            let ours = self.ports.outputs.channel_ptr(ch);
            if source.is_null() {
                self.ports.outputs.clear_channel(ch);
            } else if !ptr::eq(source, ours) {
                // SAFETY: the unit rendered `frames` samples at `source`;
                // `ours` holds at least `max_block >= frames` samples.
                unsafe { ptr::copy_nonoverlapping(source, ours, frames) };
            }
        }
        self.ports.store(ctx.audio);
    }

    fn reset(&mut self) {
        // SAFETY: `self.unit` is valid while the processor lives.
        unsafe { AudioUnitReset(self.unit, kAudioUnitScope_Global, 0) };
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any + Send> {
        self
    }
}
