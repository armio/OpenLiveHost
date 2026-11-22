//! One hosted VST3 plugin: the main-thread [`Vst3Instance`] and the
//! audio-thread [`Vst3Processor`].
//!
//! A VST3 plugin is two objects. The *component* does the audio processing;
//! the *edit controller* owns the parameters and the editor. They may be
//! one object or two, and the host keeps them in sync: edits made in the
//! controller are queued to the component with the next audio block, and
//! values the component reports back are handed to the controller.

use std::any::Any;
use std::ptr::{self, NonNull};
use std::sync::Arc;

use olh_core::plugin::{
    ActivateConfig, EventKind, ParamInfo, ParentWindow, PluginDescriptor, PluginError, PluginEvent,
    PluginInstance, PluginProcessor, PortBuffers, ProcessContext as HostContext, Widths,
};
use rtrb::{Consumer, Producer, RingBuffer};
use vst3::Steinberg::Vst::ControllerNumbers_::{kAfterTouch, kCtrlProgramChange, kPitchBend};
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{ComPtr, ComWrapper};

use super::com::{
    utf16_to_string, ComponentHandler, EventList, HandlerState, HostApplication, MemoryStream,
    ParamChanges, PlugFrame,
};
use super::module::Module;

const AUDIO: MediaType = 0;
const EVENT: MediaType = 1;
const INPUT: BusDirection = 0;
const OUTPUT: BusDirection = 1;
/// `kAux`: the bus type of a sidechain.
const AUX: BusType = 1;
/// `kSample32`
const SAMPLE_32: i32 = 0;
/// `kRealtime`
const REALTIME: i32 = 0;

const PARAM_CAN_AUTOMATE: i32 = 1;
const PARAM_READ_ONLY: i32 = 2;
const PARAM_HIDDEN: i32 = 16;
const PARAM_IS_BYPASS: i32 = 65536;
/// The parameter that chooses among the plugin's programs.
const PARAM_IS_PROGRAM_CHANGE: i32 = 32768;

/// `ProcessContext` flags: the transport plays; the musical position, bar
/// start, tempo, time signature and continuous time fields are valid.
const CONTEXT_PLAYING: u32 = 1 << 1;
const CONTEXT_PROJECT_TIME_MUSIC_VALID: u32 = 1 << 9;
const CONTEXT_TEMPO_VALID: u32 = 1 << 10;
const CONTEXT_BAR_POSITION_VALID: u32 = 1 << 11;
const CONTEXT_TIME_SIG_VALID: u32 = 1 << 13;
const CONTEXT_CONT_TIME_VALID: u32 = 1 << 17;
const CONTEXT_ALWAYS: u32 = CONTEXT_PROJECT_TIME_MUSIC_VALID
    | CONTEXT_TEMPO_VALID
    | CONTEXT_BAR_POSITION_VALID
    | CONTEXT_TIME_SIG_VALID
    | CONTEXT_CONT_TIME_VALID;

/// Format tag of the combined state blob.
const STATE_MAGIC: &[u8; 4] = b"OLV3";

/// The speaker arrangement to ask for on a chain of `channels`.
fn arrangement_for(channels: usize) -> SpeakerArrangement {
    match channels {
        1 => SpeakerArr::kMono,
        2 => SpeakerArr::kStereo,
        6 => SpeakerArr::k51,
        8 => SpeakerArr::k71Cine,
        n => (1_u64 << n.min(63)) - 1,
    }
}

/// The main-thread side of a hosted VST3 plugin.
pub struct Vst3Instance {
    descriptor: PluginDescriptor,
    component: ComPtr<IComponent>,
    processor: ComPtr<IAudioProcessor>,
    controller: Option<ComPtr<IEditController>>,
    /// True if the controller is its own object (and must be terminated).
    separate_controller: bool,
    connection: Option<(ComPtr<IConnectionPoint>, ComPtr<IConnectionPoint>)>,
    handler_state: Arc<HandlerState>,
    /// Values the processor reported, on their way to the controller.
    feedback: Option<Consumer<(u32, f64)>>,
    active: bool,
    /// The chain widths it can run at, once worked out.
    widths: Option<Widths>,
    /// Whether it takes one channel in and gives two out, once worked out.
    widens: Option<bool>,
    editor: Option<Editor>,
    // Kept alive for as long as the plugin may call back into them.
    _handler: ComWrapper<ComponentHandler>,
    _host: ComWrapper<HostApplication>,
    // Declared last: the module must outlive every object created from it.
    _module: Arc<Module>,
}

struct Editor {
    view: ComPtr<IPlugView>,
    frame: ComWrapper<PlugFrame>,
}

impl Vst3Instance {
    /// Instantiate class `cid` of `module`.
    pub(crate) fn create(
        module: Arc<Module>,
        descriptor: &PluginDescriptor,
        cid: &TUID,
    ) -> Result<Self, PluginError> {
        let host = ComWrapper::new(HostApplication);
        let host_context = host
            .to_com_ptr::<FUnknown>()
            .ok_or_else(|| PluginError::failed("host context unavailable"))?;
        let handler_state = HandlerState::new();
        let handler = ComWrapper::new(ComponentHandler {
            state: handler_state.clone(),
        });

        // SAFETY: straightforward use of the VST3 component lifecycle; all
        // pointers handed to the plugin are kept alive by `self`.
        unsafe {
            let component: ComPtr<IComponent> = module.create(cid)?;
            if component.initialize(host_context.as_ptr()) != kResultOk {
                return Err(PluginError::Load("the plugin failed to initialize".into()));
            }
            let Some(processor) = component.cast::<IAudioProcessor>() else {
                component.terminate();
                return Err(PluginError::Unsupported(
                    "the plugin does not process audio".into(),
                ));
            };

            // The controller: the component itself, or a separate class.
            let mut separate_controller = false;
            let mut controller = component.cast::<IEditController>();
            if controller.is_none() {
                let mut controller_cid: TUID = [0; 16];
                if component.getControllerClassId(&mut controller_cid) == kResultOk
                    && controller_cid != [0; 16]
                {
                    if let Ok(created) = module.create::<IEditController>(&controller_cid) {
                        if created.initialize(host_context.as_ptr()) == kResultOk {
                            controller = Some(created);
                            separate_controller = true;
                        }
                    }
                }
            }

            let mut connection = None;
            if let Some(controller) = &controller {
                if let Some(handler) = handler.to_com_ptr::<IComponentHandler>() {
                    controller.setComponentHandler(handler.as_ptr());
                }
                if separate_controller {
                    // Let the two halves exchange private messages.
                    if let (Some(a), Some(b)) = (
                        component.cast::<IConnectionPoint>(),
                        controller.cast::<IConnectionPoint>(),
                    ) {
                        a.connect(b.as_ptr());
                        b.connect(a.as_ptr());
                        connection = Some((a, b));
                    }
                    // Start the controller off from the component's state.
                    let stream = MemoryStream::new(Vec::new());
                    if let Some(pointer) = stream.to_com_ptr::<IBStream>() {
                        if component.getState(pointer.as_ptr()) == kResultOk {
                            stream.rewind();
                            controller.setComponentState(pointer.as_ptr());
                        }
                    }
                }
            }

            Ok(Self {
                descriptor: descriptor.clone(),
                component,
                processor,
                controller,
                separate_controller,
                connection,
                handler_state,
                feedback: None,
                active: false,
                widths: None,
                widens: None,
                editor: None,
                _handler: handler,
                _host: host,
                _module: module,
            })
        }
    }

    /// Channel count of a bus's current arrangement.
    unsafe fn bus_channels(&self, direction: BusDirection, index: i32) -> usize {
        let mut arrangement: SpeakerArrangement = 0;
        if self
            .processor
            .getBusArrangement(direction, index, &mut arrangement)
            == kResultOk
        {
            arrangement.count_ones() as usize
        } else {
            let mut info: BusInfo = std::mem::zeroed();
            if self
                .component
                .getBusInfo(AUDIO, direction, index, &mut info)
                == kResultOk
            {
                info.channelCount.max(0) as usize
            } else {
                0
            }
        }
    }

    unsafe fn current_arrangements(
        &self,
        direction: BusDirection,
        count: i32,
    ) -> Vec<SpeakerArrangement> {
        (0..count)
            .map(|index| {
                let mut arrangement: SpeakerArrangement = 0;
                self.processor
                    .getBusArrangement(direction, index, &mut arrangement);
                arrangement
            })
            .collect()
    }

    /// Ask for `channels` on the main input (if it has one) and the main
    /// output, the other buses as they are, and check the plugin really
    /// took it. Only while it is not active.
    unsafe fn take_width(&self, channels: usize, sidechain: Option<(i32, usize)>) -> bool {
        self.take_layout(channels, channels, sidechain)
    }

    /// Like [`take_width`](Self::take_width) with `inputs` channels on the
    /// main input: one, for the plugin that widens a mono-in chain.
    unsafe fn take_layout(
        &self,
        inputs: usize,
        channels: usize,
        sidechain: Option<(i32, usize)>,
    ) -> bool {
        let wanted_inputs = inputs;
        let input_buses = self.component.getBusCount(AUDIO, INPUT).max(0);
        let output_buses = self.component.getBusCount(AUDIO, OUTPUT).max(0);
        if output_buses == 0 {
            return false;
        }
        let mut inputs = self.current_arrangements(INPUT, input_buses);
        let mut outputs = self.current_arrangements(OUTPUT, output_buses);
        let wanted = arrangement_for(channels);
        if let Some(main) = inputs.first_mut() {
            *main = arrangement_for(wanted_inputs);
        }
        if let Some((index, key)) = sidechain {
            if let Some(slot) = inputs.get_mut(index as usize) {
                *slot = arrangement_for(key);
            }
        }
        outputs[0] = wanted;
        let accepted = self.processor.setBusArrangements(
            if inputs.is_empty() {
                ptr::null_mut()
            } else {
                inputs.as_mut_ptr()
            },
            input_buses,
            outputs.as_mut_ptr(),
            output_buses,
        ) == kResultOk;
        // Some plugins say yes and keep a layout of their own.
        accepted
            && self.bus_channels(OUTPUT, 0) == channels
            && (input_buses == 0 || self.bus_channels(INPUT, 0) == wanted_inputs)
    }

    /// The plugin's sidechain: its first auxiliary audio input, and the
    /// channel count the plugin gives it by default.
    unsafe fn sidechain_bus(&self) -> Option<(i32, usize)> {
        let count = self.component.getBusCount(AUDIO, INPUT);
        (1..count).find_map(|index| {
            let mut info: BusInfo = std::mem::zeroed();
            let found = self.component.getBusInfo(AUDIO, INPUT, index, &mut info) == kResultOk
                && info.busType == AUX
                && info.channelCount > 0;
            found.then_some((index, info.channelCount as usize))
        })
    }

    /// Stop processing if active. Safe to call repeatedly.
    unsafe fn shut_down_processing(&mut self) {
        if self.active {
            self.processor.setProcessing(0);
            self.component.setActive(0);
            self.active = false;
        }
        if let Ok(mut edits) = self.handler_state.edits.lock() {
            *edits = None;
        }
        self.feedback = None;
    }
}

impl Vst3Instance {
    /// The programs the plugin comes with, as its root unit lists them, and
    /// the parameter that chooses among them.
    fn program_list(&self) -> Option<(u32, Vec<String>)> {
        let controller = self.controller.as_ref()?;
        // SAFETY: plain getters on the main thread; the structures are plain
        // data, valid when zeroed.
        unsafe {
            let param = (0..controller.getParameterCount().max(0)).find_map(|index| {
                let mut raw: ParameterInfo = std::mem::zeroed();
                (controller.getParameterInfo(index, &mut raw) == kResultOk
                    && raw.flags & PARAM_IS_PROGRAM_CHANGE != 0)
                    .then_some(raw.id)
            })?;
            let units = controller.cast::<IUnitInfo>()?;
            let root = (0..units.getUnitCount().max(0)).find_map(|index| {
                let mut info: UnitInfo = std::mem::zeroed();
                (units.getUnitInfo(index, &mut info) == kResultOk && info.id == kRootUnitId)
                    .then_some(info.programListId)
            })?;
            let count = (0..units.getProgramListCount().max(0)).find_map(|index| {
                let mut info: ProgramListInfo = std::mem::zeroed();
                (units.getProgramListInfo(index, &mut info) == kResultOk && info.id == root)
                    .then_some(info.programCount)
            })?;
            let names = (0..count.max(0))
                .map(|index| {
                    let mut name: String128 = [0; 128];
                    if units.getProgramName(root, index, &mut name) == kResultOk {
                        utf16_to_string(&name)
                    } else {
                        format!("Program {}", index + 1)
                    }
                })
                .collect::<Vec<_>>();
            (!names.is_empty()).then_some((param, names))
        }
    }

    /// Which parameter the plugin wants each MIDI controller, channel
    /// aftertouch, pitch bend and program change to set, on each channel,
    /// as it says through `IMidiMapping`: VST3 has no events for them.
    /// `None` if it maps nothing.
    fn midi_map(&self) -> Option<Box<MidiMap>> {
        let controller = self.controller.as_ref()?;
        let mapping = controller.cast::<IMidiMapping>()?;
        let mut map = Box::new(MidiMap {
            ids: [[NO_PARAM; MIDI_MAP_NUMBERS]; 16],
            program_steps: [0; 16],
        });
        let mut any = false;
        // SAFETY: plain queries; `id` is written by the plugin.
        unsafe {
            for (channel, ids) in map.ids.iter_mut().enumerate() {
                for (number, slot) in ids.iter_mut().enumerate() {
                    let mut id: ParamID = 0;
                    if mapping.getMidiControllerAssignment(
                        0,
                        channel as i16,
                        number as CtrlNumber,
                        &mut id,
                    ) == kResultOk
                    {
                        *slot = id;
                        any = true;
                    }
                }
            }
            // A program change picks one of the steps of its parameter.
            let count = controller.getParameterCount().max(0);
            for (ids, steps) in map.ids.iter().zip(map.program_steps.iter_mut()) {
                let id = ids[kCtrlProgramChange as usize];
                if id == NO_PARAM {
                    continue;
                }
                for index in 0..count {
                    let mut raw: ParameterInfo = std::mem::zeroed();
                    if controller.getParameterInfo(index, &mut raw) == kResultOk && raw.id == id {
                        *steps = raw.stepCount.max(0) as u32;
                        break;
                    }
                }
            }
        }
        any.then_some(map)
    }
}

/// The MIDI message a VST3 output event stands for, if it stands for one:
/// notes, polyphonic aftertouch, and the "legacy" controller events that
/// carry controllers, channel aftertouch, pitch bend and program changes.
fn midi_of(event: &Event) -> Option<[u8; 3]> {
    let seven = |value: f32| (value * 127.0).round().clamp(0.0, 127.0) as u8;
    // SAFETY: the union field read is the one the event's type says.
    unsafe {
        match event.r#type as u32 {
            0 => {
                let e = event.__field0.noteOn;
                let channel = (e.channel as u8) & 0x0F;
                Some([
                    0x90 | channel,
                    (e.pitch as u8) & 0x7F,
                    seven(e.velocity).max(1),
                ])
            }
            1 => {
                let e = event.__field0.noteOff;
                let channel = (e.channel as u8) & 0x0F;
                Some([0x80 | channel, (e.pitch as u8) & 0x7F, seven(e.velocity)])
            }
            3 => {
                let e = event.__field0.polyPressure;
                let channel = (e.channel as u8) & 0x0F;
                Some([0xA0 | channel, (e.pitch as u8) & 0x7F, seven(e.pressure)])
            }
            65535 => {
                let e = event.__field0.midiCCOut;
                let channel = (e.channel as u8) & 0x0F;
                let (value, value2) = ((e.value as u8) & 0x7F, (e.value2 as u8) & 0x7F);
                match e.controlNumber as u32 {
                    n if n < 128 => Some([0xB0 | channel, n as u8, value]),
                    n if n == kAfterTouch => Some([0xD0 | channel, value, 0]),
                    n if n == kPitchBend => Some([0xE0 | channel, value, value2]),
                    n if n == kCtrlProgramChange => Some([0xC0 | channel, value, 0]),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

/// Controller numbers a VST3 plugin can map: the 128 MIDI controllers, then
/// channel aftertouch, pitch bend and program change.
const MIDI_MAP_NUMBERS: usize = 131;
const NO_PARAM: ParamID = ParamID::MAX;

/// Where a plugin wants the MIDI it has no events for to go.
struct MidiMap {
    /// The parameter each controller number sets, on each channel.
    ids: [[ParamID; MIDI_MAP_NUMBERS]; 16],
    /// Steps of the program change parameter on each channel.
    program_steps: [u32; 16],
}

impl MidiMap {
    fn param(&self, channel: u8, number: u32) -> Option<ParamID> {
        let id = self.ids[channel as usize & 0x0F][number as usize];
        (id != NO_PARAM).then_some(id)
    }
}

impl PluginInstance for Vst3Instance {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }

    fn activate(
        &mut self,
        config: &ActivateConfig,
    ) -> Result<Box<dyn PluginProcessor>, PluginError> {
        // SAFETY: the plugin is not processing (the engine never activates
        // an active plugin); all out-pointers outlive the calls.
        unsafe {
            self.shut_down_processing();

            if self.processor.canProcessSampleSize(SAMPLE_32) != kResultOk {
                return Err(PluginError::Unsupported(
                    "the plugin cannot process 32-bit float audio".into(),
                ));
            }

            let input_buses = self.component.getBusCount(AUDIO, INPUT).max(0);
            let output_buses = self.component.getBusCount(AUDIO, OUTPUT).max(0);
            if output_buses == 0 {
                return Err(PluginError::Unsupported(
                    "the plugin has no audio output".into(),
                ));
            }

            // The sidechain is only used when the host has something to feed
            // it with; the plugin is asked for the width the host will supply
            // and keeps its own if it refuses.
            let sidechain = if config.sidechain_channels > 0 {
                self.sidechain_bus().map(|(index, _)| index)
            } else {
                None
            };
            // The chain's width on the main buses, or not at all: nothing is
            // summed, spread or passed around the plugin.
            // In is one channel for the plugin that widens a mono-in chain.
            let key = sidechain.map(|index| (index, config.sidechain_channels));
            let wanted_inputs = config.input_channels.clamp(1, config.channels);
            if !self.take_layout(wanted_inputs, config.channels, key) {
                return Err(PluginError::Unsupported(
                    match (input_buses > 0, wanted_inputs < config.channels) {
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
            }
            let main_inputs = if input_buses > 0 { wanted_inputs } else { 0 };
            let main_outputs = config.channels;

            // The main buses are always on. The sidechain is on only while
            // it is fed: switched off, the plugin keys from its own input.
            let sidechain = sidechain
                .map(|index| (index as usize, self.bus_channels(INPUT, index)))
                .filter(|(_, channels)| *channels > 0);
            for index in 0..input_buses {
                let on = index == 0 || sidechain.is_some_and(|(key, _)| key == index as usize);
                self.component.activateBus(AUDIO, INPUT, index, on as TBool);
            }
            for index in 0..output_buses {
                self.component
                    .activateBus(AUDIO, OUTPUT, index, (index == 0) as TBool);
            }
            let has_event_input = self.component.getBusCount(EVENT, INPUT) > 0;
            if has_event_input {
                self.component.activateBus(EVENT, INPUT, 0, 1);
            }
            let midi_map = if has_event_input {
                self.midi_map()
            } else {
                None
            };
            let has_event_output = self.component.getBusCount(EVENT, OUTPUT) > 0;
            if has_event_output {
                self.component.activateBus(EVENT, OUTPUT, 0, 1);
            }

            let mut setup = ProcessSetup {
                processMode: REALTIME,
                symbolicSampleSize: SAMPLE_32,
                maxSamplesPerBlock: config.max_block as i32,
                sampleRate: config.sample_rate,
            };
            if self.processor.setupProcessing(&mut setup) != kResultOk {
                return Err(PluginError::failed(format!(
                    "the plugin rejected {} Hz / {} samples",
                    config.sample_rate, config.max_block
                )));
            }
            if self.component.setActive(1) != kResultOk {
                return Err(PluginError::failed("the plugin could not be activated"));
            }
            // Many plugins do not implement this; the result is not an error.
            self.processor.setProcessing(1);
            self.active = true;

            let (edits_tx, edits_rx) = RingBuffer::new(1024);
            if let Ok(mut edits) = self.handler_state.edits.lock() {
                *edits = Some(edits_tx);
            }
            let (feedback_tx, feedback_rx) = RingBuffer::new(1024);
            self.feedback = Some(feedback_rx);

            Ok(Box::new(Vst3Processor::new(
                self.processor.clone(),
                main_inputs,
                main_outputs,
                input_buses as usize,
                output_buses as usize,
                sidechain,
                (has_event_input, has_event_output),
                midi_map,
                config,
                edits_rx,
                feedback_tx,
            )))
        }
    }

    fn deactivate(&mut self, processor: Box<dyn PluginProcessor>) {
        // SAFETY: the audio thread has released the processor.
        unsafe { self.shut_down_processing() };
        drop(processor);
    }

    fn latency_samples(&mut self) -> u32 {
        // SAFETY: plain getter on a valid processor.
        unsafe { self.processor.getLatencySamples() }
    }

    fn channel_widths(&mut self) -> Option<Widths> {
        if self.widths.is_some() {
            return self.widths;
        }
        // Arrangements can only be changed while it is not processing.
        if self.active {
            return None;
        }
        // SAFETY: the plugin is inactive; every call is a plain bus query or
        // arrangement request.
        let widths = Widths::probe(|n| unsafe { self.take_width(n, None) });
        self.widths = Some(widths);
        Some(widths)
    }

    fn widens(&mut self) -> Option<bool> {
        if self.widens.is_some() {
            return self.widens;
        }
        if self.active {
            return None;
        }
        // SAFETY: as for `channel_widths`.
        let widens =
            unsafe { self.component.getBusCount(AUDIO, INPUT) > 0 && self.take_layout(1, 2, None) };
        self.widens = Some(widens);
        Some(widens)
    }

    fn sidechain_channels(&mut self, _channels: usize) -> usize {
        // SAFETY: bus queries on a valid component, with a zeroed out-struct.
        match unsafe { self.sidechain_bus() } {
            // Wider sidechains exist, but a key is mono or stereo.
            Some((_, channels)) => channels.min(2),
            None => 0,
        }
    }

    fn accepts_midi(&self) -> bool {
        // SAFETY: plain getter.
        unsafe { self.component.getBusCount(EVENT, INPUT) > 0 }
    }

    fn produces_midi(&self) -> bool {
        // SAFETY: plain getter.
        unsafe { self.component.getBusCount(EVENT, OUTPUT) > 0 }
    }

    fn params(&mut self) -> Vec<ParamInfo> {
        let Some(controller) = &self.controller else {
            return Vec::new();
        };
        // SAFETY: `ParameterInfo` is plain data, valid when zeroed.
        unsafe {
            let count = controller.getParameterCount().max(0);
            let mut params = Vec::with_capacity(count as usize);
            for index in 0..count {
                let mut raw: ParameterInfo = std::mem::zeroed();
                if controller.getParameterInfo(index, &mut raw) != kResultOk {
                    continue;
                }
                let mut info = ParamInfo::new(raw.id, utf16_to_string(&raw.title));
                if info.name.is_empty() {
                    info.name = format!("Parameter {}", raw.id);
                }
                info.unit = utf16_to_string(&raw.units);
                info.default = raw.defaultNormalizedValue.clamp(0.0, 1.0);
                info.steps = raw.stepCount.max(0) as u32;
                info.read_only = raw.flags & PARAM_READ_ONLY != 0;
                info.automatable = raw.flags & PARAM_CAN_AUTOMATE != 0 && !info.read_only;
                info.hidden = raw.flags & PARAM_HIDDEN != 0;
                info.is_bypass = raw.flags & PARAM_IS_BYPASS != 0;
                params.push(info);
            }
            params
        }
    }

    fn param_value(&mut self, id: u32) -> Option<f64> {
        let controller = self.controller.as_ref()?;
        // SAFETY: plain getter.
        Some(unsafe { controller.getParamNormalized(id) }.clamp(0.0, 1.0))
    }

    fn param_text(&mut self, id: u32, value: f64) -> String {
        let Some(controller) = &self.controller else {
            return String::new();
        };
        let mut text: String128 = [0; 128];
        // SAFETY: `text` is a full `String128` buffer.
        let result = unsafe { controller.getParamStringByValue(id, value, &mut text) };
        if result == kResultOk {
            utf16_to_string(&text)
        } else {
            format!("{value:.3}")
        }
    }

    fn param_changed_by_host(&mut self, id: u32, value: f64) {
        // The engine delivers the change to the component with the next
        // block; this keeps the controller (and its editor) in step.
        if let Some(controller) = &self.controller {
            // SAFETY: plain setter, main thread.
            unsafe { controller.setParamNormalized(id, value.clamp(0.0, 1.0)) };
        }
    }

    fn save_state(&mut self) -> Result<Vec<u8>, PluginError> {
        // SAFETY: the streams outlive the calls.
        unsafe {
            let component_stream = MemoryStream::new(Vec::new());
            let pointer = component_stream
                .to_com_ptr::<IBStream>()
                .ok_or_else(|| PluginError::State("stream unavailable".into()))?;
            if self.component.getState(pointer.as_ptr()) != kResultOk {
                return Err(PluginError::State(
                    "the plugin did not provide its state".into(),
                ));
            }
            let component_state = component_stream.contents();

            let mut controller_state = Vec::new();
            if let (Some(controller), true) = (&self.controller, self.separate_controller) {
                let stream = MemoryStream::new(Vec::new());
                if let Some(pointer) = stream.to_com_ptr::<IBStream>() {
                    if controller.getState(pointer.as_ptr()) == kResultOk {
                        controller_state = stream.contents();
                    }
                }
            }

            // magic, component length, component state, controller state
            let mut blob = Vec::with_capacity(8 + component_state.len() + controller_state.len());
            blob.extend_from_slice(STATE_MAGIC);
            blob.extend_from_slice(&(component_state.len() as u32).to_le_bytes());
            blob.extend_from_slice(&component_state);
            blob.extend_from_slice(&controller_state);
            Ok(blob)
        }
    }

    fn load_state(&mut self, data: &[u8]) -> Result<(), PluginError> {
        let invalid = || PluginError::State("not a valid VST3 state".into());
        if data.len() < 8 || &data[..4] != STATE_MAGIC {
            return Err(invalid());
        }
        let length = u32::from_le_bytes([data[4], data[5], data[6], data[7]]) as usize;
        let component_state = data.get(8..8 + length).ok_or_else(invalid)?;
        let controller_state = &data[8 + length..];

        // SAFETY: the streams outlive the calls.
        unsafe {
            let stream = MemoryStream::new(component_state.to_vec());
            let pointer = stream.to_com_ptr::<IBStream>().ok_or_else(invalid)?;
            if self.component.setState(pointer.as_ptr()) != kResultOk {
                return Err(PluginError::State("the plugin rejected the state".into()));
            }
            if let Some(controller) = &self.controller {
                stream.rewind();
                controller.setComponentState(pointer.as_ptr());
                if self.separate_controller && !controller_state.is_empty() {
                    let stream = MemoryStream::new(controller_state.to_vec());
                    if let Some(pointer) = stream.to_com_ptr::<IBStream>() {
                        controller.setState(pointer.as_ptr());
                    }
                }
            }
        }
        if let Ok(mut events) = self.handler_state.events.lock() {
            if !events.contains(&PluginEvent::ParamsChanged) {
                events.push(PluginEvent::ParamsChanged);
            }
        }
        Ok(())
    }

    fn factory_presets(&mut self) -> Vec<String> {
        self.program_list()
            .map(|(_, names)| names)
            .unwrap_or_default()
    }

    fn load_factory_preset(&mut self, index: usize) -> Result<Option<(u32, f64)>, PluginError> {
        let (param, names) = self
            .program_list()
            .ok_or_else(|| PluginError::Unsupported("presets".into()))?;
        if index >= names.len() {
            return Err(PluginError::failed("there is no such preset"));
        }
        // The program-change parameter steps through the programs.
        let steps = names.len().saturating_sub(1).max(1);
        Ok(Some((param, index as f64 / steps as f64)))
    }

    fn load_preset_file(&mut self, data: &[u8]) -> Result<(), PluginError> {
        let preset = super::preset::read(data).map_err(PluginError::State)?;
        if !preset.class_id.eq_ignore_ascii_case(&self.descriptor.id) {
            return Err(PluginError::State(format!(
                "this preset is for another plugin than {}",
                self.descriptor.name
            )));
        }
        let controller = preset.controller.unwrap_or_default();
        let mut blob = Vec::with_capacity(8 + preset.component.len() + controller.len());
        blob.extend_from_slice(STATE_MAGIC);
        blob.extend_from_slice(&(preset.component.len() as u32).to_le_bytes());
        blob.extend_from_slice(&preset.component);
        blob.extend_from_slice(&controller);
        self.load_state(&blob)
    }

    fn save_preset_file(&mut self) -> Result<Vec<u8>, PluginError> {
        let blob = self.save_state()?;
        let length = u32::from_le_bytes([blob[4], blob[5], blob[6], blob[7]]) as usize;
        let component = blob[8..8 + length].to_vec();
        let controller = blob[8 + length..].to_vec();
        Ok(super::preset::write(&super::preset::VstPreset {
            class_id: self.descriptor.id.clone(),
            component,
            controller: (!controller.is_empty()).then_some(controller),
        }))
    }

    fn has_editor(&mut self) -> bool {
        // Whether a view exists is only known by asking for one, so claim an
        // editor where views can be hosted and let `open_editor` report
        // plugins that turn out not to have one.
        cfg!(target_os = "macos") && self.controller.is_some()
    }

    fn open_editor(&mut self, parent: ParentWindow) -> Result<(u32, u32), PluginError> {
        let (parent, platform) = match parent {
            ParentWindow::Cocoa(view) => (view, kPlatformTypeNSView),
            ParentWindow::Win32(window) => (window, kPlatformTypeHWND),
            ParentWindow::X11(_) => {
                return Err(PluginError::Unsupported(
                    "VST3 editors are not available on X11 yet".into(),
                ))
            }
        };
        self.close_editor();
        let controller = self
            .controller
            .as_ref()
            .ok_or_else(|| PluginError::Unsupported("the plugin has no editor".into()))?;

        // SAFETY: main thread; `parent` is a valid native view for
        // `platform`; the frame object outlives the view's use of it.
        unsafe {
            let view = ComPtr::from_raw(controller.createView(ViewType::kEditor))
                .ok_or_else(|| PluginError::Unsupported("the plugin has no editor".into()))?;
            if view.isPlatformTypeSupported(platform) != kResultOk {
                return Err(PluginError::Unsupported(
                    "the plugin's editor cannot be embedded on this platform".into(),
                ));
            }
            let frame = ComWrapper::new(PlugFrame {
                requested: std::cell::Cell::new(None),
            });
            if let Some(pointer) = frame.to_com_ptr::<IPlugFrame>() {
                view.setFrame(pointer.as_ptr());
            }
            if view.attached(parent, platform) != kResultOk {
                view.setFrame(ptr::null_mut());
                return Err(PluginError::failed("the plugin's editor failed to open"));
            }
            let mut rect: ViewRect = std::mem::zeroed();
            view.getSize(&mut rect);
            // A resize requested while attaching is covered by the size
            // returned here.
            frame.requested.set(None);
            let size = (
                (rect.right - rect.left).max(1) as u32,
                (rect.bottom - rect.top).max(1) as u32,
            );
            self.editor = Some(Editor { view, frame });
            Ok(size)
        }
    }

    fn close_editor(&mut self) {
        if let Some(editor) = self.editor.take() {
            // SAFETY: main thread; the view is attached.
            unsafe {
                editor.view.setFrame(ptr::null_mut());
                editor.view.removed();
            }
        }
    }

    fn editor_is_open(&self) -> bool {
        self.editor.is_some()
    }

    fn editor_can_resize(&mut self) -> bool {
        match &self.editor {
            // SAFETY: plain getter on an attached view.
            Some(editor) => unsafe { editor.view.canResize() == kResultOk },
            None => false,
        }
    }

    fn resize_editor(&mut self, width: u32, height: u32) -> (u32, u32) {
        let Some(editor) = &self.editor else {
            return (width, height);
        };
        let mut rect = ViewRect {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        };
        // SAFETY: main thread; `rect` outlives the calls.
        unsafe {
            editor.view.checkSizeConstraint(&mut rect);
            editor.view.onSize(&mut rect);
        }
        (
            (rect.right - rect.left).max(1) as u32,
            (rect.bottom - rect.top).max(1) as u32,
        )
    }

    fn idle(&mut self, events: &mut Vec<PluginEvent>) {
        if let Ok(mut pending) = self.handler_state.events.lock() {
            events.append(&mut pending);
        }
        // Values the processor reported (meters, automation read-back) go
        // to the controller so its editor shows them.
        if let (Some(feedback), Some(controller)) = (self.feedback.as_mut(), &self.controller) {
            while let Ok((id, value)) = feedback.pop() {
                // SAFETY: plain setter, main thread.
                unsafe { controller.setParamNormalized(id, value) };
            }
        }
        if let Some((width, height)) = self.editor.as_ref().and_then(|e| e.frame.requested.take()) {
            events.push(PluginEvent::EditorResized { width, height });
        }
    }
}

impl Drop for Vst3Instance {
    fn drop(&mut self) {
        self.close_editor();
        // SAFETY: nothing else uses the plugin any more; this is the
        // documented teardown order.
        unsafe {
            self.shut_down_processing();
            if let Some((a, b)) = self.connection.take() {
                a.disconnect(b.as_ptr());
                b.disconnect(a.as_ptr());
            }
            if let Some(controller) = &self.controller {
                controller.setComponentHandler(ptr::null_mut());
                if self.separate_controller {
                    controller.terminate();
                }
            }
            self.component.terminate();
        }
    }
}

/// The audio-thread side of a hosted VST3 plugin.
pub(super) struct Vst3Processor {
    processor: ComPtr<IAudioProcessor>,
    ports: PortBuffers,
    /// The sidechain bus, if it is switched on: its channels are the plugin's,
    /// and the host's key signal is adapted to them like the main input.
    key: Option<PortBuffers>,
    // Pointer tables the bus descriptions refer to.
    _input_pointers: Vec<*mut f32>,
    _output_pointers: Vec<*mut f32>,
    _key_pointers: Vec<*mut f32>,
    input_buses: Vec<AudioBusBuffers>,
    output_buses: Vec<AudioBusBuffers>,
    input_changes: ComWrapper<ParamChanges>,
    output_changes: ComWrapper<ParamChanges>,
    input_events: ComWrapper<EventList>,
    has_event_input: bool,
    /// What the plugin sends out, for the MIDI routes.
    output_events: ComWrapper<EventList>,
    has_event_output: bool,
    midi_map: Option<Box<MidiMap>>,
    /// Edits from the plugin's own editor.
    edits: Consumer<(u32, f64)>,
    /// Values reported by the plugin, for its controller.
    feedback: Producer<(u32, f64)>,
    context: ProcessContext,
}

// SAFETY: the processor is used by one thread at a time (moved to the audio
// thread and back by the engine). Its raw pointers refer to its own heap
// buffers; its COM objects are only touched by the thread that holds it.
unsafe impl Send for Vst3Processor {}

impl Vst3Processor {
    #[allow(clippy::too_many_arguments)]
    fn new(
        processor: ComPtr<IAudioProcessor>,
        main_inputs: usize,
        main_outputs: usize,
        input_bus_count: usize,
        output_bus_count: usize,
        sidechain: Option<(usize, usize)>,
        (has_event_input, has_event_output): (bool, bool),
        midi_map: Option<Box<MidiMap>>,
        config: &ActivateConfig,
        edits: Consumer<(u32, f64)>,
        feedback: Producer<(u32, f64)>,
    ) -> Self {
        let mut ports = PortBuffers::new(main_inputs, main_outputs, config.max_block);
        let mut key =
            sidechain.map(|(_, channels)| PortBuffers::new(channels, 0, config.max_block));
        let mut key_pointers: Vec<*mut f32> = match key.as_mut() {
            Some(key) => (0..key.inputs.channels())
                .map(|ch| key.inputs.channel_ptr(ch))
                .collect(),
            None => Vec::new(),
        };
        let mut input_pointers: Vec<*mut f32> = (0..main_inputs)
            .map(|ch| ports.inputs.channel_ptr(ch))
            .collect();
        let mut output_pointers: Vec<*mut f32> = (0..main_outputs)
            .map(|ch| ports.outputs.channel_ptr(ch))
            .collect();

        // The main bus carries audio, and the sidechain if it is on; every
        // other bus is switched off and described as empty.
        let empty: *mut *mut f32 = NonNull::dangling().as_ptr();
        let bus = |channels: usize, pointers: &mut Vec<*mut f32>| AudioBusBuffers {
            numChannels: channels as i32,
            silenceFlags: 0,
            __field0: AudioBusBuffers__type0 {
                channelBuffers32: if channels > 0 {
                    pointers.as_mut_ptr()
                } else {
                    empty
                },
            },
        };
        let input_buses = (0..input_bus_count)
            .map(|index| match sidechain {
                _ if index == 0 => bus(main_inputs, &mut input_pointers),
                Some((key_bus, channels)) if key_bus == index => bus(channels, &mut key_pointers),
                _ => bus(0, &mut input_pointers),
            })
            .collect();
        let output_buses = (0..output_bus_count)
            .map(|index| {
                let channels = if index == 0 { main_outputs } else { 0 };
                bus(channels, &mut output_pointers)
            })
            .collect();

        // SAFETY: `ProcessContext` is plain data, valid when zeroed.
        let mut context: ProcessContext = unsafe { std::mem::zeroed() };
        context.sampleRate = config.sample_rate;
        context.state = CONTEXT_ALWAYS;

        Self {
            processor,
            ports,
            key,
            _input_pointers: input_pointers,
            _output_pointers: output_pointers,
            _key_pointers: key_pointers,
            input_buses,
            output_buses,
            input_changes: ParamChanges::new(),
            output_changes: ParamChanges::new(),
            input_events: EventList::new(),
            has_event_input,
            output_events: EventList::new(),
            has_event_output,
            midi_map,
            edits,
            feedback,
            context,
        }
    }

    /// Translate a MIDI message for the plugin: notes and polyphonic
    /// aftertouch become events; controllers, channel aftertouch, pitch
    /// bend and program changes set the parameters the plugin maps them to.
    fn push_midi(&self, offset: u32, data: [u8; 3]) {
        let [status, d1, d2] = data;
        let channel = status & 0x0F;
        let kind = status & 0xF0;
        // SAFETY: `Event` is plain data, valid when zeroed.
        let mut event: Event = unsafe { std::mem::zeroed() };
        event.sampleOffset = offset as i32;
        event.flags = 1; // kIsLive
        match kind {
            0x90 if d2 > 0 => {
                event.r#type = 0; // kNoteOnEvent
                event.__field0.noteOn = NoteOnEvent {
                    channel: channel as i16,
                    pitch: d1 as i16,
                    tuning: 0.0,
                    velocity: d2 as f32 / 127.0,
                    length: 0,
                    noteId: -1,
                };
            }
            0x80 | 0x90 => {
                event.r#type = 1; // kNoteOffEvent
                event.__field0.noteOff = NoteOffEvent {
                    channel: channel as i16,
                    pitch: d1 as i16,
                    velocity: d2 as f32 / 127.0,
                    noteId: -1,
                    tuning: 0.0,
                };
            }
            0xA0 => {
                event.r#type = 3; // kPolyPressureEvent
                event.__field0.polyPressure = PolyPressureEvent {
                    channel: channel as i16,
                    pitch: d1 as i16,
                    pressure: d2 as f32 / 127.0,
                    noteId: -1,
                };
            }
            _ => {
                let Some(map) = self.midi_map.as_deref() else {
                    return;
                };
                let (number, value) = match kind {
                    0xB0 => (d1 as u32, d2 as f64 / 127.0),
                    0xD0 => (kAfterTouch, d1 as f64 / 127.0),
                    0xE0 => (kPitchBend, ((d2 as u32) << 7 | d1 as u32) as f64 / 16383.0),
                    0xC0 => {
                        let steps = map.program_steps[channel as usize];
                        let value = if steps == 0 {
                            d1 as f64 / 127.0
                        } else {
                            (d1 as u32).min(steps) as f64 / steps as f64
                        };
                        (kCtrlProgramChange, value)
                    }
                    _ => return,
                };
                if let Some(id) = map.param(channel, number) {
                    self.input_changes.add(id, offset as i32, value);
                }
                return;
            }
        }
        self.input_events.push(event);
    }
}

impl PluginProcessor for Vst3Processor {
    /// Its table of changed parameters is fixed in size and also takes the
    /// edits made in its own editor: half for the host, half for those.
    fn max_param_events(&self) -> usize {
        super::com::MAX_CHANGED_PARAMS / 2
    }

    fn has_waiting_input(&self) -> bool {
        !self.edits.is_empty()
    }

    fn process(&mut self, ctx: &mut HostContext<'_>) {
        let frames = ctx.audio.frames();
        if frames == 0 {
            return;
        }

        self.input_changes.clear();
        self.output_changes.clear();
        self.input_events.clear();
        self.output_events.clear();
        for event in ctx.events_in {
            match event.kind {
                EventKind::Param { id, value } => {
                    self.input_changes.add(id, event.offset as i32, value)
                }
                EventKind::Midi(data) if self.has_event_input => self.push_midi(event.offset, data),
                _ => {}
            }
        }
        while let Ok((id, value)) = self.edits.pop() {
            self.input_changes.add(id, 0, value);
        }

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
        for bus in self
            .input_buses
            .iter_mut()
            .chain(self.output_buses.iter_mut())
        {
            bus.silenceFlags = 0;
        }

        let transport = ctx.transport;
        self.context.sampleRate = transport.sample_rate;
        self.context.tempo = transport.tempo_bpm;
        self.context.timeSigNumerator = transport.time_sig_num as i32;
        self.context.timeSigDenominator = transport.time_sig_den as i32;
        self.context.projectTimeSamples = transport.song_samples as i64;
        self.context.continousTimeSamples = transport.sample_pos as i64;
        self.context.projectTimeMusic = transport.beats;
        self.context.barPositionMusic = transport.bar_start;
        self.context.state = if transport.playing {
            CONTEXT_ALWAYS | CONTEXT_PLAYING
        } else {
            CONTEXT_ALWAYS
        };

        let as_ptr = |changes: &ComWrapper<ParamChanges>| {
            changes
                .as_com_ref::<IParameterChanges>()
                .map_or(ptr::null_mut(), |c| c.as_ptr())
        };
        let mut data = ProcessData {
            processMode: REALTIME,
            symbolicSampleSize: SAMPLE_32,
            numSamples: frames as i32,
            numInputs: self.input_buses.len() as i32,
            numOutputs: self.output_buses.len() as i32,
            inputs: if self.input_buses.is_empty() {
                ptr::null_mut()
            } else {
                self.input_buses.as_mut_ptr()
            },
            outputs: self.output_buses.as_mut_ptr(),
            inputParameterChanges: as_ptr(&self.input_changes),
            outputParameterChanges: as_ptr(&self.output_changes),
            inputEvents: if self.has_event_input {
                self.input_events
                    .as_com_ref::<IEventList>()
                    .map_or(ptr::null_mut(), |e| e.as_ptr())
            } else {
                ptr::null_mut()
            },
            outputEvents: if self.has_event_output {
                self.output_events
                    .as_com_ref::<IEventList>()
                    .map_or(ptr::null_mut(), |e| e.as_ptr())
            } else {
                ptr::null_mut()
            },
            processContext: &mut self.context,
        };

        // SAFETY: the plugin is active and set up for `frames <= max_block`;
        // every pointer in `data` refers to memory owned by `self` and
        // stays valid for the duration of the call.
        let result = unsafe { self.processor.process(&mut data) };
        if result != kResultOk {
            // Leave the chain's audio untouched: a failing effect passes
            // signal rather than dropping it.
            return;
        }
        self.ports.store(ctx.audio);

        if self.has_event_output {
            let events_out = &mut *ctx.events_out;
            self.output_events.for_each(|event| {
                if let Some(data) = midi_of(event) {
                    events_out.push(olh_core::plugin::Event::midi(
                        event.sampleOffset.max(0) as u32,
                        data,
                    ));
                }
            });
        }

        for (id, value) in self.output_changes.last_values() {
            // Dropped if the main thread is not keeping up; these are
            // display values.
            let _ = self.feedback.push((id, value));
        }
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any + Send> {
        self
    }
}
