//! The COM objects that a VST3 plugin gets from us.

use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_void};
use std::ptr;
use std::rc::Rc;
use std::slice;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use vst3::Steinberg::Vst::RestartFlags_::{
    kLatencyChanged, kParamIDMappingChanged, kParamTitlesChanged, kParamValuesChanged,
};
use vst3::Steinberg::Vst::{
    Event,
    Event_::EventTypes_::{kNoteOffEvent, kNoteOnEvent},
    Event__type0, IAttributeList,
    IAttributeList_::AttrID,
    IAttributeListTrait, IComponentHandler, IComponentHandlerTrait, IEventList, IEventListTrait,
    IHostApplication, IHostApplicationTrait, IMessage, IMessageTrait, IParamValueQueue,
    IParamValueQueueTrait, IParameterChanges, IParameterChangesTrait, NoteOffEvent, NoteOnEvent,
    ParamID, ParamValue, String128, TChar,
};
use vst3::Steinberg::{
    FIDString, IBStream, IBStream_::IStreamSeekMode_, IBStreamTrait, IPlugFrame, IPlugFrameTrait,
    IPlugView, IPlugViewTrait, TUID, ViewRect, int32, int64, kInvalidArgument, kNoInterface,
    kResultFalse, kResultOk, tresult, uint32,
};
use vst3::{Class, ComPtr, ComRef, ComWrapper, Interface};

use super::super::editor_window::EditorWindow;
use super::super::notes::{NoteChange, NoteEvent};

/// A new value for a parameter, from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ParamChange {
    pub id: ParamID,
    pub value: ParamValue,
    /// See [`PluginSlot::glide_param`](crate::plugin::PluginSlot::glide_param).
    pub glides: bool,
}

impl ParamChange {
    pub fn new(id: ParamID, value: ParamValue) -> Self {
        Self {
            id,
            value,
            glides: false,
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Represents RustyStudio to a plugin: its application context and the handler for what the
/// plugin's editor does.
pub(super) struct Host {
    /// Leads to the audio thread. Both `Vst3Slot::set_param` and the plugin's editor send
    /// through it. The audio thread only has the other end, so the lock does not concern it.
    changes: Mutex<rtrb::Producer<ParamChange>>,
    edited: AtomicBool,
    restart_flags: AtomicI32,
}

/// The `restartComponent` flags that are acted upon.
pub(super) const TITLES_CHANGED: i32 = kParamTitlesChanged as i32 | kParamIDMappingChanged as i32;
pub(super) const VALUES_CHANGED: i32 = kParamValuesChanged as i32;
/// The new one is asked for at once, as most hosts do, and without a restart.
pub(super) const LATENCY_CHANGED: i32 = kLatencyChanged as i32;

impl Host {
    /// Until [`set_queue`](Self::set_queue), changes are refused.
    pub fn new() -> ComWrapper<Self> {
        ComWrapper::new(Self {
            changes: Mutex::new(rtrb::RingBuffer::new(0).0),
            edited: AtomicBool::new(false),
            restart_flags: AtomicI32::new(0),
        })
    }

    pub fn set_queue(&self, changes: rtrb::Producer<ParamChange>) {
        *lock(&self.changes) = changes;
    }

    /// Sends a change to the audio thread. Returns whether there was room for it.
    pub fn send(&self, change: ParamChange) -> bool {
        lock(&self.changes).push(change).is_ok()
    }

    /// Whether the user has changed a parameter in the editor since the last call.
    pub fn take_edited(&self) -> bool {
        self.edited.swap(false, Ordering::AcqRel)
    }

    pub fn take_restart_flags(&self) -> i32 {
        self.restart_flags.swap(0, Ordering::AcqRel)
    }
}

impl Class for Host {
    type Interfaces = (IHostApplication, IComponentHandler);
}

impl IHostApplicationTrait for Host {
    unsafe fn getName(&self, name: *mut String128) -> tresult {
        // SAFETY: The plugin passes a valid pointer or null, here and below.
        let Some(name) = (unsafe { name.as_mut() }) else {
            return kInvalidArgument;
        };
        name.fill(0);
        for (to, from) in name.iter_mut().zip("RustyStudio".encode_utf16()) {
            *to = from;
        }
        kResultOk
    }

    /// Plugins ask for messages to send between their two halves.
    unsafe fn createInstance(
        &self,
        class: *mut TUID,
        _: *mut TUID,
        object: *mut *mut c_void,
    ) -> tresult {
        if class.is_null() || object.is_null() {
            return kInvalidArgument;
        }
        let class = unsafe { *class };
        let new: *mut c_void = if is_interface::<IMessage>(&class) {
            into_raw::<_, IMessage>(ComWrapper::new(Message::default()))
        } else if is_interface::<IAttributeList>(&class) {
            into_raw::<_, IAttributeList>(ComWrapper::new(Attributes::default()))
        } else {
            ptr::null_mut()
        };
        unsafe { *object = new };
        if new.is_null() {
            kNoInterface
        } else {
            kResultOk
        }
    }
}

fn is_interface<I: Interface>(id: &TUID) -> bool {
    id.iter().zip(I::IID).all(|(a, b)| *a as u8 == b as u8)
}

/// Gives a new object to the plugin.
fn into_raw<C: Class, I: Interface>(object: ComWrapper<C>) -> *mut c_void {
    object
        .to_com_ptr::<I>()
        .map_or(ptr::null_mut(), |object| object.into_raw().cast())
}

impl IComponentHandlerTrait for Host {
    unsafe fn beginEdit(&self, _: ParamID) -> tresult {
        kResultOk
    }

    /// The user is changing a parameter in the plugin's own editor. The editor belongs to the
    /// plugin's control half, so it is up to us to tell the audio half.
    unsafe fn performEdit(&self, id: ParamID, value: ParamValue) -> tresult {
        // Not `lock`: a plugin that wrongly calls this while processing must not be able to
        // make the audio thread wait.
        let sent = match self.changes.try_lock() {
            Ok(mut changes) => changes.push(ParamChange::new(id, value)).is_ok(),
            Err(_) => false,
        };
        self.edited.store(true, Ordering::Release);
        if sent { kResultOk } else { kResultFalse }
    }

    unsafe fn endEdit(&self, _: ParamID) -> tresult {
        kResultOk
    }

    unsafe fn restartComponent(&self, flags: int32) -> tresult {
        self.restart_flags.fetch_or(flags, Ordering::AcqRel);
        // The others are about ports and more that is not supported yet.
        if flags & !(TITLES_CHANGED | VALUES_CHANGED | LATENCY_CHANGED) == 0 {
            kResultOk
        } else {
            kResultFalse
        }
    }
}

/// A message from one half of a plugin to the other.
#[derive(Default)]
struct Message {
    id: Mutex<CString>,
    attributes: AttributesPtr,
}

struct AttributesPtr(ComWrapper<Attributes>);

impl Default for AttributesPtr {
    fn default() -> Self {
        Self(ComWrapper::new(Attributes::default()))
    }
}

impl Class for Message {
    type Interfaces = (IMessage,);
}

impl IMessageTrait for Message {
    unsafe fn getMessageID(&self) -> FIDString {
        lock(&self.id).as_ptr()
    }

    unsafe fn setMessageID(&self, id: FIDString) {
        if !id.is_null() {
            *lock(&self.id) = unsafe { CStr::from_ptr(id) }.to_owned();
        }
    }

    unsafe fn getAttributes(&self) -> *mut IAttributeList {
        // Without a reference of its own, as the specification says.
        self.attributes
            .0
            .as_com_ref::<IAttributeList>()
            .map_or(ptr::null_mut(), |attributes| attributes.as_ptr())
    }
}

enum Attribute {
    Int(i64),
    Float(f64),
    /// Ends with a null.
    String(Vec<TChar>),
    Binary(Vec<u8>),
}

/// The contents of a [`Message`].
#[derive(Default)]
struct Attributes(Mutex<HashMap<CString, Attribute>>);

impl Attributes {
    unsafe fn set(&self, id: AttrID, value: Attribute) -> tresult {
        if id.is_null() {
            return kInvalidArgument;
        }
        let id = unsafe { CStr::from_ptr(id) }.to_owned();
        lock(&self.0).insert(id, value);
        kResultOk
    }

    /// Calls `read` with an attribute, which returns whether it had the right type.
    unsafe fn get(&self, id: AttrID, read: impl FnOnce(&Attribute) -> bool) -> tresult {
        if id.is_null() {
            return kInvalidArgument;
        }
        let attributes = lock(&self.0);
        match attributes.get(unsafe { CStr::from_ptr(id) }) {
            Some(attribute) if read(attribute) => kResultOk,
            _ => kResultFalse,
        }
    }
}

impl Class for Attributes {
    type Interfaces = (IAttributeList,);
}

// SAFETY of all methods: pointers from the plugin are valid for what the specification says
// they are used for, or null, which is checked.
impl IAttributeListTrait for Attributes {
    unsafe fn setInt(&self, id: AttrID, value: int64) -> tresult {
        unsafe { self.set(id, Attribute::Int(value)) }
    }

    unsafe fn getInt(&self, id: AttrID, value: *mut int64) -> tresult {
        unsafe {
            self.get(id, |attribute| match (attribute, value.as_mut()) {
                (Attribute::Int(from), Some(to)) => {
                    *to = *from;
                    true
                }
                _ => false,
            })
        }
    }

    unsafe fn setFloat(&self, id: AttrID, value: f64) -> tresult {
        unsafe { self.set(id, Attribute::Float(value)) }
    }

    unsafe fn getFloat(&self, id: AttrID, value: *mut f64) -> tresult {
        unsafe {
            self.get(id, |attribute| match (attribute, value.as_mut()) {
                (Attribute::Float(from), Some(to)) => {
                    *to = *from;
                    true
                }
                _ => false,
            })
        }
    }

    unsafe fn setString(&self, id: AttrID, string: *const TChar) -> tresult {
        if string.is_null() {
            return kInvalidArgument;
        }
        unsafe {
            let mut length = 0;
            while *string.add(length) != 0 {
                length += 1;
            }
            let string = slice::from_raw_parts(string, length + 1).to_vec();
            self.set(id, Attribute::String(string))
        }
    }

    unsafe fn getString(&self, id: AttrID, string: *mut TChar, size_in_bytes: uint32) -> tresult {
        let capacity = size_in_bytes as usize / size_of::<TChar>();
        if string.is_null() || capacity == 0 {
            return kInvalidArgument;
        }
        unsafe {
            self.get(id, |attribute| {
                let Attribute::String(from) = attribute else {
                    return false;
                };
                let to = slice::from_raw_parts_mut(string, from.len().min(capacity));
                for (to, from) in to.iter_mut().zip(from) {
                    *to = *from;
                }
                // Cut off what does not fit.
                if let Some(last) = to.last_mut() {
                    *last = 0;
                }
                true
            })
        }
    }

    unsafe fn setBinary(&self, id: AttrID, data: *const c_void, size: uint32) -> tresult {
        if data.is_null() {
            return kInvalidArgument;
        }
        unsafe {
            let data = slice::from_raw_parts(data.cast::<u8>(), size as usize).to_vec();
            self.set(id, Attribute::Binary(data))
        }
    }

    unsafe fn getBinary(&self, id: AttrID, data: *mut *const c_void, size: *mut uint32) -> tresult {
        unsafe {
            self.get(id, |attribute| {
                match (attribute, data.as_mut(), size.as_mut()) {
                    (Attribute::Binary(from), Some(data), Some(size)) => {
                        // Stays valid until the attribute is changed or the list is dropped.
                        *data = from.as_ptr().cast();
                        *size = from.len() as u32;
                        true
                    }
                    _ => false,
                }
            })
        }
    }
}

/// A plugin's saved state, in memory.
#[derive(Default)]
pub(super) struct Stream {
    data: Mutex<Vec<u8>>,
    position: Cell<usize>,
}

impl Class for Stream {
    type Interfaces = (IBStream,);
}

impl Stream {
    pub fn new(data: Vec<u8>) -> ComWrapper<Self> {
        ComWrapper::new(Self {
            data: Mutex::new(data),
            position: Cell::new(0),
        })
    }

    pub fn rewind(&self) {
        self.position.set(0);
    }

    /// Everything that was written.
    pub fn contents(&self) -> Vec<u8> {
        lock(&self.data).clone()
    }
}

// SAFETY of all methods: see `Attributes`.
impl IBStreamTrait for Stream {
    unsafe fn read(&self, buffer: *mut c_void, bytes: int32, read: *mut int32) -> tresult {
        let Ok(bytes) = usize::try_from(bytes) else {
            return kInvalidArgument;
        };
        if buffer.is_null() {
            return kInvalidArgument;
        }
        let data = lock(&self.data);
        let rest = data.get(self.position.get()..).unwrap_or_default();
        let count = bytes.min(rest.len());
        unsafe {
            ptr::copy_nonoverlapping(rest.as_ptr(), buffer.cast(), count);
            if let Some(read) = read.as_mut() {
                *read = count as i32;
            }
        }
        self.position.set(self.position.get() + count);
        kResultOk
    }

    unsafe fn write(&self, buffer: *mut c_void, bytes: int32, written: *mut int32) -> tresult {
        let Ok(count) = usize::try_from(bytes) else {
            return kInvalidArgument;
        };
        if buffer.is_null() {
            return kInvalidArgument;
        }
        let mut data = lock(&self.data);
        let start = self.position.get();
        let Some(end) = start.checked_add(count) else {
            return kInvalidArgument;
        };
        if data.len() < end {
            data.resize(end, 0);
        }
        let Some(to) = data.get_mut(start..end) else {
            return kInvalidArgument;
        };
        unsafe {
            ptr::copy_nonoverlapping(buffer.cast(), to.as_mut_ptr(), count);
            if let Some(written) = written.as_mut() {
                *written = bytes;
            }
        }
        self.position.set(end);
        kResultOk
    }

    unsafe fn seek(&self, offset: int64, mode: int32, result: *mut int64) -> tresult {
        let base = match mode {
            mode if mode == IStreamSeekMode_::kIBSeekSet as i32 => 0,
            mode if mode == IStreamSeekMode_::kIBSeekCur as i32 => self.position.get(),
            mode if mode == IStreamSeekMode_::kIBSeekEnd as i32 => lock(&self.data).len(),
            _ => return kInvalidArgument,
        };
        let position = (base as i64).checked_add(offset);
        let Some(position) = position.and_then(|position| usize::try_from(position).ok()) else {
            return kInvalidArgument;
        };
        self.position.set(position);
        unsafe { self.tell(result) };
        kResultOk
    }

    unsafe fn tell(&self, position: *mut int64) -> tresult {
        match unsafe { position.as_mut() } {
            Some(position) => {
                *position = self.position.get() as i64;
                kResultOk
            }
            None => kInvalidArgument,
        }
    }
}

/// Lets a plugin resize its editor.
pub(super) struct Frame(pub Rc<EditorWindow>);

impl Class for Frame {
    type Interfaces = (IPlugFrame,);
}

impl IPlugFrameTrait for Frame {
    unsafe fn resizeView(&self, view: *mut IPlugView, size: *mut ViewRect) -> tresult {
        // SAFETY: Valid or null, and the plugin keeps the view alive during the call.
        let (Some(view), Some(size)) = (unsafe { (ComRef::from_raw(view), size.as_mut()) }) else {
            return kInvalidArgument;
        };
        let (width, height) = dimensions(size);
        self.0.set_client_size(width, height);
        // Plugins wait for this before they use the new size.
        unsafe { view.onSize(size) }
    }
}

pub(super) fn dimensions(size: &ViewRect) -> (u32, u32) {
    let length = |from: i32, to: i32| u32::try_from(to.saturating_sub(from)).unwrap_or(0);
    (length(size.left, size.right), length(size.top, size.bottom))
}

/// A queue, and itself in the form that the plugin gets.
type QueueAndPointer = (ComWrapper<ParamQueue>, ComPtr<IParamValueQueue>);

/// The parameter changes of one block, in either direction. Holds a queue for each parameter that changes,
/// whose points have the frames of the block that they are for.
///
/// Used on the audio thread, so everything is allocated in advance and nothing is locked.
/// The plugin must not keep any of these objects after processing the block.
pub(super) struct ParamChanges {
    queues: Vec<QueueAndPointer>,
    used: Cell<usize>,
}

impl ParamChanges {
    /// Has room for so many parameters, and so many `points` for each of them.
    pub fn with_capacity(capacity: usize, points: usize) -> ComWrapper<Self> {
        let queues = (0..capacity)
            .filter_map(|_| {
                let queue = ComWrapper::new(ParamQueue::with_capacity(points));
                let pointer = queue.to_com_ptr()?;
                Some((queue, pointer))
            })
            .collect();
        ComWrapper::new(Self {
            queues,
            used: Cell::new(0),
        })
    }

    pub fn clear(&self) {
        self.used.set(0);
    }

    /// Adds a change at a frame. It must not be before those that the parameter has already.
    pub fn add(&self, id: ParamID, offset: usize, value: ParamValue) {
        if let Some((_, (queue, _))) = self.queue(id) {
            queue.add(offset as i32, value);
        }
    }

    /// The last value of each parameter.
    pub fn last(&self) -> impl Iterator<Item = ParamChange> {
        self.queues
            .iter()
            .take(self.used.get())
            .filter_map(|(queue, _)| {
                let (_, value) = queue.last()?;
                Some(ParamChange::new(queue.id.get(), value))
            })
    }

    /// The parameter's queue and its index. Takes an unused one if it has none yet.
    fn queue(&self, id: ParamID) -> Option<(usize, &QueueAndPointer)> {
        let used = self.used.get();
        let known = |(queue, _): &QueueAndPointer| queue.id.get() == id;
        if let Some(index) = self.queues.iter().take(used).position(known) {
            return Some((index, self.queues.get(index)?));
        }
        let queue = self.queues.get(used)?;
        queue.0.id.set(id);
        queue.0.used.set(0);
        self.used.set(used + 1);
        Some((used, queue))
    }
}

impl Class for ParamChanges {
    type Interfaces = (IParameterChanges,);
}

impl IParameterChangesTrait for ParamChanges {
    unsafe fn getParameterCount(&self) -> int32 {
        self.used.get() as i32
    }

    unsafe fn getParameterData(&self, index: int32) -> *mut IParamValueQueue {
        usize::try_from(index)
            .ok()
            .filter(|index| *index < self.used.get())
            .and_then(|index| self.queues.get(index))
            .map_or(ptr::null_mut(), |(_, queue)| queue.as_ptr())
    }

    unsafe fn addParameterData(
        &self,
        id: *const ParamID,
        index: *mut int32,
    ) -> *mut IParamValueQueue {
        // SAFETY: Valid or null, here and below.
        let queue = unsafe { id.as_ref() }.and_then(|id| self.queue(*id));
        let Some((queue_index, (_, queue))) = queue else {
            return ptr::null_mut();
        };
        if let Some(index) = unsafe { index.as_mut() } {
            *index = queue_index as i32;
        }
        queue.as_ptr()
    }
}

/// The changes of a parameter in [`ParamChanges`].
pub(super) struct ParamQueue {
    id: Cell<ParamID>,
    /// The frames and the values, in the order of the frames.
    points: Vec<Cell<(i32, ParamValue)>>,
    used: Cell<usize>,
}

impl ParamQueue {
    fn with_capacity(points: usize) -> Self {
        Self {
            id: Cell::default(),
            points: vec![Cell::default(); points],
            used: Cell::default(),
        }
    }

    /// Without room, it takes the place of the last one, because that is what the parameter has in the end.
    /// Returns its index.
    fn add(&self, offset: i32, value: ParamValue) -> usize {
        let index = self.used.get().min(self.points.len().saturating_sub(1));
        if let Some(point) = self.points.get(index) {
            point.set((offset, value));
            self.used.set(index + 1);
        }
        index
    }

    fn point(&self, index: usize) -> Option<(i32, ParamValue)> {
        let point = self.points.get(index).filter(|_| index < self.used.get())?;
        Some(point.get())
    }

    fn last(&self) -> Option<(i32, ParamValue)> {
        self.point(self.used.get().checked_sub(1)?)
    }
}

impl Class for ParamQueue {
    type Interfaces = (IParamValueQueue,);
}

impl IParamValueQueueTrait for ParamQueue {
    unsafe fn getParameterId(&self) -> ParamID {
        self.id.get()
    }

    unsafe fn getPointCount(&self) -> int32 {
        self.used.get() as i32
    }

    unsafe fn getPoint(
        &self,
        index: int32,
        sample_offset: *mut int32,
        value: *mut ParamValue,
    ) -> tresult {
        let point = usize::try_from(index).ok();
        let point = point.and_then(|index| self.point(index));
        // SAFETY: Valid or null.
        match (point, unsafe { (sample_offset.as_mut(), value.as_mut()) }) {
            (Some((from, new)), (Some(sample_offset), Some(value))) => {
                (*sample_offset, *value) = (from, new);
                kResultOk
            }
            _ => kInvalidArgument,
        }
    }

    unsafe fn addPoint(&self, offset: int32, value: ParamValue, index: *mut int32) -> tresult {
        let place = self.add(offset, value);
        // SAFETY: Valid or null.
        if let Some(index) = unsafe { index.as_mut() } {
            *index = place as i32;
        }
        kResultOk
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn param_changes_keep_the_last_value_of_each_parameter() {
        let changes = ParamChanges::with_capacity(2, 3);
        changes.add(5, 0, 0.1);
        changes.add(6, 32, 0.2);
        changes.add(5, 32, 0.3);
        // There is no room for this one.
        changes.add(7, 0, 0.4);
        let expected = [ParamChange::new(5, 0.3), ParamChange::new(6, 0.2)];
        assert_eq!(changes.last().collect::<Vec<_>>(), expected);
        // All of them, with their frames.
        let points = |index| unsafe {
            let queue = ComRef::from_raw(changes.getParameterData(index)).unwrap();
            let read = |point| {
                let (mut offset, mut value) = (-1, -1.0);
                assert_eq!(queue.getPoint(point, &mut offset, &mut value), kResultOk);
                (offset, value)
            };
            let count = queue.getPointCount();
            assert_ne!(queue.getPoint(count, &mut 0, &mut 0.0), kResultOk);
            assert_ne!(queue.getPoint(-1, &mut 0, &mut 0.0), kResultOk);
            (0..count).map(read).collect::<Vec<_>>()
        };
        assert_eq!(points(0), [(0, 0.1), (32, 0.3)]);
        assert_eq!(points(1), [(32, 0.2)]);
        // If there are too many, the last one is the one that counts.
        changes.add(5, 64, 0.5);
        changes.add(5, 96, 0.6);
        assert_eq!(points(0), [(0, 0.1), (32, 0.3), (96, 0.6)]);
        assert_eq!(unsafe { changes.getParameterCount() }, 2);
        assert!(unsafe { changes.getParameterData(2) }.is_null());
        assert!(unsafe { changes.getParameterData(-1) }.is_null());

        changes.clear();
        changes.add(7, 0, 0.4);
        assert_eq!(changes.last().count(), 1);
        assert_eq!(points(0), [(0, 0.4)]);
    }

    #[test]
    fn plugins_can_add_param_changes() {
        let changes = ParamChanges::with_capacity(1, 1);
        let mut index = -1;
        unsafe {
            let queue = changes.addParameterData(&9, &mut index);
            let queue = ComRef::from_raw(queue).unwrap();
            assert_eq!((index, queue.getPointCount()), (0, 0));
            assert_eq!(changes.last().count(), 0);
            queue.addPoint(3, 0.5, ptr::null_mut());
            queue.addPoint(7, 0.75, &mut index);
            assert!(changes.addParameterData(&10, &mut index).is_null());
        }
        assert_eq!(index, 0);
        let expected = [ParamChange::new(9, 0.75)];
        assert_eq!(changes.last().collect::<Vec<_>>(), expected);
    }

    #[test]
    fn plugins_can_create_messages() {
        let host = Host::new();
        let mut class: TUID = [0; 16];
        for (to, from) in class.iter_mut().zip(IMessage::IID) {
            *to = from as _;
        }
        let mut object = ptr::null_mut();
        unsafe {
            let mut unused = class;
            let result = host.createInstance(&mut class, &mut unused, &mut object);
            assert_eq!(result, kResultOk);
            let message = ComPtr::from_raw(object.cast::<IMessage>()).unwrap();
            message.setMessageID(c"pitch".as_ptr());
            assert_eq!(CStr::from_ptr(message.getMessageID()), c"pitch");

            let attributes = ComRef::from_raw(message.getAttributes()).unwrap();
            let (mut int, mut float) = (0, 0.0);
            attributes.setInt(c"note".as_ptr(), 69);
            assert_eq!(attributes.getInt(c"note".as_ptr(), &mut int), kResultOk);
            assert_eq!(int, 69);
            // Another type, and nothing at all.
            let wrong = attributes.getFloat(c"note".as_ptr(), &mut float);
            let missing = attributes.getInt(c"other".as_ptr(), &mut int);
            assert_eq!((wrong, missing), (kResultFalse, kResultFalse));

            let text: Vec<TChar> = "abc\0".encode_utf16().collect();
            attributes.setString(c"text".as_ptr(), text.as_ptr());
            let mut short = [9; 3];
            attributes.getString(c"text".as_ptr(), short.as_mut_ptr(), 6);
            assert_eq!(short, [97, 98, 0]);
        }

        let mut unknown: TUID = [1; 16];
        let result = unsafe { host.createInstance(&mut unknown, &mut class, &mut object) };
        assert_eq!((result, object), (kNoInterface, ptr::null_mut()));
    }

    #[test]
    fn streams_return_what_was_written() {
        let stream = Stream::default();
        let mut buffer = [0_u8; 8];
        let (mut count, mut position) = (0, 0);
        unsafe {
            stream.write([1_u8, 2, 3].as_mut_ptr().cast(), 3, ptr::null_mut());
            stream.rewind();
            stream.read(buffer.as_mut_ptr().cast(), 8, &mut count);
            assert_eq!((count, buffer), (3, [1, 2, 3, 0, 0, 0, 0, 0]));
            let end = IStreamSeekMode_::kIBSeekEnd as i32;
            stream.seek(-1, end, &mut position);
            assert_eq!(position, 2);
            assert_eq!(stream.seek(-9, end, &mut position), kInvalidArgument);
        }
    }
}

/// The notes of one block, for an instrument.
///
/// Used on the audio thread like [`ParamChanges`], so everything is allocated in advance.
pub(super) struct Events {
    events: Vec<Cell<Event>>,
    used: Cell<usize>,
}

impl Events {
    pub fn with_capacity(capacity: usize) -> ComWrapper<Self> {
        // SAFETY: Made of integers and floats, and of pointers in some kinds of events, for all of which
        // zeros are valid.
        let empty: Event = unsafe { std::mem::zeroed() };
        ComWrapper::new(Self {
            events: vec![Cell::new(empty); capacity],
            used: Cell::new(0),
        })
    }

    /// Replaces everything by those of the `notes` that are in the `frames` from `start` on.
    pub fn set(&self, start: usize, frames: usize, notes: &[NoteEvent]) {
        let is_in_block = |note: &&NoteEvent| (start..start + frames).contains(&note.offset);
        let mut used = 0;
        for (event, note) in self.events.iter().zip(notes.iter().filter(is_in_block)) {
            event.set(to_event(note, note.offset - start));
            used += 1;
        }
        self.used.set(used);
    }
}

/// All notes are on the first bus and the first channel.
fn to_event(note: &NoteEvent, frame: usize) -> Event {
    let pitch = i16::from(note.pitch);
    let (kind, data) = match note.change {
        NoteChange::On { velocity } => (
            kNoteOnEvent,
            Event__type0 {
                noteOn: NoteOnEvent {
                    channel: 0,
                    pitch,
                    tuning: 0.0,
                    velocity,
                    // Not known yet.
                    length: 0,
                    noteId: note.id,
                },
            },
        ),
        NoteChange::Off => (
            kNoteOffEvent,
            Event__type0 {
                noteOff: NoteOffEvent {
                    channel: 0,
                    pitch,
                    velocity: 0.0,
                    noteId: note.id,
                    tuning: 0.0,
                },
            },
        ),
    };
    Event {
        busIndex: 0,
        sampleOffset: frame as i32,
        ppqPosition: 0.0,
        flags: 0,
        r#type: kind as u16,
        __field0: data,
    }
}

impl Class for Events {
    type Interfaces = (IEventList,);
}

impl IEventListTrait for Events {
    unsafe fn getEventCount(&self) -> int32 {
        self.used.get() as i32
    }

    unsafe fn getEvent(&self, index: int32, event: *mut Event) -> tresult {
        let index = usize::try_from(index).unwrap_or(usize::MAX);
        match self.events.iter().take(self.used.get()).nth(index) {
            Some(found) if !event.is_null() => {
                // SAFETY: The plugin passes a pointer to an event.
                unsafe { event.write(found.get()) };
                kResultOk
            }
            _ => kInvalidArgument,
        }
    }

    /// Plugins only read this one.
    unsafe fn addEvent(&self, _: *mut Event) -> tresult {
        kResultFalse
    }
}

#[cfg(test)]
mod note_tests {
    use super::*;

    #[test]
    fn notes_become_events_with_their_offsets() {
        let note = |offset, pitch, id, change| NoteEvent {
            offset,
            pitch,
            id,
            change,
        };
        let notes = [
            note(3, 60, 7, NoteChange::On { velocity: 0.5 }),
            note(100, 60, 7, NoteChange::Off),
            note(130, 64, 8, NoteChange::On { velocity: 1.0 }),
            note(200, 64, 8, NoteChange::Off),
        ];
        let events = Events::with_capacity(8);
        let read = |events: &Events| -> Vec<Event> {
            // SAFETY: All events are made of plain numbers here.
            unsafe {
                let read = |index| {
                    let mut event: Event = std::mem::zeroed();
                    assert_eq!(events.getEvent(index, &mut event), kResultOk);
                    event
                };
                (0..events.getEventCount()).map(read).collect()
            }
        };
        // In two parts, if the block is longer than the plugin likes.
        events.set(0, 128, &notes);
        let first = read(&events);
        events.set(128, 128, &notes);
        let second = read(&events);
        let about = |event: &Event| (event.sampleOffset, event.r#type as i32);
        let (on, off) = (kNoteOnEvent as i32, kNoteOffEvent as i32);
        assert_eq!(
            first.iter().map(about).collect::<Vec<_>>(),
            [(3, on), (100, off)]
        );
        assert_eq!(
            second.iter().map(about).collect::<Vec<_>>(),
            [(2, on), (72, off)]
        );
        // SAFETY: Their types are known.
        unsafe {
            let begin = first[0].__field0.noteOn;
            assert_eq!((begin.pitch, begin.velocity, begin.noteId), (60, 0.5, 7));
            let end = first[1].__field0.noteOff;
            assert_eq!((end.pitch, end.noteId, end.channel), (60, 7, 0));
            assert_ne!(events.getEvent(2, &mut std::mem::zeroed()), kResultOk);
            assert_ne!(events.getEvent(-1, &mut std::mem::zeroed()), kResultOk);
        }
        // No more than there is room for.
        let many = vec![notes[0]; 20];
        events.set(0, 128, &many);
        assert_eq!(read(&events).len(), 8);
    }
}
