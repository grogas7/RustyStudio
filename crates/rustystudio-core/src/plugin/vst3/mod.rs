//! A loaded VST3 plugin: [`Vst3Slot`] on the control thread and [`Vst3Processor`] on the
//! audio thread.
//!
//! A VST3 plugin has two halves itself, which often share no memory: the *component*
//! processes audio, and the *edit controller* knows the parameters and has the editor. The
//! host has to keep them in step:
//!
//! ```text
//! set_param ──▶ controller (so that the editor shows it)
//!     │
//!     ├──rtrb──▶ audio thread ──▶ component, with the next block
//!     │
//! performEdit ◀── controller (the user turned a knob in the editor)
//! ```
//!
//! In the other direction, values that the component outputs, such as levels, go through
//! another queue to the controller, which displays them.

// VST3's enums are `i32` on Windows, where these casts do nothing, and `u32` elsewhere.
#![allow(clippy::unnecessary_cast)]

mod host;
mod module;
#[cfg(feature = "test-plugin")]
pub mod test_plugin;

use std::mem::ManuallyDrop;
use std::path::Path;
use std::ptr;
use std::rc::Rc;

use vst3::Steinberg::Vst::{
    AudioBusBuffers, AudioBusBuffers__type0,
    BusDirections_::{kInput, kOutput},
    BusInfo,
    BusTypes_::kMain,
    IAudioProcessor, IAudioProcessorTrait, IComponent, IComponentHandler, IComponentTrait,
    IConnectionPoint, IConnectionPointTrait, IEditController, IEditControllerTrait, IEventList,
    IHostApplication, IParameterChanges,
    MediaTypes_::{kAudio, kEvent},
    ParameterInfo,
    ParameterInfo_::ParameterFlags_::{kIsHidden, kIsReadOnly},
    ProcessContext,
    ProcessContext_::StatesAndFlags_::kContTimeValid,
    ProcessData,
    ProcessModes_::kRealtime,
    ProcessSetup,
    SpeakerArr::kStereo,
    SpeakerArrangement,
    SymbolicSampleSizes_::kSample32,
    ViewType::kEditor,
};
use vst3::Steinberg::{
    FUnknown, IBStream, IPlugFrame, IPlugView, IPlugViewContentScaleSupport,
    IPlugViewContentScaleSupportTrait, IPlugViewTrait, IPluginBase, IPluginBaseTrait,
    IPluginFactory, IPluginFactory3, IPluginFactory3Trait, IPluginFactoryTrait, TUID, ViewRect,
    kPlatformTypeHWND, kResultOk,
};
use vst3::{ComPtr, ComWrapper, Interface};

use super::editor_window::EditorWindow;
use super::notes::{MAX_NOTE_EVENTS, NoteEvent};
use super::params::{
    MAX_BLOCK_EVENTS, MAX_CHANGES_PER_BLOCK, MAX_PARAM_EVENTS, PARAM_INTERVAL, ParamTable,
};
use super::{
    EditorState, ParamInfo, PluginDescriptor, PluginError, PluginInput, PluginStateData,
    is_instrument,
};
use crate::automation::MAX_AUTOMATION_LANES;
use crate::message::{ParamSnapshot, PluginName};
use host::{Events, Frame, Host, ParamChange, ParamChanges, Stream, dimensions};

pub(super) use module::exit_modules;

/// Parameter changes that can wait for the audio thread, at least. A plugin with many
/// parameters gets more room, because loading a preset in its editor may change them all.
const MIN_PARAM_QUEUE_CAPACITY: usize = 1024;

/// Values for the controller that can wait for the control thread. Any more are lost, which
/// is fine for the levels and the like that this is about.
const OUTPUT_QUEUE_CAPACITY: usize = 1024;

const NO_EDITOR: &str = "the plugin has no editor window";

/// The beginning of a saved state. The length of the component's part follows, as 4 bytes with
/// the lowest first, then that part, and then that of the controller.
const STATE_MARK: &[u8; 4] = b"TRV3";

/// A plugin instance, on the control thread. See [`PluginSlot`](super::PluginSlot).
pub struct Vst3Slot {
    /// Leaked if the processor is still out when the slot is dropped, because shutting down
    /// a plugin that is processing audio could crash it.
    instance: ManuallyDrop<Instance>,
    host: ComWrapper<Host>,
    /// Declared after the instance, but closed before it. See `drop`.
    editor: Option<Editor>,
    has_editor: bool,
    descriptor: PluginDescriptor,
    buses: Buses,
    params: Vec<Param>,
    sample_rate: u32,
    max_block_size: usize,
    /// Values that the plugin outputs, for its controller.
    outputs: rtrb::Consumer<ParamChange>,
    /// Whether the plugin is active, and so whether there is a processor.
    active: bool,
    /// See [`take_edited`](Self::take_edited).
    edited: bool,
}

impl Vst3Slot {
    /// See [`PluginSlot::new`](super::PluginSlot::new).
    pub fn new(
        descriptor: &PluginDescriptor,
        sample_rate: u32,
        max_block_size: usize,
    ) -> Result<(Self, Vst3Processor), PluginError> {
        let factory = load(&descriptor.path)?;
        Self::from_factory(&factory, descriptor, sample_rate, max_block_size)
    }

    /// Like [`new`](Self::new), for a plugin file that is already loaded.
    fn from_factory(
        factory: &ComPtr<IPluginFactory>,
        descriptor: &PluginDescriptor,
        sample_rate: u32,
        max_block_size: usize,
    ) -> Result<(Self, Vst3Processor), PluginError> {
        let host = Host::new();
        let instance = Instance::new(factory, descriptor, &host)?;
        // As it is in the file now, which may be another version than `descriptor` is about.
        let known = module::descriptors(factory, &descriptor.path).into_iter();
        let found = known.into_iter().find(|plugin| plugin.id == descriptor.id);
        let mut descriptor = found.unwrap_or_else(|| descriptor.clone());
        let buses = Buses::find(&instance, &mut descriptor)?;
        let params = read_params(&instance.controller);
        let mut slot = Self {
            instance: ManuallyDrop::new(instance),
            host,
            editor: None,
            has_editor: true,
            descriptor,
            buses,
            params,
            sample_rate,
            max_block_size: max_block_size.max(1),
            // Replaced by `activate`.
            outputs: rtrb::RingBuffer::new(0).1,
            active: false,
            edited: false,
        };
        let processor = slot.activate()?;
        Ok((slot, processor))
    }

    pub fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// The parameters that the user can change, with their current values.
    pub fn params(&mut self) -> Vec<ParamInfo> {
        let controller = &self.instance.controller;
        self.params
            .iter()
            .map(|param| {
                // SAFETY: A plain call on the thread that the controller belongs to. That
                // goes for all calls in this file outside `Vst3Processor`.
                let value = unsafe { controller.getParamNormalized(param.info.id) };
                ParamInfo {
                    current: param.steps.to_plain(value),
                    ..param.info.clone()
                }
            })
            .collect()
    }

    /// See [`PluginSlot::param_value`](super::PluginSlot::param_value).
    pub fn param_value(&self, param_id: u32) -> Option<f64> {
        let mut params = self.params.iter();
        let param = params.find(|param| param.info.id == param_id)?;
        let value = unsafe { self.instance.controller.getParamNormalized(param_id) };
        Some(param.steps.to_plain(value))
    }

    /// See [`PluginSlot::latency`](super::PluginSlot::latency). Every plugin says something, and
    /// zero can also mean that it does not know.
    pub fn latency(&self) -> u32 {
        unsafe { self.instance.processor.getLatencySamples() }
    }

    /// See [`PluginSlot::set_param`](super::PluginSlot::set_param).
    pub fn set_param(
        &mut self,
        param_id: u32,
        value: f64,
        glides: bool,
    ) -> Result<(), PluginError> {
        let param = self
            .params
            .iter()
            .find(|param| param.info.id == param_id)
            .ok_or(PluginError::UnknownParameter(param_id))?;
        let value = param
            .steps
            .to_normalized(value.max(param.info.min).min(param.info.max));
        let change = ParamChange {
            id: param_id,
            value,
            glides,
        };
        if !self.host.send(change) {
            return Err(PluginError::ParameterQueueFull);
        }
        // Does not reach the component. That is what the queue is for.
        unsafe { self.instance.controller.setParamNormalized(param_id, value) };
        Ok(())
    }

    /// See [`PluginSlot::update`](super::PluginSlot::update).
    pub fn update(&mut self) -> bool {
        // No more than there can be at once, in case the audio thread keeps adding some.
        for _ in 0..OUTPUT_QUEUE_CAPACITY {
            let Ok(ParamChange { id, value, .. }) = self.outputs.pop() else {
                break;
            };
            unsafe { self.instance.controller.setParamNormalized(id, value) };
        }
        let flags = self.host.take_restart_flags();
        if flags & host::TITLES_CHANGED != 0 {
            self.params = read_params(&self.instance.controller);
        }
        let param_edited = self.host.take_edited();
        let values_changed = flags & host::VALUES_CHANGED != 0;
        // The latter is how plugins report that a preset was loaded.
        self.edited |= (param_edited || values_changed) && self.editor.is_some();
        let editor_closed = self.update_editor();
        let others_changed = flags & (host::TITLES_CHANGED | host::LATENCY_CHANGED) != 0;
        param_edited || values_changed || others_changed || editor_closed
    }

    /// See [`PluginSlot::take_edited`](super::PluginSlot::take_edited).
    pub fn take_edited(&mut self) -> bool {
        std::mem::take(&mut self.edited)
    }

    /// What both halves of the plugin save, or `None` if the one that processes audio cannot.
    pub fn save_state(&mut self) -> Option<Vec<u8>> {
        let save = |write: &dyn Fn(*mut IBStream) -> i32| {
            let stream = Stream::new(Vec::new());
            let pointer = stream.as_com_ref::<IBStream>()?.as_ptr();
            (write(pointer) == kResultOk).then(|| stream.contents())
        };
        let Instance {
            component,
            controller,
            ..
        } = &*self.instance;
        let component = save(&|stream| unsafe { component.getState(stream) })?;
        // Has nothing to add in many plugins, and that is fine.
        let controller = save(&|stream| unsafe { controller.getState(stream) });
        let length = u32::try_from(component.len()).ok()?;
        let mut data = STATE_MARK.to_vec();
        data.extend(length.to_le_bytes());
        data.extend(component);
        data.extend(controller.unwrap_or_default());
        Some(data)
    }

    /// See [`PluginSlot::restore_state`](super::PluginSlot::restore_state).
    pub fn restore_state(
        &mut self,
        processor: Vst3Processor,
        state: &PluginStateData,
    ) -> Result<(Vst3Processor, Result<(), PluginError>), PluginError> {
        let failed = Err(PluginError::StateFailed);
        // The processor remembers the values of the parameters, so it is created again.
        self.deactivate(processor);
        let mut result = match state {
            PluginStateData::Native(data) if !self.load_state(data) => failed,
            _ => Ok(()),
        };
        self.params = read_params(&self.instance.controller);
        let processor = self.activate()?;
        if let PluginStateData::Params(values) = state {
            for (param_id, value) in values {
                // There is room for all of them. A plugin may not have some of them any more.
                result = result.and(self.set_param(*param_id, *value, false));
            }
        }
        // What it has just been told is nothing new.
        self.host.take_edited();
        self.host.take_restart_flags();
        Ok((processor, result.map_err(|_| PluginError::StateFailed)))
    }

    /// Gives both halves of the plugin their parts of a saved state. The controller also has to
    /// know that of the component, because it shows the parameters.
    fn load_state(&self, data: &[u8]) -> bool {
        let parts = || {
            let rest = data.strip_prefix(STATE_MARK)?;
            let (length, rest) = rest.split_first_chunk::<4>()?;
            rest.split_at_checked(u32::from_le_bytes(*length) as usize)
        };
        let Some((component_data, controller_data)) = parts() else {
            return false;
        };
        let Instance {
            component,
            controller,
            ..
        } = &*self.instance;
        let stream = Stream::new(component_data.to_vec());
        let Some(pointer) = stream.as_com_ref::<IBStream>() else {
            return false;
        };
        unsafe {
            if component.setState(pointer.as_ptr()) != kResultOk {
                return false;
            }
            stream.rewind();
            controller.setComponentState(pointer.as_ptr());
            let stream = Stream::new(controller_data.to_vec());
            if let Some(pointer) = stream.as_com_ref::<IBStream>()
                && !controller_data.is_empty()
            {
                controller.setState(pointer.as_ptr());
            }
        }
        true
    }

    pub fn editor_state(&self) -> EditorState {
        match (&self.editor, self.has_editor) {
            (Some(_), _) => EditorState::Open,
            // Only opening it shows whether there is one.
            (None, true) => EditorState::Closed,
            (None, false) => EditorState::Unavailable,
        }
    }

    /// Opens the plugin's editor in a window of its own.
    pub fn open_editor(&mut self) -> Result<(), PluginError> {
        if let Some(editor) = &self.editor {
            editor.window.focus();
            return Ok(());
        }
        let view = unsafe { ComPtr::from_raw(self.instance.controller.createView(kEditor)) };
        let Some(view) = view else {
            self.has_editor = false;
            return Err(PluginError::EditorFailed(NO_EDITOR.into()));
        };
        self.editor = Some(Editor::open(view, &self.descriptor.name)?);
        Ok(())
    }

    pub fn close_editor(&mut self) {
        self.editor = None;
    }

    /// Closes the editor if the user wants that, and otherwise passes on a new size of its
    /// window. Returns whether it was closed.
    fn update_editor(&mut self) -> bool {
        let Some(editor) = &self.editor else {
            return false;
        };
        if editor.window.close_requested() {
            self.close_editor();
            return true;
        }
        if let Some((width, height)) = editor.window.take_resize() {
            editor.resize(width, height);
        }
        false
    }

    /// Restarts the plugin at another sample rate. It keeps its parameter values.
    pub fn set_sample_rate(
        &mut self,
        mut processor: Vst3Processor,
        sample_rate: u32,
    ) -> Result<Vst3Processor, PluginError> {
        // While a parameter follows automation, only the processor knows the value that the user
        // has set.
        let manual = processor.params.manual_values();
        let mut pending: Vec<ParamChange> = manual
            .map(|(steps, id, value)| ParamChange::new(id, steps.to_normalized(value)))
            .collect();
        while let Ok(change) = processor.changes.pop() {
            pending.push(change);
        }
        self.deactivate(processor);
        self.sample_rate = sample_rate;
        let processor = self.activate()?;
        for change in pending {
            // There is room for all of them.
            self.host.send(change);
        }
        Ok(processor)
    }

    /// Closes the editor and shuts the plugin down.
    pub fn close(mut self, processor: Vst3Processor) {
        self.close_editor();
        self.deactivate(processor);
        // `drop` does the rest.
    }

    fn activate(&mut self) -> Result<Vst3Processor, PluginError> {
        let failed = |reason: &str| PluginError::ActivationFailed(reason.into());
        let max_samples = i32::try_from(self.max_block_size)
            .map_err(|_| failed("the block size is too large"))?;
        let mut setup = ProcessSetup {
            processMode: kRealtime as i32,
            symbolicSampleSize: kSample32 as i32,
            maxSamplesPerBlock: max_samples,
            sampleRate: f64::from(self.sample_rate),
        };
        let Instance {
            component,
            processor,
            ..
        } = &*self.instance;
        unsafe {
            if processor.setupProcessing(&mut setup) != kResultOk {
                return Err(failed("it does not support this sample rate or block size"));
            }
            // Only the main buses. Side chains and the like stay off.
            for direction in [kInput, kOutput] {
                component.activateBus(kAudio as i32, direction as i32, 0, 1);
            }
            if self.descriptor.is_instrument {
                component.activateBus(kEvent as i32, kInput as i32, 0, 1);
            }
            if component.setActive(1) != kResultOk {
                return Err(failed("it could not be activated"));
            }
            // Many plugins do not implement this, so the result says nothing.
            processor.setProcessing(1);
        }
        self.active = true;

        let capacity = MIN_PARAM_QUEUE_CAPACITY.max(self.params.len() * 2) + MAX_AUTOMATION_LANES;
        let (changes, change_receiver) = rtrb::RingBuffer::new(capacity);
        self.host.set_queue(changes);
        let (output_sender, outputs) = rtrb::RingBuffer::new(OUTPUT_QUEUE_CAPACITY);
        self.outputs = outputs;

        let params = self.params().into_iter();
        let params = params.zip(self.params.iter().map(|param| param.steps));
        let params = ParamTable::new(params);
        Ok(Vst3Processor {
            processor: self.instance.processor.clone(),
            name: PluginName::new(&self.descriptor.name),
            max_block_size: self.max_block_size,
            sample_rate: f64::from(self.sample_rate),
            input: BusBuffers::new(&self.buses.inputs, self.max_block_size),
            output: BusBuffers::new(&self.buses.outputs, self.max_block_size),
            changes: change_receiver,
            changes_in: ParamChanges::with_capacity(
                MAX_BLOCK_EVENTS - MAX_PARAM_EVENTS,
                // One more, because a block may be a part of a longer one that begins between two.
                self.max_block_size.div_ceil(PARAM_INTERVAL) + 1,
            ),
            // Only the last values matter.
            changes_out: ParamChanges::with_capacity(MAX_CHANGES_PER_BLOCK, 1),
            events: (self.descriptor.is_instrument).then(|| Events::with_capacity(MAX_NOTE_EVENTS)),
            outputs: output_sender,
            params,
            steady_time: 0,
        })
    }

    /// Takes the processor back and stops the plugin.
    fn deactivate(&mut self, processor: Vst3Processor) {
        drop(processor);
        unsafe {
            self.instance.processor.setProcessing(0);
            self.instance.component.setActive(0);
        }
        self.active = false;
    }
}

impl Drop for Vst3Slot {
    fn drop(&mut self) {
        self.close_editor();
        if !self.active {
            // SAFETY: Not used again: this is the end of the slot.
            unsafe { ManuallyDrop::drop(&mut self.instance) };
        }
    }
}

/// Loads a plugin file and lets it know who we are.
fn load(path: &Path) -> Result<ComPtr<IPluginFactory>, PluginError> {
    initialize_com();
    module::load_factory(path)
}

/// Many plugins expect the host to have done this on its main thread, for drag and drop and
/// for web views in their editors.
fn initialize_com() {
    #[cfg(windows)]
    {
        thread_local! {
            static INITIALIZED: () = {
                // SAFETY: The argument is reserved. The call only fails if the thread is
                // already set up differently, in which case that has to do. It is undone
                // when the thread ends, which is when the program does.
                unsafe { windows_sys::Win32::System::Ole::OleInitialize(ptr::null()) };
            };
        }
        INITIALIZED.with(|()| {});
    }
}

/// A plugin, and whether its inputs and outputs are supported.
type Inspected = (PluginDescriptor, Result<(), PluginError>);

/// Looks at the plugins in a file. Has to create an instance of each to find out whether it
/// is supported.
pub(super) fn inspect(path: &Path) -> Result<Vec<Inspected>, PluginError> {
    let factory = load(path)?;
    Ok(module::descriptors(&factory, path)
        .into_iter()
        .map(|mut descriptor| {
            let supported = Instance::new(&factory, &descriptor, &Host::new())
                .and_then(|instance| Buses::find(&instance, &mut descriptor));
            (descriptor, supported.map(|_| ()))
        })
        .collect())
}

/// The COM objects of a plugin. Shuts them down when dropped.
struct Instance {
    /// Connected so that they can exchange messages.
    connection: Option<(ComPtr<IConnectionPoint>, ComPtr<IConnectionPoint>)>,
    controller: ComPtr<IEditController>,
    processor: ComPtr<IAudioProcessor>,
    component: ComPtr<IComponent>,
    /// `None` if the controller is the same object as the component. Dropped first, as the
    /// counterpart of having been initialized last.
    _controller_guard: Option<Initialized>,
    _component_guard: Initialized,
}

/// Something that has to be terminated in the end.
struct Initialized(ComPtr<IPluginBase>);

impl Initialized {
    fn new<I: Interface>(object: &ComPtr<I>, host: &ComWrapper<Host>) -> Result<Self, PluginError> {
        let failed = || PluginError::LoadFailed("the plugin refused to start".into());
        let base = object.cast::<IPluginBase>().ok_or_else(failed)?;
        let context = host.as_com_ref::<IHostApplication>().ok_or_else(failed)?;
        // SAFETY: `Host` outlives the plugin, which also takes a reference of its own.
        if unsafe { base.initialize(context.as_ptr().cast::<FUnknown>()) } != kResultOk {
            return Err(failed());
        }
        Ok(Self(base))
    }
}

impl Drop for Initialized {
    fn drop(&mut self) {
        unsafe { self.0.terminate() };
    }
}

impl Instance {
    fn new(
        factory: &ComPtr<IPluginFactory>,
        descriptor: &PluginDescriptor,
        host: &ComWrapper<Host>,
    ) -> Result<Self, PluginError> {
        let failed = |reason: &str| PluginError::LoadFailed(reason.into());
        let known = module::descriptors(factory, &descriptor.path);
        let id = module::parse_id(&descriptor.id)
            .filter(|_| known.iter().any(|plugin| plugin.id == descriptor.id))
            .ok_or_else(|| PluginError::NotFound(descriptor.id.clone()))?;

        if let Some(factory) = factory.cast::<IPluginFactory3>()
            && let Some(context) = host.as_com_ref::<IHostApplication>()
        {
            unsafe { factory.setHostContext(context.as_ptr().cast()) };
        }
        let component: ComPtr<IComponent> =
            create(factory, &id).ok_or_else(|| failed("it could not be created"))?;
        let component_guard = Initialized::new(&component, host)?;
        let processor = component
            .cast::<IAudioProcessor>()
            .ok_or_else(|| failed("it does not process audio"))?;

        // The controller is either part of the same object or a class of its own.
        let (controller, controller_guard) = match component.cast::<IEditController>() {
            Some(controller) => (controller, None),
            None => {
                let mut id: TUID = [0; 16];
                unsafe { component.getControllerClassId(&mut id) };
                let controller: ComPtr<IEditController> =
                    create(factory, &id).ok_or_else(|| failed("it has no controller"))?;
                let guard = Initialized::new(&controller, host)?;
                (controller, Some(guard))
            }
        };
        let connection = controller_guard.as_ref().and_then(|_| {
            Some((
                component.cast::<IConnectionPoint>()?,
                controller.cast::<IConnectionPoint>()?,
            ))
        });
        let instance = Self {
            connection,
            controller,
            processor,
            component,
            _controller_guard: controller_guard,
            _component_guard: component_guard,
        };
        instance.connect(host);
        Ok(instance)
    }

    fn connect(&self, host: &ComWrapper<Host>) {
        let handler = host.as_com_ref::<IComponentHandler>();
        unsafe {
            self.controller
                .setComponentHandler(handler.map_or(ptr::null_mut(), |handler| handler.as_ptr()));
            if let Some((component, controller)) = &self.connection {
                component.connect(controller.as_ptr());
                controller.connect(component.as_ptr());
            }
            // Shows the controller which values the component has started with.
            let stream = Stream::new(Vec::new());
            if self._controller_guard.is_some()
                && let Some(pointer) = stream.as_com_ref::<IBStream>()
                && self.component.getState(pointer.as_ptr()) == kResultOk
            {
                stream.rewind();
                self.controller.setComponentState(pointer.as_ptr());
            }
        }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        unsafe {
            self.controller.setComponentHandler(ptr::null_mut());
            if let Some((component, controller)) = &self.connection {
                component.disconnect(controller.as_ptr());
                controller.disconnect(component.as_ptr());
            }
        }
    }
}

/// Creates an object of a class.
fn create<I: Interface>(factory: &ComPtr<IPluginFactory>, class: &TUID) -> Option<ComPtr<I>> {
    let mut object = ptr::null_mut();
    // SAFETY: Both IDs are 16 bytes long. The factory returns an object of the type that was
    // asked for, which the caller then owns.
    unsafe {
        let result = factory.createInstance(class.as_ptr(), I::IID.as_ptr().cast(), &mut object);
        if result != kResultOk {
            return None;
        }
        ComPtr::from_raw(object.cast())
    }
}

/// The channels of every input and output bus. The first ones are the main buses, with 1 or
/// 2 channels. Any others, such as side chains, are not used, but the plugin still expects
/// to get buffers for them. Instruments do not need any inputs.
struct Buses {
    inputs: Vec<usize>,
    outputs: Vec<usize>,
}

impl Buses {
    /// Also completes the `descriptor` with what they tell about the kind of the plugin.
    fn find(instance: &Instance, descriptor: &mut PluginDescriptor) -> Result<Self, PluginError> {
        let note_inputs = unsafe { instance.component.getBusCount(kEvent as i32, kInput as i32) };
        let read = || {
            let inputs = read_buses(&instance.component, kInput as i32);
            let outputs = read_buses(&instance.component, kOutput as i32);
            (inputs, outputs)
        };
        let supported = |buses: &[Bus]| {
            matches!(
                buses.first(),
                Some(Bus {
                    channels: 1 | 2,
                    main: true
                })
            ) && buses.iter().filter(|bus| bus.main).count() == 1
        };
        let (mut inputs, mut outputs) = read();
        descriptor.is_instrument = is_instrument(
            descriptor.is_instrument,
            inputs.len(),
            usize::try_from(note_inputs).unwrap_or(0),
        );
        // If an instrument has inputs, such as for a vocoder, they are silent.
        let is_instrument = descriptor.is_instrument;
        let supported = |inputs: &[Bus], outputs: &[Bus]| {
            supported(outputs) && (supported(inputs) || is_instrument && inputs.is_empty())
        };
        if !supported(&inputs, &outputs) {
            // Surround plugins may agree to stereo.
            request_stereo(instance, inputs.len(), outputs.len());
            (inputs, outputs) = read();
        }
        if !supported(&inputs, &outputs) {
            return Err(PluginError::UnsupportedPorts(format!(
                "{} in, {} out",
                describe_buses(&inputs),
                describe_buses(&outputs)
            )));
        }
        let channels = |buses: Vec<Bus>| buses.iter().map(|bus| bus.channels).collect();
        Ok(Self {
            inputs: channels(inputs),
            outputs: channels(outputs),
        })
    }
}

struct Bus {
    channels: usize,
    main: bool,
}

fn read_buses(component: &ComPtr<IComponent>, direction: i32) -> Vec<Bus> {
    unsafe {
        (0..component.getBusCount(kAudio as i32, direction))
            .map(|index| {
                // SAFETY: Made of integers only, for which zeros are valid.
                let mut info: BusInfo = std::mem::zeroed();
                component.getBusInfo(kAudio as i32, direction, index, &mut info);
                Bus {
                    channels: usize::try_from(info.channelCount).unwrap_or(0),
                    main: info.busType == kMain as i32,
                }
            })
            .collect()
    }
}

/// Asks for stereo main buses, leaving the others as they are.
fn request_stereo(instance: &Instance, inputs: usize, outputs: usize) {
    let arrangements = |direction: i32, count: usize| -> Vec<SpeakerArrangement> {
        (0..count)
            .map(|index| {
                let mut arrangement = kStereo;
                if index > 0 {
                    unsafe {
                        instance.processor.getBusArrangement(
                            direction,
                            index as i32,
                            &mut arrangement,
                        )
                    };
                }
                arrangement
            })
            .collect()
    };
    let mut ins = arrangements(kInput as i32, inputs);
    let mut outs = arrangements(kOutput as i32, outputs);
    unsafe {
        instance.processor.setBusArrangements(
            ins.as_mut_ptr(),
            ins.len() as i32,
            outs.as_mut_ptr(),
            outs.len() as i32,
        )
    };
}

/// Lists the channels of each bus, such as `2+1` for a stereo and a mono bus.
fn describe_buses(buses: &[Bus]) -> String {
    if buses.is_empty() {
        return "0".into();
    }
    let channels: Vec<String> = buses.iter().map(|bus| bus.channels.to_string()).collect();
    channels.join("+")
}

struct Param {
    info: ParamInfo,
    steps: Steps,
}

/// How a parameter's values, which VST3 always passes as 0 to 1, appear in [`ParamInfo`]:
/// the same, or as whole numbers from zero if it only has certain positions.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Steps(Option<f64>);

impl Steps {
    fn new(step_count: i32) -> Self {
        Self((step_count > 0).then(|| f64::from(step_count)))
    }

    fn max(self) -> f64 {
        self.0.unwrap_or(1.0)
    }

    fn to_plain(self, value: f64) -> f64 {
        match self.0 {
            // As the VST3 documentation defines it.
            Some(steps) => (value * (steps + 1.0)).floor().min(steps),
            None => value,
        }
    }

    fn to_normalized(self, value: f64) -> f64 {
        match self.0 {
            Some(steps) => value.round() / steps,
            None => value,
        }
    }
}

/// Reads the parameters that the user can change. Leaves out those that the plugin marks as
/// hidden or read-only, and placeholders for MIDI controllers.
fn read_params(controller: &ComPtr<IEditController>) -> Vec<Param> {
    let count = unsafe { controller.getParameterCount() };
    (0..count)
        .filter_map(|index| {
            // SAFETY: Made of integers and floats only, for which zeros are valid.
            let mut info: ParameterInfo = unsafe { std::mem::zeroed() };
            if unsafe { controller.getParameterInfo(index, &mut info) } != kResultOk
                || info.flags & (kIsHidden | kIsReadOnly) != 0
            {
                return None;
            }
            // Ends at the first null, or fills the whole array.
            let title: Vec<u16> = info.title.into_iter().take_while(|c| *c != 0).collect();
            let name = String::from_utf16_lossy(&title);
            if is_midi_placeholder(&name) {
                return None;
            }
            let steps = Steps::new(info.stepCount);
            let default = steps.to_plain(info.defaultNormalizedValue);
            Some(Param {
                info: ParamInfo {
                    id: info.id,
                    name,
                    min: 0.0,
                    max: steps.max(),
                    default,
                    current: default,
                    stepped: steps.0.is_some(),
                },
                steps,
            })
        })
        .collect()
}

/// VST3 delivers MIDI controllers as parameters, so plugins made with JUCE have one for each
/// controller on each channel: 2080 of them, named like `MIDI CC 0|74`. They are not for the
/// user.
fn is_midi_placeholder(name: &str) -> bool {
    let is_number = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    name.strip_prefix("MIDI CC ")
        .and_then(|rest| rest.split_once('|'))
        .is_some_and(|(channel, controller)| is_number(channel) && is_number(controller))
}

/// An open editor. Takes its contents out of the window before closing it.
struct Editor {
    view: ComPtr<IPlugView>,
    window: Rc<EditorWindow>,
    _frame: ComWrapper<Frame>,
}

impl Editor {
    fn open(view: ComPtr<IPlugView>, plugin_name: &str) -> Result<Self, PluginError> {
        let failed = |reason: &str| PluginError::EditorFailed(reason.into());
        if unsafe { view.isPlatformTypeSupported(kPlatformTypeHWND) } != kResultOk {
            return Err(failed("it does not support this platform"));
        }
        let window = Rc::new(EditorWindow::new(plugin_name)?);
        let frame = ComWrapper::new(Frame(Rc::clone(&window)));
        unsafe {
            if let Some(view) = view.cast::<IPlugViewContentScaleSupport>() {
                view.setContentScaleFactor(window.scale() as f32);
            }
            let frame = frame.as_com_ref::<IPlugFrame>();
            view.setFrame(frame.map_or(ptr::null_mut(), |frame| frame.as_ptr()));
        }
        fit_window(&view, &window);
        if unsafe { view.attached(window.handle(), kPlatformTypeHWND) } != kResultOk {
            unsafe { view.setFrame(ptr::null_mut()) };
            return Err(failed("it did not start"));
        }
        let editor = Self {
            view,
            window,
            _frame: frame,
        };
        // Some plugins only know the size of their editor now, or whether it can change.
        let resizable = unsafe { editor.view.canResize() } == kResultOk;
        editor.window.set_resizable(resizable);
        if let Some(mut size) = fit_window(&editor.view, &editor.window) {
            unsafe { editor.view.onSize(&mut size) };
        }
        editor.window.show();
        Ok(editor)
    }

    /// Follows the window after the user has resized it.
    fn resize(&self, width: u32, height: u32) {
        let mut size = ViewRect {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        };
        unsafe {
            // Changes the size to one that the plugin supports.
            self.view.checkSizeConstraint(&mut size);
            let (width, height) = dimensions(&size);
            self.window.set_client_size(width, height);
            self.view.onSize(&mut size);
        }
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        unsafe {
            self.view.setFrame(ptr::null_mut());
            self.view.removed();
        }
    }
}

/// Gives the window the size of the editor, if that is known. Returns it.
fn fit_window(view: &ComPtr<IPlugView>, window: &EditorWindow) -> Option<ViewRect> {
    let mut size = ViewRect {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let known = unsafe { view.getSize(&mut size) } == kResultOk;
    let (width, height) = dimensions(&size);
    if !known || width == 0 || height == 0 {
        return None;
    }
    window.set_client_size(width, height);
    Some(size)
}

/// The audio half of a [`Vst3Slot`]. All of its memory is allocated in advance.
pub struct Vst3Processor {
    processor: ComPtr<IAudioProcessor>,
    name: PluginName,
    max_block_size: usize,
    sample_rate: f64,
    input: BusBuffers,
    output: BusBuffers,
    changes: rtrb::Consumer<ParamChange>,
    changes_in: ComWrapper<ParamChanges>,
    changes_out: ComWrapper<ParamChanges>,
    /// Only for instruments.
    events: Option<ComWrapper<Events>>,
    outputs: rtrb::Producer<ParamChange>,
    params: ParamTable<Steps>,
    steady_time: i64,
}

// SAFETY: The VST3 specification has `IAudioProcessor::process` called on the audio thread,
// and that is all that is called from here. The other pointers lead to buffers and objects
// that belong to this struct alone. Dropping it happens back on the control thread.
unsafe impl Send for Vst3Processor {}

impl Vst3Processor {
    pub fn name(&self) -> PluginName {
        self.name
    }

    /// The values of the first parameters, as of the last block.
    pub fn params(&self) -> ParamSnapshot {
        self.params.snapshot()
    }

    /// See [`PluginProcessor::automate`](super::PluginProcessor::automate).
    pub(super) fn automate(&mut self, param_id: u32, offset: usize, value: Option<f64>) {
        match value {
            Some(value) => self.params.automate(param_id, offset, value),
            None => self.params.release(param_id, offset),
        }
    }

    pub(super) fn postpone_params(&mut self) {
        self.params.postpone();
    }

    pub(super) fn param_at(&self, place: usize) -> Option<u32> {
        self.params.id_at(place)
    }

    /// The values that the user has set for the parameters that follow automation.
    pub(super) fn manual_values(&self) -> impl Iterator<Item = (u32, f64)> {
        let values = self.params.manual_values();
        values.map(|(_, id, value)| (id, value))
    }

    /// See [`PluginProcessor::process`](super::PluginProcessor::process).
    pub(super) fn process(&mut self, input: PluginInput, notes: &[NoteEvent], output: &mut [f32]) {
        self.collect_changes(input.frames());
        let blocks = input.blocks(self.max_block_size);
        for ((start, input), output) in blocks.zip(output.chunks_mut(self.max_block_size * 2)) {
            if self.process_block(input, start, notes).is_none() {
                output.fill(0.0);
                continue;
            }
            let (left, right) = self.output.main();
            for (frame, (left, right)) in output.chunks_mut(2).zip(left.iter().zip(right)) {
                for (sample, value) in frame.iter_mut().zip([*left, *right]) {
                    *sample = value;
                }
            }
        }
        self.params.clear();
    }

    /// Gathers all changes of parameters for the next `frames`.
    fn collect_changes(&mut self, frames: usize) {
        for _ in 0..MAX_CHANGES_PER_BLOCK {
            let Ok(ParamChange { id, value, glides }) = self.changes.pop() else {
                break;
            };
            // Others are none that the user can change, and go as they are.
            let steps = self.params.format(id).unwrap_or(Steps(None));
            let glide = glides.then_some(frames);
            self.params
                .set_manual(id, steps, steps.to_plain(value), glide);
        }
        self.params.finish();
        for event in self.params.events() {
            // Lets the plugin's editor follow, like values that the plugin outputs.
            if event.automated && !self.params.changes_after(event.offset, event.id) {
                let value = event.format.to_normalized(event.value);
                let _ = self.outputs.push(ParamChange::new(event.id, value));
            }
        }
    }

    /// Processes one block into `self.output`, which begins with the frame `start` as far as parameters and
    /// `notes` are concerned. Returns `None` if the plugin fails.
    fn process_block(
        &mut self,
        input: PluginInput,
        start: usize,
        notes: &[NoteEvent],
    ) -> Option<()> {
        if let Some(events) = &self.events {
            events.set(start, input.frames(), notes);
        }
        self.input.fill(input);
        self.output.fill(PluginInput::Mono(&[]));

        self.changes_in.clear();
        self.changes_out.clear();
        for event in self.params.events_in(start, input.frames()) {
            let value = event.format.to_normalized(event.value);
            self.changes_in.add(event.id, event.offset, value);
        }

        // SAFETY: Made of integers and floats only, for which zeros are valid.
        let mut context: ProcessContext = unsafe { std::mem::zeroed() };
        context.state = kContTimeValid as u32;
        context.sampleRate = self.sample_rate;
        context.projectTimeSamples = self.steady_time;
        context.continousTimeSamples = self.steady_time;

        let changes = |changes: &ComWrapper<ParamChanges>| {
            changes
                .as_com_ref::<IParameterChanges>()
                .map_or(ptr::null_mut(), |changes| changes.as_ptr())
        };
        let mut data = ProcessData {
            processMode: kRealtime as i32,
            symbolicSampleSize: kSample32 as i32,
            // At most `max_block_size`, which `activate` has checked.
            numSamples: input.frames() as i32,
            numInputs: self.input.buses.len() as i32,
            numOutputs: self.output.buses.len() as i32,
            inputs: self.input.as_mut_ptr(),
            outputs: self.output.as_mut_ptr(),
            inputParameterChanges: changes(&self.changes_in),
            outputParameterChanges: changes(&self.changes_out),
            inputEvents: (self.events.as_ref())
                .and_then(|events| events.as_com_ref::<IEventList>())
                .map_or(ptr::null_mut(), |events| events.as_ptr()),
            outputEvents: ptr::null_mut(),
            processContext: &mut context,
        };
        // SAFETY: Everything that `data` points to is valid until after the call, with room
        // for `numSamples` samples in every channel. The plugin is active.
        let result = unsafe { self.processor.process(&mut data) };
        self.steady_time += input.frames() as i64;

        for change in self.changes_out.last() {
            if let Some(steps) = self.params.format(change.id) {
                let value = steps.to_plain(change.value);
                self.params.set_by_plugin(change.id, value);
            }
            // If the queue is full, the control thread is busy. The next value will do.
            let _ = self.outputs.push(change);
        }
        (result == kResultOk).then_some(())
    }
}

/// The samples of all input or all output buses.
struct BusBuffers {
    /// `max_block_size` samples for each channel, one channel after the other.
    samples: Vec<f32>,
    max_block_size: usize,
    main_channels: usize,
    /// Where each channel in `samples` starts.
    channels: Vec<*mut f32>,
    /// The channels of each bus.
    sizes: Vec<usize>,
    buses: Vec<AudioBusBuffers>,
}

impl BusBuffers {
    fn new(sizes: &[usize], max_block_size: usize) -> Self {
        let channels = sizes.iter().sum();
        let bus = |channels: &usize| AudioBusBuffers {
            numChannels: *channels as i32,
            silenceFlags: 0,
            __field0: AudioBusBuffers__type0 {
                channelBuffers32: ptr::null_mut(),
            },
        };
        Self {
            samples: vec![0.0; max_block_size * channels],
            max_block_size,
            main_channels: sizes.first().copied().unwrap_or(0),
            channels: vec![ptr::null_mut(); channels],
            sizes: sizes.to_vec(),
            buses: sizes.iter().map(bus).collect(),
        }
    }

    /// Copies `input` to the main bus. Everything else becomes silent.
    fn fill(&mut self, input: PluginInput) {
        self.samples.fill(0.0);
        let channels = self.samples.chunks_mut(self.max_block_size);
        for (index, channel) in channels.take(self.main_channels).enumerate() {
            input.write_channel(index, self.main_channels, channel);
        }
    }

    /// The buses in the form that VST3 expects, valid until the next use of `self`.
    fn as_mut_ptr(&mut self) -> *mut AudioBusBuffers {
        // Set again for every block, because plugins may change them.
        let samples = self.samples.chunks_mut(self.max_block_size);
        for (channel, samples) in self.channels.iter_mut().zip(samples) {
            *channel = samples.as_mut_ptr();
        }
        let mut rest = self.channels.as_mut_slice();
        for (index, (bus, size)) in self.buses.iter_mut().zip(&self.sizes).enumerate() {
            // Always succeeds, because `new` has made room for all of them.
            let Some((channels, others)) = rest.split_at_mut_checked(*size) else {
                bus.__field0.channelBuffers32 = ptr::null_mut();
                rest = &mut [];
                continue;
            };
            rest = others;
            // One bit per channel. The buses after the main one are always silent.
            bus.silenceFlags = if index == 0 { 0 } else { u64::MAX };
            bus.__field0.channelBuffers32 = channels.as_mut_ptr();
        }
        self.buses.as_mut_ptr()
    }

    /// The left and right channel of the main bus, which are the same if it is mono.
    fn main(&self) -> (&[f32], &[f32]) {
        let mut channels = self
            .samples
            .chunks(self.max_block_size)
            .take(self.main_channels);
        let left = channels.next().unwrap_or_default();
        (left, channels.next().unwrap_or(left))
    }
}

#[cfg(all(test, feature = "test-plugin"))]
mod tests {
    #[cfg(windows)]
    use super::test_plugin::{EDITOR_GAIN, EDITOR_NEW_SIZE};
    use super::test_plugin::{GAIN_ID, METER_ID, MIDI_ID, MODE_ID, object_count};
    use super::*;

    const BLOCK: usize = 4;

    fn loaded() -> (Vst3Slot, Vst3Processor) {
        let descriptor = test_plugin::descriptor();
        Vst3Slot::from_factory(&test_plugin::factory(), &descriptor, 48_000, BLOCK).unwrap()
    }

    fn run(processor: &mut Vst3Processor) -> [f32; 2] {
        let mut out = [9.0; 2];
        processor.process(PluginInput::Mono(&[1.0]), &[], &mut out);
        out
    }

    /// The component only learns about parameters through the block's changes, so this fails
    /// if they are passed to the controller alone.
    #[test]
    fn parameter_changes_reach_the_audio_processor() {
        let (mut slot, mut processor) = loaded();
        assert_eq!(run(&mut processor), [1.0, 0.5]);
        slot.set_param(GAIN_ID, 0.5, false).unwrap();
        // The controller knows at once, the component with the next block.
        assert_eq!(slot.params()[0].current, 0.5);
        assert_eq!(run(&mut processor), [0.5, 0.25]);
        assert_eq!(processor.params().values(), [0.5, 0.0]);
        slot.close(processor);
    }

    #[test]
    fn notices_a_new_latency() {
        use vst3::Steinberg::Vst::IComponentHandlerTrait;
        test_plugin::set_latency(64);
        let (mut slot, processor) = loaded();
        assert_eq!(slot.latency(), 64);
        slot.update();
        assert!(!slot.update());
        test_plugin::set_latency(100);
        let answer = unsafe { slot.host.restartComponent(host::LATENCY_CHANGED) };
        assert_eq!(answer, kResultOk);
        assert!(slot.update());
        assert_eq!(slot.latency(), 100);
        slot.close(processor);
    }

    #[cfg(windows)]
    #[test]
    fn changes_made_in_the_editor_reach_the_audio_processor() {
        let (mut slot, mut processor) = loaded();
        assert_eq!(slot.editor_state(), EditorState::Closed);
        // The test plugin's editor changes the gain when it opens.
        slot.open_editor().unwrap();
        assert_eq!(slot.editor_state(), EditorState::Open);
        assert_eq!(
            run(&mut processor),
            [EDITOR_GAIN as f32, EDITOR_GAIN as f32 / 2.0]
        );
        assert_eq!(processor.params().values(), [EDITOR_GAIN, 0.0]);
        // The UI has to hear about it as well.
        assert!(slot.update());
        assert!(!slot.update());

        // It has also asked for another size.
        let editor = slot.editor.as_ref().unwrap();
        let mut size = ViewRect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        unsafe { editor.view.getSize(&mut size) };
        assert_eq!((size.right, size.bottom), EDITOR_NEW_SIZE);
        assert_eq!(editor.window.take_resize(), None);
        slot.close(processor);
    }

    #[cfg(windows)]
    #[test]
    fn closes_the_editor_when_asked_and_on_unload() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindow, SendMessageW, WM_CLOSE};
        let window = |slot: &Vst3Slot| slot.editor.as_ref().unwrap().window.handle();
        let exists = |window| unsafe { IsWindow(window) } != 0;

        let (mut slot, processor) = loaded();
        slot.open_editor().unwrap();
        slot.update();
        let first = window(&slot);
        slot.open_editor().unwrap();
        assert_eq!(window(&slot), first);

        // The user clicks the close button.
        unsafe { SendMessageW(first, WM_CLOSE, 0, 0) };
        assert!(slot.update());
        assert_eq!(slot.editor_state(), EditorState::Closed);
        assert!(!exists(first));

        slot.open_editor().unwrap();
        let second = window(&slot);
        assert!(exists(second));
        slot.close(processor);
        assert!(!exists(second));
        assert_eq!(object_count(), 0);
    }

    #[test]
    fn describes_parameters() {
        let (mut slot, processor) = loaded();
        let gain = ParamInfo {
            id: GAIN_ID,
            name: "Gain".into(),
            min: 0.0,
            max: 1.0,
            default: 1.0,
            current: 1.0,
            stepped: false,
        };
        let mode = ParamInfo {
            id: MODE_ID,
            name: "Mode".into(),
            max: 3.0,
            default: 0.0,
            current: 0.0,
            stepped: true,
            ..gain.clone()
        };
        // Neither the read-only parameter nor the MIDI placeholder.
        assert_eq!(slot.params(), [gain, mode]);
        for id in [METER_ID, MIDI_ID] {
            let result = slot.set_param(id, 1.0, false);
            assert_eq!(result, Err(PluginError::UnknownParameter(id)));
        }
        slot.set_param(MODE_ID, 2.0, false).unwrap();
        assert_eq!(slot.params()[1].current, 2.0);
        slot.close(processor);
    }

    #[test]
    fn only_midi_placeholders_are_recognized() {
        for name in ["MIDI CC 0|0", "MIDI CC 15|129"] {
            assert!(is_midi_placeholder(name), "{name}");
        }
        for name in [
            "MIDI CC",
            "MIDI CC 1",
            "MIDI CC Learn|2",
            "MIDI CC 1|",
            "Gain",
        ] {
            assert!(!is_midi_placeholder(name), "{name}");
        }
    }

    #[test]
    fn steps_convert_both_ways() {
        let steps = Steps::new(3);
        for plain in [0.0, 1.0, 2.0, 3.0] {
            assert_eq!(steps.to_plain(steps.to_normalized(plain)), plain);
        }
        assert_eq!(Steps::new(0).to_plain(0.3), 0.3);
    }

    #[test]
    fn output_values_reach_the_controller() {
        let (mut slot, mut processor) = loaded();
        slot.set_param(GAIN_ID, 0.5, false).unwrap();
        run(&mut processor);
        slot.update();
        let meter = unsafe { slot.instance.controller.getParamNormalized(METER_ID) };
        assert_eq!(meter, 0.5);
        slot.close(processor);
    }

    #[test]
    fn automation_replaces_the_manual_value_for_a_while() {
        let (mut slot, mut processor) = loaded();
        slot.set_param(GAIN_ID, 0.5, false).unwrap();
        assert_eq!(run(&mut processor), [0.5, 0.25]);
        processor.automate(GAIN_ID, 0, Some(0.75));
        assert_eq!(run(&mut processor), [0.75, 0.375]);
        // The controller follows, so that the plugin's editor shows it.
        slot.update();
        assert_eq!(slot.params()[0].current, 0.75);
        // What the user does now only counts later.
        slot.set_param(GAIN_ID, 0.25, false).unwrap();
        processor.automate(GAIN_ID, 0, Some(1.0));
        assert_eq!(run(&mut processor), [1.0, 0.5]);
        assert_eq!(run(&mut processor), [0.25, 0.125]);
        slot.update();
        assert_eq!(slot.params()[0].current, 0.25);

        // Only whole numbers, up to 3.
        processor.automate(MODE_ID, 0, Some(1.7));
        run(&mut processor);
        assert_eq!(processor.params().values()[1], 2.0);

        // It is not forgotten when the plugin restarts in the meantime.
        processor.automate(GAIN_ID, 0, Some(1.0));
        run(&mut processor);
        let mut processor = slot.set_sample_rate(processor, 44_100).unwrap();
        assert_eq!(run(&mut processor), [0.25, 0.125]);
        assert_eq!(processor.params().values(), [0.25, 0.0]);
        slot.close(processor);
    }

    #[test]
    fn keeps_parameters_when_the_sample_rate_changes() {
        let (mut slot, mut processor) = loaded();
        slot.set_param(GAIN_ID, 0.5, false).unwrap();
        run(&mut processor);
        // Still in the queue when the plugin restarts.
        slot.set_param(GAIN_ID, 0.25, false).unwrap();
        let mut processor = slot.set_sample_rate(processor, 44_100).unwrap();
        assert_eq!(run(&mut processor), [0.25, 0.125]);
        assert_eq!(slot.sample_rate(), 44_100);
        slot.close(processor);
    }

    #[test]
    fn splits_long_input_into_blocks() {
        let (slot, mut processor) = loaded();
        let input: Vec<f32> = (0..BLOCK * 2 + 1).map(|i| i as f32).collect();
        let mut out = vec![9.0; input.len() * 2];
        processor.process(PluginInput::Mono(&input), &[], &mut out);
        let expected: Vec<f32> = input.iter().flat_map(|s| [*s, *s / 2.0]).collect();
        assert_eq!(out, expected);
        slot.close(processor);
    }

    #[test]
    fn both_sides_of_stereo_stay_apart() {
        let (slot, mut processor) = loaded();
        let input: Vec<f32> = (0..BLOCK * 2 + 1).flat_map(|i| [i as f32, 100.0]).collect();
        let mut out = vec![9.0; input.len()];
        processor.process(PluginInput::Stereo(&input), &[], &mut out);
        let expected: Vec<f32> = (0..BLOCK * 2 + 1).flat_map(|i| [i as f32, 50.0]).collect();
        assert_eq!(out, expected);
        slot.close(processor);
    }

    #[test]
    fn rejects_other_layouts_and_unknown_plugins() {
        let load = |descriptor: &PluginDescriptor| {
            Vst3Slot::from_factory(&test_plugin::factory(), descriptor, 48_000, BLOCK)
                .map(|_| ())
                .unwrap_err()
        };
        let mut descriptor = test_plugin::all_descriptors().remove(1);
        assert_eq!(descriptor.name, "Test Surround");
        assert_eq!(
            load(&descriptor),
            PluginError::UnsupportedPorts("6+6 in, 6 out".into())
        );
        descriptor.id = "00".repeat(16);
        assert_eq!(
            load(&descriptor),
            PluginError::NotFound(descriptor.id.clone())
        );
        assert_eq!(object_count(), 0);
    }

    #[test]
    fn a_plugin_that_is_still_processing_is_leaked() {
        let (slot, processor) = loaded();
        drop(slot);
        assert!(object_count() > 0);
        drop(processor);
        assert!(object_count() > 0);
    }
}
