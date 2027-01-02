//! A small VST3 gain plugin that is compiled into tests, like the CLAP one in
//! [`test_plugin`](crate::plugin::test_plugin).
//!
//! It multiplies its input by the gain parameter and halves the right side. Its component and
//! its controller are separate and share nothing, as VST3 recommends: a parameter change that
//! the host only passes to the controller has no effect on the sound.
//!
//! Both of them can save their state: the component the gain, and the controller the mode, which
//! the component knows nothing about.
//!
//! There is an instrument as well, see [`instrument_slot`]. It is the same as that of the CLAP one:
//! the velocities of all keys that are down, times the gain. Its controller is the same as that of the
//! gain plugin.
//!
//! The editor behaves as if the user moved the gain to [`EDITOR_GAIN`] as soon as it opens.

use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_void};
use std::path::Path;
use std::ptr;
use std::sync::Arc;

use vst3::Steinberg::Vst::{
    BusDirection,
    BusDirections_::kInput,
    BusInfo, BusTypes_, Event,
    Event_::EventTypes_::{kNoteOffEvent, kNoteOnEvent},
    IAudioProcessor, IAudioProcessorTrait, IComponent, IComponentHandler, IComponentHandlerTrait,
    IComponentTrait, IEditController, IEditControllerTrait, IEventListTrait, IParamValueQueueTrait,
    IParameterChangesTrait, IoMode, MediaType,
    MediaTypes_::{kAudio, kEvent},
    ParamID, ParamValue, ParameterInfo,
    ParameterInfo_::ParameterFlags_,
    ProcessData, ProcessSetup, RoutingInfo,
    SpeakerArr::kStereo,
    SpeakerArrangement, String128, TChar, UnitID,
};
use vst3::Steinberg::{
    FIDString, FUnknown, IBStream, IBStreamTrait, IPlugFrame, IPlugFrameTrait, IPlugView,
    IPlugViewTrait, IPluginBaseTrait, IPluginFactory, IPluginFactory2, IPluginFactory2Trait,
    IPluginFactoryTrait, PClassInfo, PClassInfo2, PFactoryInfo, TBool, TUID, ViewRect, char16,
    int16, int32, kInvalidArgument, kNotImplemented, kResultFalse, kResultOk, tresult, uint32,
};
use vst3::{Class, ComPtr, ComRef, ComWrapper};

use super::Vst3Slot;
use super::module::descriptors;
use crate::plugin::test_delay::{EventLog, TestLine, set_last_log};
use crate::plugin::{PluginDescriptor, PluginProcessor, PluginSlot};

pub const GAIN_ID: u32 = 7;
/// Has the positions 0 to 3 and does nothing.
pub const MODE_ID: u32 = 8;
/// Read-only. The component outputs the gain that it applies.
pub const METER_ID: u32 = 9;
/// Named like the placeholders of plugins made with JUCE.
pub const MIDI_ID: u32 = 10;

/// What the editor sets the gain to when it opens.
pub const EDITOR_GAIN: f64 = 0.25;
/// The size of the editor when it opens. It then asks for another one.
pub const EDITOR_SIZE: (i32, i32) = (300, 200);
pub const EDITOR_NEW_SIZE: (i32, i32) = (340, 220);

const PLUGIN_CLASS: TUID = [1; 16];
/// The same, but with six channels.
const SURROUND_CLASS: TUID = [2; 16];
const CONTROLLER_CLASS: TUID = [3; 16];
const INSTRUMENT_CLASS: TUID = [4; 16];

thread_local! {
    /// The objects of the test plugin that exist on this thread.
    static OBJECTS: Cell<usize> = const { Cell::new(0) };
    /// See [`set_latency`].
    static LATENCY: Cell<u32> = const { Cell::new(0) };
}

/// Lets all plugins that run on this thread say that they have another latency, in samples. They delay their
/// sound by that from the next start on.
pub fn set_latency(samples: u32) {
    LATENCY.set(samples);
}

/// How many objects of the test plugin exist that were created on this thread.
pub fn object_count() -> usize {
    OBJECTS.get()
}

struct Counted;

impl Counted {
    fn new() -> Self {
        OBJECTS.set(OBJECTS.get() + 1);
        Self
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        OBJECTS.set(OBJECTS.get().wrapping_sub(1));
    }
}

pub fn factory() -> ComPtr<IPluginFactory> {
    ComWrapper::new(Factory)
        .to_com_ptr()
        .expect("the factory implements its interface")
}

/// The plugins of [`factory`]: the usable one, one with six channels, and the instrument.
pub(super) fn all_descriptors() -> Vec<PluginDescriptor> {
    descriptors(&factory(), Path::new("test"))
}

pub fn descriptor() -> PluginDescriptor {
    all_descriptors().remove(0)
}

/// A loaded test plugin.
pub fn slot(sample_rate: u32, max_block_size: usize) -> (PluginSlot, Box<PluginProcessor>) {
    Vst3Slot::from_factory(&factory(), &descriptor(), sample_rate, max_block_size)
        .map(PluginSlot::from_vst3)
        .expect("the test plugin starts")
}

pub fn instrument_descriptor() -> PluginDescriptor {
    all_descriptors().remove(2)
}

/// A loaded test instrument.
pub fn instrument_slot(
    sample_rate: u32,
    max_block_size: usize,
) -> (PluginSlot, Box<PluginProcessor>) {
    let descriptor = instrument_descriptor();
    Vst3Slot::from_factory(&factory(), &descriptor, sample_rate, max_block_size)
        .map(PluginSlot::from_vst3)
        .expect("the test instrument starts")
}

struct Factory;

impl Class for Factory {
    type Interfaces = (IPluginFactory2,);
}

fn copy_text(to: &mut [c_char], from: &str) {
    for (to, from) in to.iter_mut().zip(from.bytes().chain([0])) {
        *to = from as c_char;
    }
}

fn copy_wide(to: &mut String128, from: &str) {
    for (to, from) in to.iter_mut().zip(from.encode_utf16().chain([0])) {
        *to = from;
    }
}

// SAFETY of everything below: it is called by the host in this crate, which passes valid
// pointers.
impl IPluginFactoryTrait for Factory {
    unsafe fn getFactoryInfo(&self, info: *mut PFactoryInfo) -> tresult {
        copy_text(unsafe { &mut (*info).vendor }, "RustyStudio");
        kResultOk
    }

    unsafe fn countClasses(&self) -> int32 {
        4
    }

    unsafe fn getClassInfo(&self, index: int32, info: *mut PClassInfo) -> tresult {
        let (class, category, name) = match index {
            0 => (CONTROLLER_CLASS, "Component Controller Class", "Test Gain"),
            1 => (PLUGIN_CLASS, "Audio Module Class", "Test Gain"),
            2 => (SURROUND_CLASS, "Audio Module Class", "Test Surround"),
            _ => (INSTRUMENT_CLASS, "Audio Module Class", "Test Instrument"),
        };
        let info = unsafe { &mut *info };
        info.cid = class;
        info.cardinality = i32::MAX;
        copy_text(&mut info.category, category);
        copy_text(&mut info.name, name);
        kResultOk
    }

    unsafe fn createInstance(
        &self,
        class: FIDString,
        _: FIDString,
        object: *mut *mut c_void,
    ) -> tresult {
        let component = |channels, is_instrument| {
            let log = Arc::new(EventLog::default());
            set_last_log(&log);
            ComWrapper::new(Component {
                line: RefCell::new(TestLine::new(0)),
                log,
                channels,
                is_instrument,
                keys: Cell::new([0.0; 128]),
                gain: Cell::new(1.0),
                _counted: Counted::new(),
            })
            .to_com_ptr::<IComponent>()
            .map(|component| component.into_raw().cast())
        };
        let new = match unsafe { *class.cast::<TUID>() } {
            PLUGIN_CLASS => component(2, false),
            SURROUND_CLASS => component(6, false),
            INSTRUMENT_CLASS => component(2, true),
            CONTROLLER_CLASS => ComWrapper::new(Controller::new())
                .to_com_ptr::<IEditController>()
                .map(|controller| controller.into_raw().cast()),
            _ => None,
        };
        unsafe { *object = new.unwrap_or(ptr::null_mut()) };
        if new.is_some() {
            kResultOk
        } else {
            kInvalidArgument
        }
    }
}

impl IPluginFactory2Trait for Factory {
    /// Leaves out everything but the category, as if it were not known.
    unsafe fn getClassInfo2(&self, index: int32, info: *mut PClassInfo2) -> tresult {
        let categories = if index == 3 { "Instrument|Synth" } else { "Fx" };
        copy_text(unsafe { &mut (*info).subCategories }, categories);
        kResultOk
    }
}

unsafe fn write_value(stream: *mut IBStream, value: f64) -> tresult {
    let Some(stream) = (unsafe { ComRef::from_raw(stream) }) else {
        return kInvalidArgument;
    };
    let mut bytes = value.to_le_bytes();
    unsafe { stream.write(bytes.as_mut_ptr().cast(), 8, ptr::null_mut()) }
}

unsafe fn read_value(stream: *mut IBStream) -> Option<f64> {
    let (mut bytes, mut count) = ([0_u8; 8], 0);
    unsafe { ComRef::from_raw(stream)?.read(bytes.as_mut_ptr().cast(), 8, &mut count) };
    (count == 8).then(|| f64::from_le_bytes(bytes))
}

struct Component {
    channels: usize,
    is_instrument: bool,
    /// The velocity of each key that is down, or 0.
    keys: Cell<[f32; 128]>,
    gain: Cell<f64>,
    line: RefCell<TestLine>,
    log: Arc<EventLog>,
    _counted: Counted,
}

impl Class for Component {
    type Interfaces = (IComponent, IAudioProcessor);
}

impl IPluginBaseTrait for Component {
    unsafe fn initialize(&self, context: *mut FUnknown) -> tresult {
        if context.is_null() {
            kInvalidArgument
        } else {
            kResultOk
        }
    }

    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IComponentTrait for Component {
    unsafe fn getControllerClassId(&self, class: *mut TUID) -> tresult {
        unsafe { *class = CONTROLLER_CLASS };
        kResultOk
    }

    unsafe fn setIoMode(&self, _: IoMode) -> tresult {
        kNotImplemented
    }

    /// Has a side chain, like Guitar Rig 7.
    unsafe fn getBusCount(&self, media: MediaType, direction: BusDirection) -> int32 {
        match (media == kAudio as i32, direction == kInput as i32) {
            (true, true) if self.is_instrument => 0,
            (false, true) if self.is_instrument && media == kEvent as i32 => 1,
            (true, true) => 2,
            (true, false) => 1,
            _ => 0,
        }
    }

    unsafe fn getBusInfo(
        &self,
        _: MediaType,
        _: BusDirection,
        index: int32,
        bus: *mut BusInfo,
    ) -> tresult {
        let bus = unsafe { &mut *bus };
        bus.channelCount = self.channels as i32;
        bus.busType = if index == 0 {
            BusTypes_::kMain as i32
        } else {
            BusTypes_::kAux as i32
        };
        kResultOk
    }

    unsafe fn getRoutingInfo(&self, _: *mut RoutingInfo, _: *mut RoutingInfo) -> tresult {
        kNotImplemented
    }

    unsafe fn activateBus(&self, _: MediaType, _: BusDirection, _: int32, _: TBool) -> tresult {
        kResultOk
    }

    unsafe fn setActive(&self, active: TBool) -> tresult {
        if active != 0 {
            self.line.replace(TestLine::new(LATENCY.get()));
        }
        kResultOk
    }

    unsafe fn setState(&self, stream: *mut IBStream) -> tresult {
        let Some(gain) = (unsafe { read_value(stream) }) else {
            return kResultFalse;
        };
        self.gain.set(gain);
        kResultOk
    }

    unsafe fn getState(&self, stream: *mut IBStream) -> tresult {
        unsafe { write_value(stream, self.gain.get()) }
    }
}

impl Component {
    /// Applies all changes of the gain that are due with a frame, and returns how many there were up to then.
    /// The values between two of them are those of the earlier one.
    unsafe fn set_gain(&self, data: &ProcessData, frame: i32, mut done: i32) -> i32 {
        let Some(changes) = (unsafe { ComRef::from_raw(data.inputParameterChanges) }) else {
            return done;
        };
        for index in 0..unsafe { changes.getParameterCount() } {
            let queue = unsafe { ComRef::from_raw(changes.getParameterData(index)) };
            let Some(queue) = queue.filter(|queue| unsafe { queue.getParameterId() } == GAIN_ID)
            else {
                continue;
            };
            let (mut offset, mut value) = (0, 0.0);
            while unsafe { queue.getPoint(done, &mut offset, &mut value) } == kResultOk
                && offset <= frame
            {
                self.gain.set(value);
                self.log.add(offset as usize, GAIN_ID, value);
                done += 1;
            }
        }
        done
    }

    /// Plays the notes of an instrument to both channels of its output.
    unsafe fn play(&self, data: &ProcessData, output: *mut *mut f32) -> tresult {
        let Some(events) = (unsafe { ComRef::from_raw(data.inputEvents) }) else {
            return kInvalidArgument;
        };
        let mut keys = self.keys.get();
        let (mut next, count) = (0, unsafe { events.getEventCount() });
        let mut changes = 0;
        for frame in 0..data.numSamples {
            changes = unsafe { self.set_gain(data, frame, changes) };
            while next < count {
                let mut event: Event = unsafe { std::mem::zeroed() };
                unsafe { events.getEvent(next, &mut event) };
                if event.sampleOffset > frame {
                    break;
                }
                next += 1;
                let (pitch, velocity) = match event.r#type as i32 {
                    kind if kind == kNoteOnEvent as i32 => {
                        let note = unsafe { event.__field0.noteOn };
                        (note.pitch, note.velocity)
                    }
                    kind if kind == kNoteOffEvent as i32 => {
                        (unsafe { event.__field0.noteOff.pitch }, 0.0)
                    }
                    _ => return kInvalidArgument,
                };
                keys[pitch as usize] = velocity;
            }
            let sum = keys.iter().sum::<f32>() * self.gain.get() as f32;
            let [left, right] = self.line.borrow_mut().next([sum, sum / 2.0]);
            unsafe {
                *(*output).add(frame as usize) = left;
                *(*output.add(1)).add(frame as usize) = right;
            }
        }
        self.keys.set(keys);
        // There must not be any that are later than the block.
        if next == count {
            kResultOk
        } else {
            kResultFalse
        }
    }
}

impl IAudioProcessorTrait for Component {
    unsafe fn setBusArrangements(
        &self,
        _: *mut SpeakerArrangement,
        _: int32,
        _: *mut SpeakerArrangement,
        _: int32,
    ) -> tresult {
        kResultFalse
    }

    unsafe fn getBusArrangement(
        &self,
        _: BusDirection,
        _: int32,
        arrangement: *mut SpeakerArrangement,
    ) -> tresult {
        unsafe { *arrangement = kStereo };
        kResultOk
    }

    unsafe fn canProcessSampleSize(&self, _: int32) -> tresult {
        kResultOk
    }

    unsafe fn getLatencySamples(&self) -> uint32 {
        LATENCY.get()
    }

    unsafe fn setupProcessing(&self, _: *mut ProcessSetup) -> tresult {
        kResultOk
    }

    unsafe fn setProcessing(&self, _: TBool) -> tresult {
        kNotImplemented
    }

    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        unsafe {
            let data = &*data;
            let output = (*data.outputs).__field0.channelBuffers32;
            let result = if self.is_instrument {
                self.play(data, output)
            } else {
                let input = (*data.inputs).__field0.channelBuffers32;
                let mut changes = 0;
                for frame in 0..data.numSamples {
                    changes = self.set_gain(data, frame, changes);
                    let gain = self.gain.get() as f32;
                    let at = |channels: *mut *mut f32, channel: usize| {
                        (*channels.add(channel)).add(frame as usize)
                    };
                    let sides = [0, 1].map(|channel| *at(input, channel));
                    let sides = self.line.borrow_mut().next(sides);
                    *at(output, 0) = sides[0] * gain;
                    *at(output, 1) = sides[1] * (gain / 2.0);
                }
                kResultOk
            };
            self.log.end_block();
            if let Some(changes) = ComRef::from_raw(data.outputParameterChanges)
                && let Some(queue) =
                    ComRef::from_raw(changes.addParameterData(&METER_ID, ptr::null_mut()))
            {
                queue.addPoint(0, self.gain.get(), ptr::null_mut());
            }
            result
        }
    }

    unsafe fn getTailSamples(&self) -> uint32 {
        0
    }
}

struct Controller {
    values: RefCell<[f64; 4]>,
    handler: RefCell<Option<ComPtr<IComponentHandler>>>,
    _counted: Counted,
}

impl Controller {
    fn new() -> Self {
        Self {
            values: RefCell::new([1.0, 0.0, 0.0, 0.0]),
            handler: RefCell::new(None),
            _counted: Counted::new(),
        }
    }

    unsafe fn read_state(&self, stream: *mut IBStream, id: ParamID) -> tresult {
        match unsafe { read_value(stream) } {
            Some(value) => unsafe { self.setParamNormalized(id, value) },
            None => kResultFalse,
        }
    }
}

impl Class for Controller {
    type Interfaces = (IEditController,);
}

impl IPluginBaseTrait for Controller {
    unsafe fn initialize(&self, _: *mut FUnknown) -> tresult {
        kResultOk
    }

    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IEditControllerTrait for Controller {
    unsafe fn setComponentState(&self, stream: *mut IBStream) -> tresult {
        unsafe { self.read_state(stream, GAIN_ID) }
    }

    unsafe fn setState(&self, stream: *mut IBStream) -> tresult {
        unsafe { self.read_state(stream, MODE_ID) }
    }

    unsafe fn getState(&self, stream: *mut IBStream) -> tresult {
        unsafe { write_value(stream, self.getParamNormalized(MODE_ID)) }
    }

    unsafe fn getParameterCount(&self) -> int32 {
        4
    }

    unsafe fn getParameterInfo(&self, index: int32, info: *mut ParameterInfo) -> tresult {
        let (title, steps, flags, default) = match index {
            0 => ("Gain", 0, ParameterFlags_::kCanAutomate, 1.0),
            1 => ("Mode", 3, ParameterFlags_::kIsList, 0.0),
            2 => ("Meter", 0, ParameterFlags_::kIsReadOnly, 0.0),
            _ => ("MIDI CC 0|1", 0, ParameterFlags_::kNoFlags, 0.0),
        };
        *unsafe { &mut *info } = ParameterInfo {
            id: GAIN_ID + index as u32,
            title: [0; 128],
            shortTitle: [0; 128],
            units: [0; 128],
            stepCount: steps,
            defaultNormalizedValue: default,
            unitId: 0 as UnitID,
            flags,
        };
        copy_wide(unsafe { &mut (*info).title }, title);
        kResultOk
    }

    unsafe fn getParamStringByValue(
        &self,
        _: ParamID,
        _: ParamValue,
        _: *mut String128,
    ) -> tresult {
        kNotImplemented
    }

    unsafe fn getParamValueByString(
        &self,
        _: ParamID,
        _: *mut TChar,
        _: *mut ParamValue,
    ) -> tresult {
        kNotImplemented
    }

    unsafe fn normalizedParamToPlain(&self, _: ParamID, value: ParamValue) -> ParamValue {
        value
    }

    unsafe fn plainParamToNormalized(&self, _: ParamID, value: ParamValue) -> ParamValue {
        value
    }

    unsafe fn getParamNormalized(&self, id: ParamID) -> ParamValue {
        self.values.borrow()[(id - GAIN_ID) as usize]
    }

    unsafe fn setParamNormalized(&self, id: ParamID, value: ParamValue) -> tresult {
        self.values.borrow_mut()[(id - GAIN_ID) as usize] = value;
        kResultOk
    }

    unsafe fn setComponentHandler(&self, handler: *mut IComponentHandler) -> tresult {
        let handler = unsafe { ComRef::from_raw(handler) };
        self.handler
            .replace(handler.map(|handler| handler.to_com_ptr()));
        kResultOk
    }

    unsafe fn createView(&self, _: FIDString) -> *mut IPlugView {
        let view = ComWrapper::new(View {
            this: Cell::new(ptr::null_mut()),
            handler: self.handler.borrow().clone(),
            frame: RefCell::new(None),
            size: Cell::new(EDITOR_SIZE),
            _counted: Counted::new(),
        });
        let pointer = view
            .to_com_ptr::<IPlugView>()
            .map_or(ptr::null_mut(), ComPtr::into_raw);
        view.this.set(pointer);
        pointer
    }
}

struct View {
    /// Itself, as the host sees it.
    this: Cell<*mut IPlugView>,
    handler: Option<ComPtr<IComponentHandler>>,
    frame: RefCell<Option<ComPtr<IPlugFrame>>>,
    size: Cell<(i32, i32)>,
    _counted: Counted,
}

impl Class for View {
    type Interfaces = (IPlugView,);
}

fn rect((width, height): (i32, i32)) -> ViewRect {
    ViewRect {
        left: 0,
        top: 0,
        right: width,
        bottom: height,
    }
}

impl IPlugViewTrait for View {
    unsafe fn isPlatformTypeSupported(&self, _: FIDString) -> tresult {
        kResultOk
    }

    unsafe fn attached(&self, parent: *mut c_void, _: FIDString) -> tresult {
        let Some(handler) = self.handler.as_ref().filter(|_| !parent.is_null()) else {
            return kInvalidArgument;
        };
        unsafe {
            handler.beginEdit(GAIN_ID);
            handler.performEdit(GAIN_ID, EDITOR_GAIN);
            handler.endEdit(GAIN_ID);
        }
        // Not borrowed during the call, which leads back to `onSize`.
        let frame = self.frame.borrow().clone();
        if let Some(frame) = frame {
            unsafe { frame.resizeView(self.this.get(), &mut rect(EDITOR_NEW_SIZE)) };
        }
        kResultOk
    }

    unsafe fn removed(&self) -> tresult {
        kResultOk
    }

    unsafe fn onWheel(&self, _: f32) -> tresult {
        kResultFalse
    }

    unsafe fn onKeyDown(&self, _: char16, _: int16, _: int16) -> tresult {
        kResultFalse
    }

    unsafe fn onKeyUp(&self, _: char16, _: int16, _: int16) -> tresult {
        kResultFalse
    }

    unsafe fn getSize(&self, size: *mut ViewRect) -> tresult {
        unsafe { *size = rect(self.size.get()) };
        kResultOk
    }

    unsafe fn onSize(&self, size: *mut ViewRect) -> tresult {
        let size = unsafe { &*size };
        self.size
            .set((size.right - size.left, size.bottom - size.top));
        kResultOk
    }

    unsafe fn onFocus(&self, _: TBool) -> tresult {
        kResultOk
    }

    unsafe fn setFrame(&self, frame: *mut IPlugFrame) -> tresult {
        let frame = unsafe { ComRef::from_raw(frame) };
        self.frame.replace(frame.map(|frame| frame.to_com_ptr()));
        kResultOk
    }

    unsafe fn canResize(&self) -> tresult {
        kResultFalse
    }

    unsafe fn checkSizeConstraint(&self, _: *mut ViewRect) -> tresult {
        kResultOk
    }
}
