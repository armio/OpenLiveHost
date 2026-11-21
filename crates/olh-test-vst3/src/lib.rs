//! A deliberately small VST3 plugin for exercising the host.
//!
//! It is a separate-controller effect (the common shape of real plugins)
//! with three parameters:
//!
//! | id | name | kind |
//! | --- | --- | --- |
//! | 0 | Gain | continuous, 0..1 maps to 0..2× (0.5 = unity) |
//! | 1 | Mute | on/off |
//! | 2 | Level | read-only output: the processor reports its peak |
//!
//! It accepts mono or stereo (input and output alike), saves and restores
//! its state, and reports a fixed latency so the host's latency plumbing
//! has something to read.
//!
//! It also has a sidechain: an auxiliary input bus, mono by default, off by
//! default. While the host has it switched on, the first sidechain channel
//! is added to every output channel, so a test can see exactly what the
//! plugin was given.

#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]
// The bindings' enum constants have a platform-dependent integer type, so a
// cast that is redundant here is needed elsewhere.
#![allow(clippy::unnecessary_cast)]

use std::cell::Cell;
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::{ptr, slice};

// The generated bindings are used through wildcard imports: every COM
// interface comes with a `…Trait` that must be in scope to call it.
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{uid, Class, ComRef, ComWrapper};

pub const PLUGIN_NAME: &str = "OLH Test Gain";
pub const VENDOR: &str = "OpenLiveHost Tests";
pub const VERSION: &str = "1.2.3";
pub const SUB_CATEGORIES: &str = "Fx|Tools";

pub const PARAM_GAIN: u32 = 0;
pub const PARAM_MUTE: u32 = 1;
pub const PARAM_LEVEL: u32 = 2;

/// Latency the plugin reports (it does not actually delay the signal).
pub const LATENCY_SAMPLES: u32 = 17;

/// Class id of the processor, as the host's descriptor id spells it.
pub const PROCESSOR_ID: &str = "0A1B2C3D4E5F60718293A4B5C6D7E8F9";

const PROCESSOR_CID: TUID = uid(0x0A1B2C3D, 0x4E5F6071, 0x8293A4B5, 0xC6D7E8F9);
const CONTROLLER_CID: TUID = uid(0x1A1B2C3D, 0x4E5F6071, 0x8293A4B5, 0xC6D7E8FA);

/// Version tag at the start of the processor state.
const STATE_MAGIC: u32 = 0x4F4C4831; // "OLH1"

fn copy_cstring(src: &str, dst: &mut [c_char]) {
    let limit = dst.len().saturating_sub(1);
    for (i, slot) in dst.iter_mut().enumerate() {
        *slot = match src.as_bytes().get(i) {
            Some(byte) if i < limit => *byte as c_char,
            _ => 0,
        };
    }
}

fn copy_wstring(src: &str, dst: &mut [TChar]) {
    let limit = dst.len().saturating_sub(1);
    let mut units = src.encode_utf16();
    for (i, slot) in dst.iter_mut().enumerate() {
        *slot = match units.next() {
            Some(unit) if i < limit => unit as TChar,
            _ => 0,
        };
    }
}

unsafe fn read_exact(stream: &ComRef<'_, IBStream>, buffer: &mut [u8]) -> bool {
    let mut read = 0;
    stream.read(
        buffer.as_mut_ptr().cast::<c_void>(),
        buffer.len() as i32,
        &mut read,
    ) == kResultOk
        && read as usize == buffer.len()
}

unsafe fn write_all(stream: &ComRef<'_, IBStream>, buffer: &[u8]) -> bool {
    let mut written = 0;
    stream.write(
        buffer.as_ptr() as *mut c_void,
        buffer.len() as i32,
        &mut written,
    ) == kResultOk
        && written as usize == buffer.len()
}

/// Parse the processor state: magic, gain (f64), mute (u8).
unsafe fn read_state(stream: *mut IBStream) -> Option<(f64, bool)> {
    let stream = ComRef::from_raw(stream)?;
    let mut magic = [0_u8; 4];
    let mut gain = [0_u8; 8];
    let mut mute = [0_u8; 1];
    if !read_exact(&stream, &mut magic) || u32::from_le_bytes(magic) != STATE_MAGIC {
        return None;
    }
    if !read_exact(&stream, &mut gain) || !read_exact(&stream, &mut mute) {
        return None;
    }
    Some((f64::from_le_bytes(gain).clamp(0.0, 1.0), mute[0] != 0))
}

// --- processor ---------------------------------------------------------------

struct Processor {
    gain: AtomicU64,
    mute: AtomicBool,
    channels: AtomicU32,
    /// Channels of the sidechain bus.
    key_channels: AtomicU32,
    /// Whether the host switched the sidechain bus on.
    key_active: AtomicBool,
    /// Set once `initialize` received a working host application.
    host_named: AtomicBool,
}

impl Class for Processor {
    type Interfaces = (IComponent, IAudioProcessor);
}

impl Processor {
    fn new() -> Self {
        Self {
            gain: AtomicU64::new(0.5_f64.to_bits()),
            mute: AtomicBool::new(false),
            channels: AtomicU32::new(2),
            key_channels: AtomicU32::new(1),
            key_active: AtomicBool::new(false),
            host_named: AtomicBool::new(false),
        }
    }

    fn arrangement(&self) -> SpeakerArrangement {
        if self.channels.load(Ordering::Relaxed) == 1 {
            SpeakerArr::kMono
        } else {
            SpeakerArr::kStereo
        }
    }

    fn key_arrangement(&self) -> SpeakerArrangement {
        if self.key_channels.load(Ordering::Relaxed) == 1 {
            SpeakerArr::kMono
        } else {
            SpeakerArr::kStereo
        }
    }
}

impl IPluginBaseTrait for Processor {
    unsafe fn initialize(&self, context: *mut FUnknown) -> tresult {
        // A real plugin asks its host who it is; make sure that works.
        if let Some(context) = ComRef::from_raw(context) {
            if let Some(host) = context.cast::<IHostApplication>() {
                let mut name: String128 = [0; 128];
                if host.getName(&mut name) == kResultOk && name[0] != 0 {
                    self.host_named.store(true, Ordering::Relaxed);
                }
            }
        }
        kResultOk
    }

    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IComponentTrait for Processor {
    unsafe fn getControllerClassId(&self, class_id: *mut TUID) -> tresult {
        *class_id = CONTROLLER_CID;
        kResultOk
    }

    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }

    unsafe fn getBusCount(&self, media_type: MediaType, dir: BusDirection) -> i32 {
        if media_type != MediaTypes_::kAudio as MediaType {
            0
        } else if dir == BusDirections_::kInput as BusDirection {
            // Main and sidechain.
            2
        } else {
            1
        }
    }

    unsafe fn getBusInfo(
        &self,
        media_type: MediaType,
        dir: BusDirection,
        index: i32,
        bus: *mut BusInfo,
    ) -> tresult {
        let is_input = dir == BusDirections_::kInput as BusDirection;
        let is_key = is_input && index == 1;
        if media_type != MediaTypes_::kAudio as MediaType || !(index == 0 || is_key) {
            return kInvalidArgument;
        }
        let bus = &mut *bus;
        bus.mediaType = media_type;
        bus.direction = dir;
        if is_key {
            bus.channelCount = self.key_channels.load(Ordering::Relaxed) as i32;
            copy_wstring("Sidechain", &mut bus.name);
            bus.busType = BusTypes_::kAux as BusType;
            bus.flags = 0;
        } else {
            bus.channelCount = self.channels.load(Ordering::Relaxed) as i32;
            copy_wstring(if is_input { "Input" } else { "Output" }, &mut bus.name);
            bus.busType = BusTypes_::kMain as BusType;
            bus.flags = BusInfo_::BusFlags_::kDefaultActive as u32;
        }
        kResultOk
    }

    unsafe fn getRoutingInfo(
        &self,
        _in_info: *mut RoutingInfo,
        _out_info: *mut RoutingInfo,
    ) -> tresult {
        kNotImplemented
    }

    unsafe fn activateBus(
        &self,
        media_type: MediaType,
        dir: BusDirection,
        index: i32,
        state: TBool,
    ) -> tresult {
        if media_type == MediaTypes_::kAudio as MediaType
            && dir == BusDirections_::kInput as BusDirection
            && index == 1
        {
            self.key_active.store(state != 0, Ordering::Relaxed);
        }
        kResultOk
    }

    unsafe fn setActive(&self, _state: TBool) -> tresult {
        kResultOk
    }

    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        match read_state(state) {
            Some((gain, mute)) => {
                self.gain.store(gain.to_bits(), Ordering::Relaxed);
                self.mute.store(mute, Ordering::Relaxed);
                kResultOk
            }
            None => kResultFalse,
        }
    }

    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        let Some(stream) = ComRef::from_raw(state) else {
            return kInvalidArgument;
        };
        let gain = f64::from_bits(self.gain.load(Ordering::Relaxed));
        let mute = self.mute.load(Ordering::Relaxed) as u8;
        if write_all(&stream, &STATE_MAGIC.to_le_bytes())
            && write_all(&stream, &gain.to_le_bytes())
            && write_all(&stream, &[mute])
        {
            kResultOk
        } else {
            kResultFalse
        }
    }
}

impl IAudioProcessorTrait for Processor {
    unsafe fn setBusArrangements(
        &self,
        inputs: *mut SpeakerArrangement,
        num_ins: i32,
        outputs: *mut SpeakerArrangement,
        num_outs: i32,
    ) -> tresult {
        // Hosts describe either the main buses alone or every bus.
        if !(1..=2).contains(&num_ins) || num_outs != 1 || *inputs != *outputs {
            return kResultFalse;
        }
        let count = |arrangement: SpeakerArrangement| match arrangement {
            SpeakerArr::kMono => Some(1),
            SpeakerArr::kStereo => Some(2),
            _ => None,
        };
        let Some(channels) = count(*inputs) else {
            return kResultFalse;
        };
        if num_ins == 2 {
            let Some(key) = count(*inputs.add(1)) else {
                return kResultFalse;
            };
            self.key_channels.store(key, Ordering::Relaxed);
        }
        self.channels.store(channels, Ordering::Relaxed);
        kResultTrue
    }

    unsafe fn getBusArrangement(
        &self,
        dir: BusDirection,
        index: i32,
        arr: *mut SpeakerArrangement,
    ) -> tresult {
        let is_key = dir == BusDirections_::kInput as BusDirection && index == 1;
        if is_key {
            *arr = self.key_arrangement();
        } else if index == 0 {
            *arr = self.arrangement();
        } else {
            return kInvalidArgument;
        }
        kResultOk
    }

    unsafe fn canProcessSampleSize(&self, symbolic_sample_size: i32) -> tresult {
        if symbolic_sample_size == SymbolicSampleSizes_::kSample32 as i32 {
            kResultTrue
        } else {
            kResultFalse
        }
    }

    unsafe fn getLatencySamples(&self) -> u32 {
        LATENCY_SAMPLES
    }

    unsafe fn setupProcessing(&self, _setup: *mut ProcessSetup) -> tresult {
        kResultOk
    }

    unsafe fn setProcessing(&self, _state: TBool) -> tresult {
        kResultOk
    }

    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        let data = &*data;

        if let Some(changes) = ComRef::from_raw(data.inputParameterChanges) {
            for index in 0..changes.getParameterCount() {
                let Some(queue) = ComRef::from_raw(changes.getParameterData(index)) else {
                    continue;
                };
                let points = queue.getPointCount();
                if points <= 0 {
                    continue;
                }
                let (mut offset, mut value) = (0_i32, 0.0_f64);
                if queue.getPoint(points - 1, &mut offset, &mut value) != kResultTrue {
                    continue;
                }
                match queue.getParameterId() {
                    PARAM_GAIN => self.gain.store(value.to_bits(), Ordering::Relaxed),
                    PARAM_MUTE => self.mute.store(value >= 0.5, Ordering::Relaxed),
                    _ => {}
                }
            }
        }

        let frames = data.numSamples as usize;
        if data.numInputs < 1 || data.numOutputs < 1 || frames == 0 {
            return kResultOk;
        }
        let input = &*data.inputs;
        let output = &*data.outputs;
        let channels = input.numChannels.min(output.numChannels) as usize;
        let gain = if self.mute.load(Ordering::Relaxed) {
            0.0
        } else {
            (f64::from_bits(self.gain.load(Ordering::Relaxed)) * 2.0) as f32
        };

        // The key: the first channel of the sidechain bus, while it is on.
        let key: Option<&[f32]> = if self.key_active.load(Ordering::Relaxed) && data.numInputs >= 2
        {
            let bus = &*data.inputs.add(1);
            (bus.numChannels > 0).then(|| {
                let channels = slice::from_raw_parts(bus.__field0.channelBuffers32, 1);
                slice::from_raw_parts(channels[0], frames)
            })
        } else {
            None
        };

        let mut peak = 0.0_f32;
        let ins = slice::from_raw_parts(input.__field0.channelBuffers32, channels);
        let outs = slice::from_raw_parts(output.__field0.channelBuffers32, channels);
        for ch in 0..channels {
            let source = slice::from_raw_parts(ins[ch], frames);
            let target = slice::from_raw_parts_mut(outs[ch], frames);
            for (frame, (t, s)) in target.iter_mut().zip(source).enumerate() {
                *t = *s * gain + key.map_or(0.0, |key| key[frame]);
                peak = peak.max(t.abs());
            }
        }

        // Report the level back, the way a meter parameter does.
        if let Some(changes) = ComRef::from_raw(data.outputParameterChanges) {
            let mut index = 0;
            let id = PARAM_LEVEL;
            if let Some(queue) = ComRef::from_raw(changes.addParameterData(&id, &mut index)) {
                let mut point = 0;
                queue.addPoint(0, peak.min(1.0) as f64, &mut point);
            }
        }
        kResultOk
    }

    unsafe fn getTailSamples(&self) -> u32 {
        0
    }
}

// --- controller --------------------------------------------------------------

struct Controller {
    gain: Cell<f64>,
    mute: Cell<f64>,
    level: Cell<f64>,
    /// Controller-only state, to prove the host stores it separately.
    ui_tag: Cell<u32>,
}

impl Class for Controller {
    type Interfaces = (IEditController,);
}

impl Controller {
    fn new() -> Self {
        Self {
            gain: Cell::new(0.5),
            mute: Cell::new(0.0),
            level: Cell::new(0.0),
            ui_tag: Cell::new(0),
        }
    }
}

impl IPluginBaseTrait for Controller {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }

    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IEditControllerTrait for Controller {
    unsafe fn setComponentState(&self, state: *mut IBStream) -> tresult {
        match read_state(state) {
            Some((gain, mute)) => {
                self.gain.set(gain);
                self.mute.set(if mute { 1.0 } else { 0.0 });
                kResultOk
            }
            None => kResultFalse,
        }
    }

    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        let Some(stream) = ComRef::from_raw(state) else {
            return kInvalidArgument;
        };
        let mut tag = [0_u8; 4];
        if read_exact(&stream, &mut tag) {
            self.ui_tag.set(u32::from_le_bytes(tag));
            kResultOk
        } else {
            kResultFalse
        }
    }

    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        let Some(stream) = ComRef::from_raw(state) else {
            return kInvalidArgument;
        };
        // The tag counts how often the host has changed the gain, which
        // gives the test something controller-specific to round-trip.
        if write_all(&stream, &self.ui_tag.get().to_le_bytes()) {
            kResultOk
        } else {
            kResultFalse
        }
    }

    unsafe fn getParameterCount(&self) -> i32 {
        3
    }

    unsafe fn getParameterInfo(&self, index: i32, info: *mut ParameterInfo) -> tresult {
        let info = &mut *info;
        let automate = ParameterInfo_::ParameterFlags_::kCanAutomate as i32;
        let read_only = ParameterInfo_::ParameterFlags_::kIsReadOnly as i32;
        let (id, title, units, steps, default, flags) = match index {
            0 => (PARAM_GAIN, "Gain", "x", 0, 0.5, automate),
            1 => (PARAM_MUTE, "Mute", "", 1, 0.0, automate),
            2 => (PARAM_LEVEL, "Level", "", 0, 0.0, read_only),
            _ => return kInvalidArgument,
        };
        info.id = id;
        copy_wstring(title, &mut info.title);
        copy_wstring(title, &mut info.shortTitle);
        copy_wstring(units, &mut info.units);
        info.stepCount = steps;
        info.defaultNormalizedValue = default;
        info.unitId = 0;
        info.flags = flags;
        kResultOk
    }

    unsafe fn getParamStringByValue(&self, id: u32, value: f64, string: *mut String128) -> tresult {
        let text = match id {
            PARAM_GAIN => format!("{:.2}", value * 2.0),
            PARAM_MUTE => if value >= 0.5 { "Muted" } else { "Live" }.to_string(),
            PARAM_LEVEL => format!("{value:.3}"),
            _ => return kInvalidArgument,
        };
        copy_wstring(&text, &mut *string);
        kResultOk
    }

    unsafe fn getParamValueByString(
        &self,
        _id: u32,
        _string: *mut TChar,
        _value: *mut f64,
    ) -> tresult {
        kNotImplemented
    }

    unsafe fn normalizedParamToPlain(&self, id: u32, value: f64) -> f64 {
        if id == PARAM_GAIN {
            value * 2.0
        } else {
            value
        }
    }

    unsafe fn plainParamToNormalized(&self, id: u32, plain: f64) -> f64 {
        if id == PARAM_GAIN {
            plain / 2.0
        } else {
            plain
        }
    }

    unsafe fn getParamNormalized(&self, id: u32) -> f64 {
        match id {
            PARAM_GAIN => self.gain.get(),
            PARAM_MUTE => self.mute.get(),
            PARAM_LEVEL => self.level.get(),
            _ => 0.0,
        }
    }

    unsafe fn setParamNormalized(&self, id: u32, value: f64) -> tresult {
        match id {
            PARAM_GAIN => {
                self.gain.set(value);
                self.ui_tag.set(self.ui_tag.get() + 1);
            }
            PARAM_MUTE => self.mute.set(value),
            PARAM_LEVEL => self.level.set(value),
            _ => return kInvalidArgument,
        }
        kResultOk
    }

    unsafe fn setComponentHandler(&self, _handler: *mut IComponentHandler) -> tresult {
        kResultOk
    }

    unsafe fn createView(&self, _name: FIDString) -> *mut IPlugView {
        ptr::null_mut()
    }
}

// --- factory -----------------------------------------------------------------

struct Factory;

impl Class for Factory {
    type Interfaces = (IPluginFactory, IPluginFactory2);
}

const CLASSES: [(TUID, &str); 2] = [
    (PROCESSOR_CID, "Audio Module Class"),
    (CONTROLLER_CID, "Component Controller Class"),
];

impl IPluginFactoryTrait for Factory {
    unsafe fn getFactoryInfo(&self, info: *mut PFactoryInfo) -> tresult {
        let info = &mut *info;
        copy_cstring(VENDOR, &mut info.vendor);
        copy_cstring("https://github.com/armio/OpenLiveHost", &mut info.url);
        copy_cstring("", &mut info.email);
        info.flags = PFactoryInfo_::FactoryFlags_::kUnicode as i32;
        kResultOk
    }

    unsafe fn countClasses(&self) -> i32 {
        CLASSES.len() as i32
    }

    unsafe fn getClassInfo(&self, index: i32, info: *mut PClassInfo) -> tresult {
        let Some((cid, category)) = CLASSES.get(index as usize) else {
            return kInvalidArgument;
        };
        let info = &mut *info;
        info.cid = *cid;
        info.cardinality = PClassInfo_::ClassCardinality_::kManyInstances as i32;
        copy_cstring(category, &mut info.category);
        copy_cstring(PLUGIN_NAME, &mut info.name);
        kResultOk
    }

    unsafe fn createInstance(
        &self,
        cid: FIDString,
        iid: FIDString,
        obj: *mut *mut c_void,
    ) -> tresult {
        let cid = *(cid as *const TUID);
        let instance = if cid == PROCESSOR_CID {
            ComWrapper::new(Processor::new()).to_com_ptr::<FUnknown>()
        } else if cid == CONTROLLER_CID {
            ComWrapper::new(Controller::new()).to_com_ptr::<FUnknown>()
        } else {
            None
        };
        match instance {
            Some(instance) => {
                let unknown = instance.as_ptr();
                ((*(*unknown).vtbl).queryInterface)(unknown, iid as *const TUID, obj)
            }
            None => kInvalidArgument,
        }
    }
}

impl IPluginFactory2Trait for Factory {
    unsafe fn getClassInfo2(&self, index: i32, info: *mut PClassInfo2) -> tresult {
        let Some((cid, category)) = CLASSES.get(index as usize) else {
            return kInvalidArgument;
        };
        let info = &mut *info;
        info.cid = *cid;
        info.cardinality = PClassInfo_::ClassCardinality_::kManyInstances as i32;
        copy_cstring(category, &mut info.category);
        copy_cstring(PLUGIN_NAME, &mut info.name);
        info.classFlags = 0;
        copy_cstring(SUB_CATEGORIES, &mut info.subCategories);
        copy_cstring(VENDOR, &mut info.vendor);
        copy_cstring(VERSION, &mut info.version);
        copy_cstring("VST 3.7.9", &mut info.sdkVersion);
        kResultOk
    }
}

// --- module entry points -----------------------------------------------------

#[cfg(target_os = "windows")]
#[no_mangle]
extern "system" fn InitDll() -> bool {
    true
}

#[cfg(target_os = "windows")]
#[no_mangle]
extern "system" fn ExitDll() -> bool {
    true
}

#[cfg(target_os = "macos")]
#[no_mangle]
extern "system" fn bundleEntry(_bundle: *mut c_void) -> bool {
    true
}

#[cfg(target_os = "macos")]
#[no_mangle]
extern "system" fn bundleExit() -> bool {
    true
}

#[cfg(all(unix, not(target_os = "macos")))]
#[no_mangle]
extern "system" fn ModuleEntry(_library: *mut c_void) -> bool {
    true
}

#[cfg(all(unix, not(target_os = "macos")))]
#[no_mangle]
extern "system" fn ModuleExit() -> bool {
    true
}

#[no_mangle]
extern "system" fn GetPluginFactory() -> *mut IPluginFactory {
    ComWrapper::new(Factory)
        .to_com_ptr::<IPluginFactory>()
        .map_or(ptr::null_mut(), |factory| factory.into_raw())
}
