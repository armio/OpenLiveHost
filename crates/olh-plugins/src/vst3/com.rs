//! The COM objects a VST3 host has to provide to its plugins.
//!
//! VST3 is a COM-style API: besides calling into the plugin, the host hands
//! the plugin objects of its own — a stream to read and write state, queues
//! of parameter changes for every processing block, a handler the plugin's
//! editor reports edits to, and so on. They are implemented here with the
//! `vst3` crate's `Class`/`ComWrapper` machinery.

use std::cell::{Cell, RefCell, UnsafeCell};
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::{Arc, Mutex};

use olh_core::plugin::PluginEvent;
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{Class, ComRef, ComWrapper, Interface};

/// Name plugins see when they ask who is hosting them.
const HOST_NAME: &str = "OpenLiveHost";

/// Decode a NUL-terminated UTF-16 buffer.
pub(crate) fn utf16_to_string(chars: &[TChar]) -> String {
    let len = chars.iter().position(|c| *c == 0).unwrap_or(chars.len());
    String::from_utf16_lossy(&chars[..len])
}

/// Decode a NUL-terminated 8-bit buffer.
pub(crate) fn chars_to_string(chars: &[c_char]) -> String {
    let bytes: Vec<u8> = chars
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Copy a string into a fixed UTF-16 buffer, always NUL-terminated.
pub(crate) fn copy_utf16(src: &str, dst: &mut [TChar]) {
    let limit = dst.len().saturating_sub(1);
    let mut units = src.encode_utf16();
    for (i, slot) in dst.iter_mut().enumerate() {
        *slot = match units.next() {
            Some(unit) if i < limit => unit,
            _ => 0,
        };
    }
}

/// Does the id behind `pointer` name interface `I`?
///
/// # Safety
/// `pointer` must be null or point to 16 readable bytes.
unsafe fn is_interface<I: Interface>(pointer: *const TUID) -> bool {
    if pointer.is_null() {
        return false;
    }
    let bytes = std::slice::from_raw_parts(pointer.cast::<u8>(), 16);
    bytes == I::IID.as_slice()
}

// --- state streams -----------------------------------------------------------

/// An in-memory `IBStream` for plugin state.
pub(crate) struct MemoryStream {
    data: RefCell<Vec<u8>>,
    position: Cell<usize>,
}

impl MemoryStream {
    pub fn new(data: Vec<u8>) -> ComWrapper<Self> {
        ComWrapper::new(Self {
            data: RefCell::new(data),
            position: Cell::new(0),
        })
    }

    pub fn rewind(&self) {
        self.position.set(0);
    }

    pub fn contents(&self) -> Vec<u8> {
        self.data.borrow().clone()
    }
}

impl Class for MemoryStream {
    type Interfaces = (IBStream,);
}

impl IBStreamTrait for MemoryStream {
    unsafe fn read(&self, buffer: *mut c_void, num_bytes: i32, num_read: *mut i32) -> tresult {
        if buffer.is_null() || num_bytes < 0 {
            return kInvalidArgument;
        }
        let data = self.data.borrow();
        let position = self.position.get().min(data.len());
        let count = (num_bytes as usize).min(data.len() - position);
        std::ptr::copy_nonoverlapping(data.as_ptr().add(position), buffer.cast::<u8>(), count);
        self.position.set(position + count);
        if !num_read.is_null() {
            *num_read = count as i32;
        }
        kResultOk
    }

    unsafe fn write(&self, buffer: *mut c_void, num_bytes: i32, num_written: *mut i32) -> tresult {
        if buffer.is_null() || num_bytes < 0 {
            return kInvalidArgument;
        }
        let count = num_bytes as usize;
        let mut data = self.data.borrow_mut();
        let position = self.position.get();
        if data.len() < position + count {
            data.resize(position + count, 0);
        }
        std::ptr::copy_nonoverlapping(buffer.cast::<u8>(), data.as_mut_ptr().add(position), count);
        self.position.set(position + count);
        if !num_written.is_null() {
            *num_written = num_bytes;
        }
        kResultOk
    }

    unsafe fn seek(&self, pos: i64, mode: i32, result: *mut i64) -> tresult {
        let len = self.data.borrow().len() as i64;
        let base = match mode {
            0 => 0,                          // kIBSeekSet
            1 => self.position.get() as i64, // kIBSeekCur
            2 => len,                        // kIBSeekEnd
            _ => return kInvalidArgument,
        };
        let target = (base + pos).clamp(0, len);
        self.position.set(target as usize);
        if !result.is_null() {
            *result = target;
        }
        kResultOk
    }

    unsafe fn tell(&self, pos: *mut i64) -> tresult {
        if pos.is_null() {
            return kInvalidArgument;
        }
        *pos = self.position.get() as i64;
        kResultOk
    }
}

// --- messages between a plugin's processor and controller ---------------------

enum Attribute {
    Int(i64),
    Float(f64),
    String(Vec<TChar>),
    Binary(Vec<u8>),
}

/// `IAttributeList`: the payload of an `IMessage`.
pub(crate) struct HostAttributes {
    values: RefCell<HashMap<Vec<u8>, Attribute>>,
}

impl HostAttributes {
    fn new() -> ComWrapper<Self> {
        ComWrapper::new(Self {
            values: RefCell::new(HashMap::new()),
        })
    }

    unsafe fn key(id: *const c_char) -> Option<Vec<u8>> {
        (!id.is_null()).then(|| CStr::from_ptr(id).to_bytes().to_vec())
    }

    unsafe fn set(&self, id: *const c_char, value: Attribute) -> tresult {
        match Self::key(id) {
            Some(key) => {
                self.values.borrow_mut().insert(key, value);
                kResultOk
            }
            None => kInvalidArgument,
        }
    }
}

impl Class for HostAttributes {
    type Interfaces = (IAttributeList,);
}

impl IAttributeListTrait for HostAttributes {
    unsafe fn setInt(&self, id: *const c_char, value: i64) -> tresult {
        self.set(id, Attribute::Int(value))
    }

    unsafe fn getInt(&self, id: *const c_char, value: *mut i64) -> tresult {
        match Self::key(id).and_then(|k| match self.values.borrow().get(&k) {
            Some(Attribute::Int(v)) => Some(*v),
            _ => None,
        }) {
            Some(v) if !value.is_null() => {
                *value = v;
                kResultOk
            }
            _ => kResultFalse,
        }
    }

    unsafe fn setFloat(&self, id: *const c_char, value: f64) -> tresult {
        self.set(id, Attribute::Float(value))
    }

    unsafe fn getFloat(&self, id: *const c_char, value: *mut f64) -> tresult {
        match Self::key(id).and_then(|k| match self.values.borrow().get(&k) {
            Some(Attribute::Float(v)) => Some(*v),
            _ => None,
        }) {
            Some(v) if !value.is_null() => {
                *value = v;
                kResultOk
            }
            _ => kResultFalse,
        }
    }

    unsafe fn setString(&self, id: *const c_char, string: *const TChar) -> tresult {
        if string.is_null() {
            return kInvalidArgument;
        }
        let mut len = 0;
        while *string.add(len) != 0 {
            len += 1;
        }
        let text = std::slice::from_raw_parts(string, len).to_vec();
        self.set(id, Attribute::String(text))
    }

    unsafe fn getString(
        &self,
        id: *const c_char,
        string: *mut TChar,
        size_in_bytes: u32,
    ) -> tresult {
        let capacity = size_in_bytes as usize / std::mem::size_of::<TChar>();
        if string.is_null() || capacity == 0 {
            return kInvalidArgument;
        }
        let Some(key) = Self::key(id) else {
            return kInvalidArgument;
        };
        let values = self.values.borrow();
        let Some(Attribute::String(text)) = values.get(&key) else {
            return kResultFalse;
        };
        let count = text.len().min(capacity - 1);
        std::ptr::copy_nonoverlapping(text.as_ptr(), string, count);
        *string.add(count) = 0;
        kResultOk
    }

    unsafe fn setBinary(
        &self,
        id: *const c_char,
        data: *const c_void,
        size_in_bytes: u32,
    ) -> tresult {
        if data.is_null() && size_in_bytes > 0 {
            return kInvalidArgument;
        }
        let bytes = if size_in_bytes == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(data.cast::<u8>(), size_in_bytes as usize).to_vec()
        };
        self.set(id, Attribute::Binary(bytes))
    }

    unsafe fn getBinary(
        &self,
        id: *const c_char,
        data: *mut *const c_void,
        size_in_bytes: *mut u32,
    ) -> tresult {
        if data.is_null() || size_in_bytes.is_null() {
            return kInvalidArgument;
        }
        let Some(key) = Self::key(id) else {
            return kInvalidArgument;
        };
        let values = self.values.borrow();
        let Some(Attribute::Binary(bytes)) = values.get(&key) else {
            return kResultFalse;
        };
        // The pointer stays valid until the attribute is replaced, which is
        // the lifetime the interface promises.
        *data = bytes.as_ptr().cast::<c_void>();
        *size_in_bytes = bytes.len() as u32;
        kResultOk
    }
}

/// `IMessage`: plugins allocate these from the host to talk between their
/// processor and controller halves.
pub(crate) struct HostMessage {
    id: RefCell<CString>,
    attributes: ComWrapper<HostAttributes>,
}

impl Class for HostMessage {
    type Interfaces = (IMessage,);
}

impl IMessageTrait for HostMessage {
    unsafe fn getMessageID(&self) -> FIDString {
        self.id.borrow().as_ptr()
    }

    unsafe fn setMessageID(&self, id: FIDString) {
        let id = if id.is_null() {
            CString::default()
        } else {
            CStr::from_ptr(id).to_owned()
        };
        *self.id.borrow_mut() = id;
    }

    unsafe fn getAttributes(&self) -> *mut IAttributeList {
        self.attributes
            .as_com_ref::<IAttributeList>()
            .map_or(std::ptr::null_mut(), |attributes| attributes.as_ptr())
    }
}

/// `IHostApplication`: the context every plugin object is initialized with.
pub(crate) struct HostApplication;

impl Class for HostApplication {
    type Interfaces = (IHostApplication,);
}

impl IHostApplicationTrait for HostApplication {
    unsafe fn getName(&self, name: *mut String128) -> tresult {
        if name.is_null() {
            return kInvalidArgument;
        }
        copy_utf16(HOST_NAME, &mut *name);
        kResultOk
    }

    unsafe fn createInstance(
        &self,
        cid: *mut TUID,
        iid: *mut TUID,
        obj: *mut *mut c_void,
    ) -> tresult {
        if obj.is_null() {
            return kInvalidArgument;
        }
        *obj = std::ptr::null_mut();
        if is_interface::<IMessage>(cid) && is_interface::<IMessage>(iid) {
            let message = ComWrapper::new(HostMessage {
                id: RefCell::new(CString::default()),
                attributes: HostAttributes::new(),
            });
            if let Some(pointer) = message.to_com_ptr::<IMessage>() {
                *obj = pointer.into_raw().cast::<c_void>();
                return kResultOk;
            }
        } else if is_interface::<IAttributeList>(cid) && is_interface::<IAttributeList>(iid) {
            if let Some(pointer) = HostAttributes::new().to_com_ptr::<IAttributeList>() {
                *obj = pointer.into_raw().cast::<c_void>();
                return kResultOk;
            }
        }
        kNotImplemented
    }
}

// --- edits coming from the plugin's own interface -----------------------------

/// What the component handler shares with the instance and the processor.
pub(crate) struct HandlerState {
    /// Notifications for the host, collected until the next idle.
    pub events: Mutex<Vec<PluginEvent>>,
    /// Edits made in the plugin's editor, on their way to the processor.
    /// Present while the plugin is activated.
    pub edits: Mutex<Option<rtrb::Producer<(u32, f64)>>>,
}

impl HandlerState {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            events: Mutex::new(Vec::new()),
            edits: Mutex::new(None),
        })
    }

    fn push(&self, event: PluginEvent) {
        let Ok(mut events) = self.events.lock() else {
            return;
        };
        if let PluginEvent::ParamChanged { id, value } = event {
            // Only the latest value of a parameter matters.
            for existing in events.iter_mut().rev() {
                if let PluginEvent::ParamChanged {
                    id: other,
                    value: old,
                } = existing
                {
                    if *other == id {
                        *old = value;
                        return;
                    }
                }
            }
        } else if events.contains(&event) {
            return;
        }
        if events.len() < 8192 {
            events.push(event);
        }
    }
}

/// `IComponentHandler`: the plugin's controller calls this (on the main
/// thread) when the user edits a parameter in its interface, and when the
/// plugin needs the host to react to a change.
pub(crate) struct ComponentHandler {
    pub state: Arc<HandlerState>,
}

impl Class for ComponentHandler {
    type Interfaces = (IComponentHandler,);
}

impl IComponentHandlerTrait for ComponentHandler {
    unsafe fn beginEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }

    unsafe fn performEdit(&self, id: ParamID, value: ParamValue) -> tresult {
        if let Ok(mut edits) = self.state.edits.lock() {
            if let Some(queue) = edits.as_mut() {
                // If the processor is not keeping up the edit is dropped
                // here; the controller still holds the value.
                let _ = queue.push((id, value));
            }
        }
        self.state.push(PluginEvent::ParamChanged { id, value });
        kResultOk
    }

    unsafe fn endEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }

    unsafe fn restartComponent(&self, flags: i32) -> tresult {
        const RELOAD_COMPONENT: i32 = 1;
        const IO_CHANGED: i32 = 2;
        const PARAM_VALUES_CHANGED: i32 = 4;
        const LATENCY_CHANGED: i32 = 8;
        const PARAM_TITLES_CHANGED: i32 = 16;
        if flags & (PARAM_VALUES_CHANGED | PARAM_TITLES_CHANGED) != 0 {
            self.state.push(PluginEvent::ParamsChanged);
        }
        if flags & LATENCY_CHANGED != 0 {
            self.state.push(PluginEvent::LatencyChanged);
        }
        if flags & (RELOAD_COMPONENT | IO_CHANGED | LATENCY_CHANGED) != 0 {
            self.state.push(PluginEvent::RestartRequested);
        }
        kResultOk
    }
}

// --- per-block parameter changes and events (audio thread) --------------------

/// Points one parameter queue can hold in a block.
const MAX_POINTS: usize = 16;
/// Parameters that can change in one block.
pub(crate) const MAX_CHANGED_PARAMS: usize = 512;
/// Note events that can be delivered in one block: as many as the host
/// hands a plugin, so no note-off is dropped (a stuck note on stage).
pub(crate) const MAX_EVENTS: usize = 1024;

/// `IParamValueQueue`: the changes of one parameter within a block.
pub(crate) struct ParamQueue {
    id: Cell<ParamID>,
    count: Cell<usize>,
    points: UnsafeCell<[(i32, f64); MAX_POINTS]>,
}

impl ParamQueue {
    fn new() -> ComWrapper<Self> {
        ComWrapper::new(Self {
            id: Cell::new(0),
            count: Cell::new(0),
            points: UnsafeCell::new([(0, 0.0); MAX_POINTS]),
        })
    }

    fn push(&self, offset: i32, value: f64) -> usize {
        // SAFETY: the queue is only used by one thread at a time (the audio
        // thread, inside or around `process`).
        let points = unsafe { &mut *self.points.get() };
        let count = self.count.get();
        if count < MAX_POINTS {
            points[count] = (offset, value);
            self.count.set(count + 1);
            count
        } else {
            // Full: the latest value wins.
            points[MAX_POINTS - 1] = (offset, value);
            MAX_POINTS - 1
        }
    }

    fn last(&self) -> Option<f64> {
        let count = self.count.get();
        // SAFETY: as in `push`.
        (count > 0).then(|| unsafe { (*self.points.get())[count - 1].1 })
    }
}

impl Class for ParamQueue {
    type Interfaces = (IParamValueQueue,);
}

impl IParamValueQueueTrait for ParamQueue {
    unsafe fn getParameterId(&self) -> ParamID {
        self.id.get()
    }

    unsafe fn getPointCount(&self) -> i32 {
        self.count.get() as i32
    }

    unsafe fn getPoint(
        &self,
        index: i32,
        sample_offset: *mut i32,
        value: *mut ParamValue,
    ) -> tresult {
        if index < 0 || index as usize >= self.count.get() {
            return kResultFalse;
        }
        let (offset, point) = (*self.points.get())[index as usize];
        if !sample_offset.is_null() {
            *sample_offset = offset;
        }
        if !value.is_null() {
            *value = point;
        }
        kResultOk
    }

    unsafe fn addPoint(&self, sample_offset: i32, value: ParamValue, index: *mut i32) -> tresult {
        let position = self.push(sample_offset, value);
        if !index.is_null() {
            *index = position as i32;
        }
        kResultOk
    }
}

/// `IParameterChanges`: all parameter changes of one block. Every queue is
/// allocated up front; nothing is allocated while processing.
pub(crate) struct ParamChanges {
    queues: Vec<ComWrapper<ParamQueue>>,
    used: Cell<usize>,
}

impl ParamChanges {
    pub fn new() -> ComWrapper<Self> {
        ComWrapper::new(Self {
            queues: (0..MAX_CHANGED_PARAMS).map(|_| ParamQueue::new()).collect(),
            used: Cell::new(0),
        })
    }

    pub fn clear(&self) {
        self.used.set(0);
    }

    fn queue_for(&self, id: ParamID) -> Option<(usize, &ComWrapper<ParamQueue>)> {
        let used = self.used.get();
        if let Some(index) = self.queues[..used].iter().position(|q| q.id.get() == id) {
            return Some((index, &self.queues[index]));
        }
        let queue = self.queues.get(used)?;
        queue.id.set(id);
        queue.count.set(0);
        self.used.set(used + 1);
        Some((used, queue))
    }

    /// Record a change (host side). Dropped if the block is already full.
    pub fn add(&self, id: ParamID, offset: i32, value: f64) {
        if let Some((_, queue)) = self.queue_for(id) {
            queue.push(offset, value);
        }
    }

    /// The final value of every parameter that changed in this block.
    pub fn last_values(&self) -> impl Iterator<Item = (ParamID, f64)> + '_ {
        self.queues[..self.used.get()]
            .iter()
            .filter_map(|q| q.last().map(|v| (q.id.get(), v)))
    }
}

impl Class for ParamChanges {
    type Interfaces = (IParameterChanges,);
}

impl IParameterChangesTrait for ParamChanges {
    unsafe fn getParameterCount(&self) -> i32 {
        self.used.get() as i32
    }

    unsafe fn getParameterData(&self, index: i32) -> *mut IParamValueQueue {
        if index < 0 || index as usize >= self.used.get() {
            return std::ptr::null_mut();
        }
        self.queues[index as usize]
            .as_com_ref::<IParamValueQueue>()
            .map_or(std::ptr::null_mut(), |queue| queue.as_ptr())
    }

    unsafe fn addParameterData(
        &self,
        id: *const ParamID,
        index: *mut i32,
    ) -> *mut IParamValueQueue {
        if id.is_null() {
            return std::ptr::null_mut();
        }
        match self.queue_for(*id) {
            Some((position, queue)) => {
                if !index.is_null() {
                    *index = position as i32;
                }
                queue
                    .as_com_ref::<IParamValueQueue>()
                    .map_or(std::ptr::null_mut(), |queue| queue.as_ptr())
            }
            None => std::ptr::null_mut(),
        }
    }
}

/// `IEventList`: note events for one block.
pub(crate) struct EventList {
    events: UnsafeCell<Vec<Event>>,
}

impl EventList {
    pub fn new() -> ComWrapper<Self> {
        ComWrapper::new(Self {
            events: UnsafeCell::new(Vec::with_capacity(MAX_EVENTS)),
        })
    }

    pub fn clear(&self) {
        // SAFETY: single-threaded use, see `ParamQueue::push`.
        unsafe { (*self.events.get()).clear() };
    }

    pub fn push(&self, event: Event) {
        // SAFETY: as above; the capacity check keeps this allocation-free.
        let events = unsafe { &mut *self.events.get() };
        if events.len() < MAX_EVENTS {
            events.push(event);
        }
    }

    /// Look at every event in the list, in order (what a plugin added to
    /// its output events).
    pub fn for_each(&self, f: impl FnMut(&Event)) {
        // SAFETY: as above.
        unsafe { (*self.events.get()).iter().for_each(f) };
    }
}

impl Class for EventList {
    type Interfaces = (IEventList,);
}

impl IEventListTrait for EventList {
    unsafe fn getEventCount(&self) -> i32 {
        (*self.events.get()).len() as i32
    }

    unsafe fn getEvent(&self, index: i32, event: *mut Event) -> tresult {
        let events = &*self.events.get();
        match events.get(index as usize) {
            Some(stored) if index >= 0 && !event.is_null() => {
                *event = *stored;
                kResultOk
            }
            _ => kResultFalse,
        }
    }

    unsafe fn addEvent(&self, event: *mut Event) -> tresult {
        if event.is_null() {
            return kInvalidArgument;
        }
        self.push(*event);
        kResultOk
    }
}

// --- editor frame --------------------------------------------------------------

/// `IPlugFrame`: the plugin's view asks this to be resized.
pub(crate) struct PlugFrame {
    /// Size most recently requested by the view, until the host picks it up.
    pub requested: Cell<Option<(u32, u32)>>,
}

impl Class for PlugFrame {
    type Interfaces = (IPlugFrame,);
}

impl IPlugFrameTrait for PlugFrame {
    unsafe fn resizeView(&self, view: *mut IPlugView, new_size: *mut ViewRect) -> tresult {
        if new_size.is_null() {
            return kInvalidArgument;
        }
        let rect = *new_size;
        let width = (rect.right - rect.left).max(1) as u32;
        let height = (rect.bottom - rect.top).max(1) as u32;
        self.requested.set(Some((width, height)));
        // The host resizes its window on the next idle; tell the view its
        // new size right away, as the protocol requires.
        if let Some(view) = ComRef::from_raw(view) {
            view.onSize(new_size);
        }
        kResultOk
    }
}
