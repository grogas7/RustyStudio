//! A loaded CLAP plugin: [`ClapSlot`] on the control thread and [`ClapProcessor`] on the
//! audio thread.

use std::ffi::CString;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use clack_extensions::audio_ports::{AudioPortInfoBuffer, PluginAudioPorts};
use clack_extensions::gui::{
    GuiApiType, GuiConfiguration, GuiError, GuiSize, HostGui, HostGuiImpl, PluginGui, Window,
};
use clack_extensions::latency::{HostLatency, HostLatencyImpl, PluginLatency};
use clack_extensions::note_ports::{NoteDialects, NotePortInfoBuffer, PluginNotePorts};
use clack_extensions::params::{
    HostParams, HostParamsImplMainThread, HostParamsImplShared, ParamClearFlags, ParamInfoBuffer,
    ParamInfoFlags, ParamRescanFlags, PluginParams,
};
use clack_extensions::state::{HostState, HostStateImpl, PluginState};
use clack_host::events::event_types::{MidiEvent, NoteOffEvent, NoteOnEvent, ParamValueEvent};
use clack_host::events::io::{OutputEventBuffer, TryPushError};
use clack_host::events::{Pckn, UnknownEvent};
use clack_host::prelude::*;

use super::discovery::descriptors;
use super::editor_window::EditorWindow;
use super::notes::{MAX_NOTE_EVENTS, NoteChange, NoteEvent};
use super::params::{MAX_BLOCK_EVENTS, MAX_CHANGES_PER_BLOCK, ParamTable};
use super::{
    EditorState, ParamInfo, PluginDescriptor, PluginError, PluginInput, PluginStateData,
    is_instrument,
};
use crate::automation::MAX_AUTOMATION_LANES;
use crate::message::{ParamSnapshot, PluginName};

/// Parameter changes that can wait for the audio thread.
const PARAM_QUEUE_CAPACITY: usize = 1024;

/// The callbacks we offer to plugins. They may arrive on any thread, so they only set
/// flags for [`ClapSlot::update`] to act on.
struct Host;

impl HostHandlers for Host {
    type Shared<'a> = HostShared;
    type MainThread<'a> = HostMainThread<'a>;
    type AudioProcessor<'a> = ();

    fn declare_extensions(builder: &mut HostExtensions<Self>, _: &Self::Shared<'_>) {
        builder
            .register::<HostParams>()
            .register::<HostGui>()
            .register::<HostLatency>()
            .register::<HostState>();
    }
}

#[derive(Default)]
struct HostShared {
    callback_requested: AtomicBool,
    params_changed: AtomicBool,
    latency_changed: AtomicBool,
    restart_requested: AtomicBool,
    /// Whether the plugin says that its state is different from what it has saved.
    state_changed: AtomicBool,
    /// A packed [`GuiSize`] that the plugin wants its editor window to have, or zero.
    editor_size: AtomicU64,
    editor_lost: AtomicBool,
}

impl SharedHandler<'_> for HostShared {
    // Plugins ask for this before they change their latency, because that is only allowed while they are
    // activated. Until then, they go on with the old one.
    fn request_restart(&self) {
        self.restart_requested.store(true, Ordering::Release);
    }

    // The plugin is processed all the time anyway.
    fn request_process(&self) {}

    fn request_callback(&self) {
        self.callback_requested.store(true, Ordering::Release);
    }
}

impl HostParamsImplShared for HostShared {
    // Only needed while a plugin is not being processed.
    fn request_flush(&self) {}
}

impl HostGuiImpl for HostShared {
    // Asked for when the user resizes the window.
    fn resize_hints_changed(&self) {}

    fn request_resize(&self, new_size: GuiSize) -> Result<(), HostError> {
        self.editor_size
            .store(new_size.pack_to_u64(), Ordering::Release);
        Ok(())
    }

    // Only the user opens and closes the window.
    fn request_show(&self) -> Result<(), HostError> {
        Err(HostError::Message("not supported"))
    }

    fn request_hide(&self) -> Result<(), HostError> {
        Err(HostError::Message("not supported"))
    }

    fn closed(&self, _: bool) {
        self.editor_lost.store(true, Ordering::Release);
    }
}

struct HostMainThread<'a> {
    shared: &'a HostShared,
}

impl<'a> MainThreadHandler<'a> for HostMainThread<'a> {}

impl HostParamsImplMainThread for HostMainThread<'_> {
    fn rescan(&self, _: ParamRescanFlags) {
        self.shared.params_changed.store(true, Ordering::Release);
    }

    // Would remove automation. The user can do that.
    fn clear(&self, _: ClapId, _: ParamClearFlags) {}
}

impl HostLatencyImpl for HostMainThread<'_> {
    fn changed(&self) {
        self.shared.latency_changed.store(true, Ordering::Release);
    }
}

impl HostStateImpl for HostMainThread<'_> {
    fn mark_dirty(&self) {
        self.shared.state_changed.store(true, Ordering::Release);
    }
}

/// The plugin puts its GUI into our window, rather than opening one itself.
const EMBEDDED: GuiConfiguration = GuiConfiguration {
    api_type: GuiApiType::WIN32,
    is_floating: false,
};

#[derive(Debug, Clone, Copy)]
struct ParamChange {
    id: ClapId,
    value: f64,
    /// See [`PluginSlot::glide_param`](super::PluginSlot::glide_param).
    glides: bool,
}

/// The channel counts of a plugin's only input and output port, each 1 or 2. An instrument may have
/// no input, which is 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ports {
    inputs: usize,
    outputs: usize,
    /// How an instrument wants to get its notes. `None` for effects, which do not get any.
    notes: Option<Notes>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Notes {
    /// As CLAP's own events.
    Clap,
    /// As the bytes of MIDI messages. Only for plugins that do not know the others.
    Midi,
}

/// A plugin instance, on the control thread.
///
/// CLAP ties an instance to the thread that created it, so this is not `Send`. The part
/// that processes audio is a separate [`ClapProcessor`]. Give it back with
/// [`close`](Self::close) at the end, or the plugin is leaked rather than shut down.
///
/// Parameter changes reach the processor through a lock-free rtrb queue. It turns them
/// into CLAP input events of the next block. A queue suits this better than
/// one atomic per parameter: the processor sees only what has changed, in order, without
/// searching through what may be thousands of parameters in every block.
pub struct ClapSlot {
    instance: PluginInstance<Host>,
    descriptor: PluginDescriptor,
    ports: Ports,
    sample_rate: u32,
    max_block_size: usize,
    changes: rtrb::Producer<ParamChange>,
    /// The window that contains the plugin's GUI while it is open.
    editor: Option<EditorWindow>,
    /// Set by the audio thread when the plugin reports that a parameter has a new value.
    edited: Arc<AtomicBool>,
}

impl ClapSlot {
    /// Loads a plugin and prepares it to process blocks of up to `max_block_size` frames.
    /// Allocates everything that the processor needs.
    pub fn new(
        descriptor: &PluginDescriptor,
        sample_rate: u32,
        max_block_size: usize,
    ) -> Result<(Self, ClapProcessor), PluginError> {
        let entry = load_entry(&descriptor.path)?;
        Self::from_entry(&entry, descriptor, sample_rate, max_block_size)
    }

    /// Like [`new`](Self::new), for a plugin file that is already loaded.
    pub(super) fn from_entry(
        entry: &PluginEntry,
        descriptor: &PluginDescriptor,
        sample_rate: u32,
        max_block_size: usize,
    ) -> Result<(Self, ClapProcessor), PluginError> {
        let mut instance = instantiate(entry, descriptor)?;
        // As it is in the file now, which may be another version than `descriptor` is about.
        let known = descriptors(entry, &descriptor.path).into_iter();
        let found = known.into_iter().find(|plugin| plugin.id == descriptor.id);
        let mut descriptor = found.unwrap_or_else(|| descriptor.clone());
        let ports = find_ports(&mut instance, &mut descriptor)?;
        let mut slot = Self {
            instance,
            descriptor,
            ports,
            sample_rate,
            max_block_size: max_block_size.max(1),
            // Replaced by `activate`.
            changes: rtrb::RingBuffer::new(0).0,
            editor: None,
            edited: Arc::default(),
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

    /// The parameters that the user can change, with their current values. Leaves out
    /// those that the plugin marks as hidden or read-only.
    pub fn params(&mut self) -> Vec<ParamInfo> {
        let plugin = self.instance.plugin_handle();
        let Some(extension) = plugin.get_extension::<PluginParams>() else {
            return Vec::new();
        };
        let mut buffer = ParamInfoBuffer::new();
        (0..extension.count(&plugin))
            .filter_map(|index| {
                let info = extension.get_info(&plugin, index, &mut buffer)?;
                if info
                    .flags
                    .intersects(ParamInfoFlags::IS_HIDDEN | ParamInfoFlags::IS_READONLY)
                {
                    return None;
                }
                Some(ParamInfo {
                    id: info.id.get(),
                    name: String::from_utf8_lossy(info.name).into_owned(),
                    min: info.min_value,
                    max: info.max_value,
                    default: info.default_value,
                    current: extension
                        .get_value(&plugin, info.id)
                        .unwrap_or(info.default_value),
                    stepped: info.flags.contains(ParamInfoFlags::IS_STEPPED),
                })
            })
            .collect()
    }

    /// See [`PluginSlot::param_value`](super::PluginSlot::param_value).
    pub fn param_value(&mut self, param_id: u32) -> Option<f64> {
        let plugin = self.instance.plugin_handle();
        let extension = plugin.get_extension::<PluginParams>()?;
        let value = extension.get_value(&plugin, ClapId::from_raw(param_id)?);
        // The same as in the list if the plugin does not tell.
        let mut params = value.is_none().then(|| self.params()).into_iter().flatten();
        value.or_else(|| Some(params.find(|param| param.id == param_id)?.current))
    }

    /// See [`PluginSlot::latency`](super::PluginSlot::latency).
    pub fn latency(&mut self) -> Option<u32> {
        let plugin = self.instance.plugin_handle();
        let extension = plugin.get_extension::<PluginLatency>()?;
        Some(extension.get(&plugin))
    }

    /// See [`PluginSlot::take_restart_request`](super::PluginSlot::take_restart_request).
    pub fn take_restart_request(&mut self) -> bool {
        self.instance
            .access_shared_handler(|shared| shared.restart_requested.swap(false, Ordering::AcqRel))
    }

    /// See [`PluginSlot::set_param`](super::PluginSlot::set_param).
    pub fn set_param(
        &mut self,
        param_id: u32,
        value: f64,
        glides: bool,
    ) -> Result<(), PluginError> {
        let param = self
            .params()
            .into_iter()
            .find(|param| param.id == param_id)
            .ok_or(PluginError::UnknownParameter(param_id))?;
        let id = ClapId::from_raw(param_id).ok_or(PluginError::UnknownParameter(param_id))?;
        // Unlike `clamp`, this cannot panic if a plugin reports an invalid range.
        let value = value.max(param.min).min(param.max);
        self.changes
            .push(ParamChange { id, value, glides })
            .map_err(|_| PluginError::ParameterQueueFull)
    }

    /// Does what the plugin has asked for since the last call. To be called regularly.
    /// Returns whether [`params`](Self::params) or [`latency`](Self::latency) may have changed.
    pub fn update(&mut self) -> bool {
        let take = |flag: fn(&HostShared) -> &AtomicBool, instance: &PluginInstance<Host>| {
            instance.access_shared_handler(|shared| flag(shared).swap(false, Ordering::AcqRel))
        };
        if take(|shared| &shared.callback_requested, &self.instance) {
            self.instance.call_on_main_thread_callback();
        }
        let editor_changed = self.update_editor();
        let latency_changed = take(|shared| &shared.latency_changed, &self.instance);
        take(|shared| &shared.params_changed, &self.instance) || latency_changed || editor_changed
    }

    pub fn editor_state(&mut self) -> EditorState {
        if self.editor.is_some() {
            return EditorState::Open;
        }
        let plugin = self.instance.plugin_handle();
        match plugin.get_extension::<PluginGui>() {
            Some(gui) if gui.is_api_supported(&plugin, EMBEDDED) => EditorState::Closed,
            _ => EditorState::Unavailable,
        }
    }

    /// Opens the plugin's GUI in a window of its own.
    pub fn open_editor(&mut self) -> Result<(), PluginError> {
        if let Some(window) = &self.editor {
            window.focus();
            return Ok(());
        }
        if self.editor_state() == EditorState::Unavailable {
            return Err(PluginError::EditorFailed(
                "the plugin has no editor window".into(),
            ));
        }
        let window = EditorWindow::new(&self.descriptor.name)?;
        let plugin = self.instance.plugin_handle();
        let gui = plugin
            .get_extension::<PluginGui>()
            .ok_or_else(|| PluginError::EditorFailed("the plugin has no editor window".into()))?;
        let failed = |e: GuiError| PluginError::EditorFailed(e.to_string());

        gui.create(&plugin, EMBEDDED).map_err(failed)?;
        // Plugins that find out the scale themselves may refuse.
        let _ = gui.set_scale(&plugin, window.scale());
        window.set_resizable(gui.can_resize(&plugin));
        if let Some(size) = gui.get_size(&plugin) {
            window.set_client_size(size.width, size.height);
        }
        // SAFETY: The window outlives the GUI: `close_editor` destroys the GUI first.
        let shown = unsafe { gui.set_parent(&plugin, Window::from_win32_hwnd(window.handle())) }
            .and_then(|()| gui.show(&plugin));
        if let Err(error) = shown {
            gui.destroy(&plugin);
            return Err(failed(error));
        }
        window.show();
        self.editor = Some(window);
        Ok(())
    }

    pub fn close_editor(&mut self) {
        // The window is destroyed at the end, after the GUI inside it.
        let Some(_window) = self.editor.take() else {
            return;
        };
        let plugin = self.instance.plugin_handle();
        if let Some(gui) = plugin.get_extension::<PluginGui>() {
            let _ = gui.hide(&plugin);
            gui.destroy(&plugin);
        }
    }

    /// Closes the editor if the user or the plugin wants that, and otherwise keeps the
    /// sizes of the window and the GUI in step. Returns whether it was closed.
    fn update_editor(&mut self) -> bool {
        let (lost, size) = self.instance.access_shared_handler(|shared| {
            (
                shared.editor_lost.swap(false, Ordering::AcqRel),
                shared.editor_size.swap(0, Ordering::AcqRel),
            )
        });
        let Some(window) = &self.editor else {
            return false;
        };
        if lost || window.close_requested() {
            self.close_editor();
            return true;
        }
        if size != 0 {
            let size = GuiSize::unpack_from_u64(size);
            window.set_client_size(size.width, size.height);
        } else if let Some((width, height)) = window.take_resize() {
            let plugin = self.instance.plugin_handle();
            if let Some(gui) = plugin.get_extension::<PluginGui>() {
                let wanted = GuiSize { width, height };
                let size = gui.adjust_size(&plugin, wanted).unwrap_or(wanted);
                let _ = gui.set_size(&plugin, size);
                window.set_client_size(size.width, size.height);
            }
        }
        false
    }

    /// Restarts the plugin at another sample rate. It keeps its parameter values.
    pub fn set_sample_rate(
        &mut self,
        mut processor: ClapProcessor,
        sample_rate: u32,
    ) -> Result<ClapProcessor, PluginError> {
        // While a parameter follows automation, only the processor knows the value that the user
        // has set.
        let manual = processor.feedback.params.manual_values();
        let mut pending: Vec<ParamChange> = manual
            .map(|(id, _, value)| ParamChange {
                id,
                value,
                glides: false,
            })
            .collect();
        while let Ok(change) = processor.changes.pop() {
            pending.push(change);
        }
        self.instance.deactivate(processor.processor.into_stopped());
        self.sample_rate = sample_rate;
        let processor = self.activate()?;
        for change in pending {
            // There is room for all of them.
            let _ = self.changes.push(change);
        }
        Ok(processor)
    }

    /// See [`PluginSlot::take_edited`](super::PluginSlot::take_edited).
    pub fn take_edited(&mut self) -> bool {
        let state_changed = self
            .instance
            .access_shared_handler(|shared| shared.state_changed.swap(false, Ordering::AcqRel));
        let edited = self.edited.swap(false, Ordering::AcqRel);
        (edited || state_changed) && self.editor.is_some()
    }

    /// What the plugin saves, or `None` if it cannot.
    pub fn save_state(&mut self) -> Option<Vec<u8>> {
        let plugin = self.instance.plugin_handle();
        let extension = plugin.get_extension::<PluginState>()?;
        let mut data = Vec::new();
        extension.save(&plugin, &mut data).ok()?;
        Some(data)
    }

    /// See [`PluginSlot::restore_state`](super::PluginSlot::restore_state).
    pub fn restore_state(
        &mut self,
        processor: ClapProcessor,
        state: &PluginStateData,
    ) -> Result<(ClapProcessor, Result<(), PluginError>), PluginError> {
        // The processor remembers the values of the parameters, so it is created again.
        self.instance.deactivate(processor.processor.into_stopped());
        let restored = match state {
            PluginStateData::Native(data) => {
                let plugin = self.instance.plugin_handle();
                let extension = plugin.get_extension::<PluginState>();
                extension.is_some_and(|state| state.load(&plugin, &mut data.as_slice()).is_ok())
            }
            PluginStateData::Params(values) => self.flush_params(values),
        };
        let processor = self.activate()?;
        // What it has just been told is nothing new.
        self.take_edited();
        let result = restored.then_some(()).ok_or(PluginError::StateFailed);
        Ok((processor, result))
    }

    /// Sets any number of parameters while the plugin is not active. Returns whether it has all
    /// of them.
    fn flush_params(&mut self, values: &[(u32, f64)]) -> bool {
        let known: Vec<ParamInfo> = self.params();
        let is_known = |id: u32| known.iter().any(|param| param.id == id);
        let mut events = EventBuffer::with_capacity(values.len());
        for (id, value) in values.iter().filter(|(id, _)| is_known(*id)) {
            if let Some(id) = ClapId::from_raw(*id) {
                events.push(&ParamValueEvent::new(0, id, Pckn::match_all(), *value));
            }
        }
        if let Some(mut plugin) = self.instance.inactive_plugin_handle()
            && let Some(extension) = plugin.get_extension::<PluginParams>()
        {
            extension.flush(&mut plugin, &events.as_input(), &mut OutputEvents::void());
        }
        events.len() as usize == values.len()
    }

    /// Closes the editor and shuts the plugin down.
    pub fn close(mut self, processor: ClapProcessor) {
        self.close_editor();
        self.instance.deactivate(processor.processor.into_stopped());
    }

    fn activate(&mut self) -> Result<ClapProcessor, PluginError> {
        let params = self.params();
        let max_frames_count = u32::try_from(self.max_block_size)
            .map_err(|_| PluginError::ActivationFailed("the block size is too large".into()))?;
        let configuration = PluginAudioConfiguration {
            sample_rate: f64::from(self.sample_rate),
            min_frames_count: 1,
            max_frames_count,
        };
        let processor = self
            .instance
            .activate(|_, _| (), configuration)
            .map_err(|e| PluginError::ActivationFailed(e.to_string()))?;
        // That was it. Some ask for it again while they start, which would never end.
        self.take_restart_request();

        let capacity = PARAM_QUEUE_CAPACITY + MAX_AUTOMATION_LANES;
        let (changes, change_receiver) = rtrb::RingBuffer::new(capacity);
        self.changes = changes;
        Ok(ClapProcessor {
            processor: processor.into(),
            name: PluginName::new(&self.descriptor.name),
            max_block_size: self.max_block_size,
            notes: self.ports.notes,
            input_ports: AudioPorts::with_capacity(self.ports.inputs, 1),
            output_ports: AudioPorts::with_capacity(self.ports.outputs, 1),
            input: vec![0.0; self.max_block_size * self.ports.inputs],
            output: vec![0.0; self.max_block_size * self.ports.outputs],
            changes: change_receiver,
            events: EventBuffer::with_capacity(match self.ports.notes {
                Some(_) => MAX_BLOCK_EVENTS + MAX_NOTE_EVENTS,
                None => MAX_BLOCK_EVENTS,
            }),
            feedback: ParamFeedback {
                params: ParamTable::new(params.into_iter().filter_map(|param| {
                    let id = ClapId::from_raw(param.id)?;
                    Some((param, id))
                })),
                edited: Arc::clone(&self.edited),
            },
            steady_time: 0,
        })
    }
}

impl Drop for ClapSlot {
    fn drop(&mut self) {
        // The GUI has to go before the plugin.
        self.close_editor();
    }
}

/// The audio half of a [`ClapSlot`]. All of its memory is allocated in advance.
pub struct ClapProcessor {
    processor: PluginAudioProcessor<Host>,
    name: PluginName,
    max_block_size: usize,
    notes: Option<Notes>,
    input_ports: AudioPorts,
    output_ports: AudioPorts,
    /// `max_block_size` samples for each channel, one channel after the other.
    input: Vec<f32>,
    output: Vec<f32>,
    changes: rtrb::Consumer<ParamChange>,
    events: EventBuffer,
    feedback: ParamFeedback,
    steady_time: u64,
}

impl ClapProcessor {
    pub fn name(&self) -> PluginName {
        self.name
    }

    /// The values of the first parameters, as of the last block.
    pub fn params(&self) -> ParamSnapshot {
        self.feedback.params.snapshot()
    }

    /// See [`PluginProcessor::automate`](super::PluginProcessor::automate).
    pub(super) fn automate(&mut self, param_id: u32, offset: usize, value: Option<f64>) {
        let params = &mut self.feedback.params;
        match value {
            Some(value) => params.automate(param_id, offset, value),
            None => params.release(param_id, offset),
        }
    }

    pub(super) fn postpone_params(&mut self) {
        self.feedback.params.postpone();
    }

    pub(super) fn param_at(&self, place: usize) -> Option<u32> {
        self.feedback.params.id_at(place)
    }

    /// The values that the user has set for the parameters that follow automation.
    pub(super) fn manual_values(&self) -> impl Iterator<Item = (u32, f64)> {
        let values = self.feedback.params.manual_values();
        values.map(|(_, id, value)| (id, value))
    }

    /// See [`PluginProcessor::process`](super::PluginProcessor::process).
    pub(super) fn process(&mut self, input: PluginInput, notes: &[NoteEvent], output: &mut [f32]) {
        for _ in 0..MAX_CHANGES_PER_BLOCK {
            let Ok(ParamChange { id, value, glides }) = self.changes.pop() else {
                break;
            };
            let glide = glides.then_some(input.frames());
            self.feedback.params.set_manual(id.get(), id, value, glide);
        }
        self.feedback.params.finish();
        let blocks = input.blocks(self.max_block_size);
        for ((start, input), output) in blocks.zip(output.chunks_mut(self.max_block_size * 2)) {
            if self.process_block(input, start, notes).is_none() {
                output.fill(0.0);
                continue;
            }
            let mut channels = self.output.chunks(self.max_block_size);
            let left = channels.next().unwrap_or_default();
            let right = channels.next().unwrap_or(left);
            for (frame, (left, right)) in output.chunks_mut(2).zip(left.iter().zip(right)) {
                for (sample, value) in frame.iter_mut().zip([*left, *right]) {
                    *sample = value;
                }
            }
        }
        self.feedback.params.clear();
    }

    /// Processes one block into `self.output`, which begins with the frame `start` as far as parameters and
    /// `notes` are concerned. Returns `None` if the plugin fails.
    fn process_block(
        &mut self,
        input: PluginInput,
        start: usize,
        notes: &[NoteEvent],
    ) -> Option<()> {
        let frames = input.frames();
        let channels = self.input.chunks_mut(self.max_block_size);
        let count = channels.len();
        for (index, channel) in channels.enumerate() {
            input.write_channel(index, count, channel.get_mut(..frames)?);
        }
        self.output.fill(0.0);

        // Stays within the capacity of `events`, so pushing does not allocate.
        self.events.clear();
        for event in self.feedback.params.events_in(start, frames) {
            let (time, id) = (event.offset as u32, event.format);
            let event = ParamValueEvent::new(time, id, Pckn::match_all(), event.value);
            self.events.push(&event);
        }
        // There never are more notes than there is room for, see `NoteQueue`.
        if let Some(dialect) = self.notes {
            for note in notes.iter().take(MAX_NOTE_EVENTS) {
                if (start..start + frames).contains(&note.offset) {
                    push_note(&mut self.events, dialect, note, note.offset - start);
                }
            }
            // By time, which plugins rely on. A new value comes before a note at the same frame.
            self.events.sort();
        }

        let has_input = count > 0;
        let inputs = self.input_ports.with_input_buffers(has_input.then(|| {
            AudioPortBuffer {
                latency: 0,
                channels: AudioPortBufferType::f32_input_only(
                    self.input
                        .chunks_mut(self.max_block_size)
                        .filter_map(|channel| channel.get_mut(..frames))
                        .map(|buffer| InputChannel {
                            buffer,
                            is_constant: false,
                        }),
                ),
            }
        }));
        let mut outputs = self.output_ports.with_output_buffers([AudioPortBuffer {
            latency: 0,
            channels: AudioPortBufferType::f32_output_only(
                self.output
                    .chunks_mut(self.max_block_size)
                    .filter_map(|channel| channel.get_mut(..frames)),
            ),
        }]);

        let result = self.processor.ensure_processing_started().ok()?.process(
            &inputs,
            &mut outputs,
            &self.events.as_input(),
            &mut OutputEvents::from_buffer(&mut self.feedback),
            Some(self.steady_time),
            None,
        );
        self.steady_time += frames as u64;
        result.ok().map(|_| ())
    }

    /// Tells the plugin that no more blocks will follow for now. To be called on the
    /// audio thread before giving the processor back.
    pub fn stop(&mut self) {
        self.processor.ensure_processing_stopped();
    }
}

/// Adds a note at a frame of the block.
fn push_note(events: &mut EventBuffer, dialect: Notes, note: &NoteEvent, frame: usize) {
    let time = frame as u32;
    // All notes are on the first port and the first channel.
    let key = u16::from(note.pitch);
    let address = Pckn::new(0_u16, 0_u16, key, note.id.unsigned_abs());
    match (dialect, note.change) {
        (Notes::Clap, NoteChange::On { velocity }) => {
            events.push(&NoteOnEvent::new(time, address, velocity.into()));
        }
        (Notes::Clap, NoteChange::Off) => events.push(&NoteOffEvent::new(time, address, 0.0)),
        (Notes::Midi, NoteChange::On { velocity }) => {
            // In MIDI, a velocity of 0 would be the end of a note.
            let velocity = (velocity * 127.0).round().max(1.0) as u8;
            events.push(&MidiEvent::new(time, 0, [0x90, note.pitch, velocity]));
        }
        (Notes::Midi, NoteChange::Off) => {
            events.push(&MidiEvent::new(time, 0, [0x80, note.pitch, 0]));
        }
    }
}

/// Tracks parameter values, including changes that the plugin makes itself.
struct ParamFeedback {
    params: ParamTable<ClapId>,
    /// See [`ClapSlot::edited`].
    edited: Arc<AtomicBool>,
}

impl OutputEventBuffer for ParamFeedback {
    fn try_push(&mut self, event: &UnknownEvent) -> Result<(), TryPushError> {
        if let Some(event) = event.as_event::<ParamValueEvent>()
            && let Some(id) = event.param_id()
            && self.params.set_by_plugin(id.get(), event.value())
        {
            self.edited.store(true, Ordering::Release);
        }
        Ok(())
    }
}

/// Loads a plugin file.
pub(super) fn load_entry(path: &Path) -> Result<PluginEntry, PluginError> {
    // SAFETY: Loading a library runs its code, so this relies on the plugin following
    // the CLAP specification. There is no way to verify that. Every plugin host depends
    // on it, and only files in the plugin folders are loaded.
    unsafe { PluginEntry::load(path) }.map_err(|e| PluginError::LoadFailed(e.to_string()))
}

/// Finds out whether a plugin is an instrument, and whether its inputs and outputs are supported. Has
/// to create an instance for that.
pub(super) fn inspect(
    entry: &PluginEntry,
    mut descriptor: PluginDescriptor,
) -> (PluginDescriptor, Result<(), PluginError>) {
    let supported = instantiate(entry, &descriptor)
        .and_then(|mut instance| find_ports(&mut instance, &mut descriptor));
    (descriptor, supported.map(|_| ()))
}

fn instantiate(
    entry: &PluginEntry,
    descriptor: &PluginDescriptor,
) -> Result<PluginInstance<Host>, PluginError> {
    let load_failed = |e: &dyn std::error::Error| PluginError::LoadFailed(e.to_string());
    let known = descriptors(entry, &descriptor.path);
    if !known.iter().any(|plugin| plugin.id == descriptor.id) {
        return Err(PluginError::NotFound(descriptor.id.clone()));
    }
    let id = CString::new(descriptor.id.as_str()).map_err(|e| load_failed(&e))?;
    let host = HostInfo::new(
        "RustyStudio",
        "RustyStudio",
        env!("CARGO_PKG_REPOSITORY"),
        env!("CARGO_PKG_VERSION"),
    )
    .map_err(|e| load_failed(&e))?;
    PluginInstance::new(
        |_| HostShared::default(),
        |shared| HostMainThread { shared },
        entry,
        &id,
        &host,
    )
    .map_err(|e| load_failed(&e))
}

/// Looks at the ports, and completes the `descriptor` with what they tell about the kind of the plugin.
fn find_ports(
    instance: &mut PluginInstance<Host>,
    descriptor: &mut PluginDescriptor,
) -> Result<Ports, PluginError> {
    let plugin = instance.plugin_handle();
    let Some(extension) = plugin.get_extension::<PluginAudioPorts>() else {
        return Err(PluginError::UnsupportedPorts("no audio ports".into()));
    };
    let channels = |is_input| -> Vec<usize> {
        let mut buffer = AudioPortInfoBuffer::new();
        (0..extension.count(&plugin, is_input))
            .map(|index| {
                extension
                    .get(&plugin, index, is_input, &mut buffer)
                    .map_or(0, |port| port.channel_count as usize)
            })
            .collect()
    };
    let (inputs, outputs) = (channels(true), channels(false));
    let note_ports = plugin.get_extension::<PluginNotePorts>();
    let note_inputs = note_ports.map_or(0, |ports| ports.count(&plugin, true));
    descriptor.is_instrument =
        is_instrument(descriptor.is_instrument, inputs.len(), note_inputs as usize);
    let notes = descriptor.is_instrument.then(|| {
        let mut buffer = NotePortInfoBuffer::new();
        let port = note_ports.and_then(|ports| ports.get(&plugin, 0, true, &mut buffer));
        let dialects = port.map_or(NoteDialects::CLAP, |port| port.supported_dialects);
        match dialects.contains(NoteDialects::CLAP) || !dialects.contains(NoteDialects::MIDI) {
            true => Notes::Clap,
            false => Notes::Midi,
        }
    });
    match (inputs.as_slice(), outputs.as_slice()) {
        (&[inputs @ (1 | 2)], &[outputs @ (1 | 2)]) => Ok(Ports {
            inputs,
            outputs,
            notes,
        }),
        (&[], &[outputs @ (1 | 2)]) if notes.is_some() => Ok(Ports {
            inputs: 0,
            outputs,
            notes,
        }),
        (inputs, outputs) => Err(PluginError::UnsupportedPorts(format!(
            "{} in, {} out",
            describe_ports(inputs),
            describe_ports(outputs)
        ))),
    }
}

/// Lists the channels of each port, such as `2+1` for a stereo and a mono port.
fn describe_ports(channels: &[usize]) -> String {
    if channels.is_empty() {
        return "0".into();
    }
    let channels: Vec<String> = channels.iter().map(usize::to_string).collect();
    channels.join("+")
}

#[cfg(all(test, feature = "test-plugin"))]
mod tests {
    use super::*;
    use crate::plugin::PluginProcessor;
    use crate::plugin::test_delay;
    use crate::plugin::test_plugin::{self, GAIN_ID, PLUGIN_ONLY_ID};

    const BLOCK: usize = 4;

    #[test]
    fn processes_and_changes_parameters() {
        let (mut slot, mut processor) = test_plugin::slot::<2>(48_000, BLOCK);
        let mut out = [9.0; 4];
        processor.process(&[1.0, 0.5], &mut out);
        // The test plugin halves the right side.
        assert_eq!(out, [1.0, 0.5, 0.5, 0.25]);

        slot.set_param(GAIN_ID, 0.5).unwrap();
        processor.process(&[1.0, 0.5], &mut out);
        assert_eq!(out, [0.5, 0.25, 0.25, 0.125]);
        assert_eq!(processor.params().values(), [0.5]);
        assert_eq!(slot.params()[0].current, 0.5);

        processor.stop();
        slot.close(processor);
    }

    #[test]
    fn splits_long_input_into_blocks() {
        let (slot, mut processor) = test_plugin::slot::<2>(48_000, BLOCK);
        let input: Vec<f32> = (0..BLOCK * 2 + 1).map(|i| i as f32).collect();
        let mut out = vec![9.0; input.len() * 2];
        processor.process(&input, &mut out);
        let expected: Vec<f32> = input.iter().flat_map(|s| [*s, *s / 2.0]).collect();
        assert_eq!(out, expected);
        slot.close(processor);
    }

    #[test]
    fn mono_plugins_play_on_both_sides() {
        let (slot, mut processor) = test_plugin::slot::<1>(48_000, BLOCK);
        let mut out = [9.0; 4];
        processor.process(&[1.0, 0.5], &mut out);
        assert_eq!(out, [1.0, 1.0, 0.5, 0.5]);
        slot.close(processor);
    }

    #[test]
    fn both_sides_of_stereo_stay_apart_unless_the_plugin_is_mono() {
        // More than one block.
        let input: Vec<f32> = (0..BLOCK * 2 + 1).flat_map(|i| [i as f32, 100.0]).collect();
        let mut out = vec![9.0; input.len()];
        let (slot, mut processor) = test_plugin::slot::<2>(48_000, BLOCK);
        processor.process_stereo(&input, &mut out);
        let expected: Vec<f32> = (0..BLOCK * 2 + 1).flat_map(|i| [i as f32, 50.0]).collect();
        assert_eq!(out, expected);
        slot.close(processor);

        let (slot, mut processor) = test_plugin::slot::<1>(48_000, BLOCK);
        let mut out = [9.0; 4];
        processor.process_stereo(&[1.0, 0.5, 0.0, 0.5], &mut out);
        assert_eq!(out, [0.75, 0.75, 0.25, 0.25]);
        slot.close(processor);
    }

    #[test]
    fn describes_parameters() {
        let (mut slot, processor) = test_plugin::slot::<2>(48_000, BLOCK);
        let expected = ParamInfo {
            id: GAIN_ID,
            name: "Gain".into(),
            min: 0.0,
            max: 2.0,
            default: 1.0,
            current: 1.0,
            stepped: false,
        };
        // The plugin's read-only parameter is left out.
        assert_eq!(slot.params(), [expected]);
        assert_eq!(
            slot.set_param(PLUGIN_ONLY_ID, 1.0),
            Err(PluginError::UnknownParameter(PLUGIN_ONLY_ID))
        );
        slot.close(processor);
    }

    #[test]
    fn reports_the_latency_if_the_plugin_does() {
        let (mut slot, mut processor) = test_delay::slot(3, 48_000, BLOCK);
        assert_eq!((slot.latency(), processor.latency_samples()), (Some(3), 3));
        // Told while it starts, which is when it may change.
        assert!(slot.update());
        assert!(!slot.update() && !slot.take_restart_request());
        let mut out = [9.0; 8];
        processor.process(&[1.0, 0.5, 0.25, 0.125], &mut out);
        assert_eq!(out, [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0]);

        // It wants another one, and has to be restarted for that.
        slot.set_param(test_delay::DELAY_ID, 1.0).unwrap();
        processor.process(&[0.0; 4], &mut out);
        assert!(!slot.update());
        assert_eq!(slot.latency(), Some(3));
        assert!(slot.take_restart_request() && !slot.take_restart_request());
        let processor = slot.restart(processor).unwrap();
        assert!(slot.update() && !slot.take_restart_request());
        assert_eq!((slot.latency(), processor.latency_samples()), (Some(1), 1));
        slot.close(processor);

        let (mut slot, processor) = test_plugin::slot::<1>(48_000, BLOCK);
        assert_eq!(slot.latency(), None);
        slot.close(processor);
    }

    #[test]
    fn limits_parameters_to_their_range() {
        let (mut slot, mut processor) = test_plugin::slot::<2>(48_000, BLOCK);
        slot.set_param(GAIN_ID, 100.0).unwrap();
        processor.process(&[1.0], &mut [0.0; 2]);
        assert_eq!(processor.params().values(), [2.0]);
        slot.close(processor);
    }

    #[test]
    fn keeps_parameters_when_the_sample_rate_changes() {
        let (mut slot, mut processor) = test_plugin::slot::<2>(48_000, BLOCK);
        slot.set_param(GAIN_ID, 0.5).unwrap();
        processor.process(&[1.0], &mut [0.0; 2]);
        // Still in the queue when the plugin restarts.
        slot.set_param(GAIN_ID, 0.25).unwrap();
        let mut processor = slot.set_sample_rate(processor, 44_100).unwrap();
        assert_eq!(processor.params().values(), [0.5]);

        let mut out = [0.0; 2];
        processor.process(&[1.0], &mut out);
        assert_eq!(out, [0.25, 0.125]);
        assert_eq!(slot.sample_rate(), 44_100);
        slot.close(processor);
    }

    #[test]
    fn automation_replaces_the_manual_value_for_a_while() {
        let (mut slot, mut processor) = test_plugin::slot::<2>(48_000, BLOCK);
        slot.set_param(GAIN_ID, 0.5).unwrap();
        let run = |processor: &mut PluginProcessor, automated: Option<f64>| {
            if let Some(value) = automated {
                processor.automate(GAIN_ID, 0, Some(value));
            }
            let mut out = [0.0; 2];
            processor.process(&[1.0], &mut out);
            out[0]
        };
        assert_eq!(run(&mut processor, None), 0.5);
        assert_eq!(run(&mut processor, Some(1.5)), 1.5);
        assert_eq!(processor.params().values(), [1.5]);
        // Beyond the range of the parameter.
        assert_eq!(run(&mut processor, Some(9.0)), 2.0);
        // What the user does now only counts later.
        slot.set_param(GAIN_ID, 0.25).unwrap();
        assert_eq!(run(&mut processor, Some(1.0)), 1.0);
        assert_eq!(run(&mut processor, None), 0.25);

        // It is not forgotten when the plugin restarts in the meantime.
        run(&mut processor, Some(1.0));
        let mut processor = slot.set_sample_rate(processor, 44_100).unwrap();
        assert_eq!(run(&mut processor, Some(1.5)), 1.5);
        assert_eq!(run(&mut processor, None), 0.25);
        slot.close(processor);
    }

    #[test]
    fn many_changes_are_spread_over_blocks() {
        let (mut slot, mut processor) = test_plugin::slot::<2>(48_000, BLOCK);
        for i in 0..=MAX_CHANGES_PER_BLOCK {
            slot.set_param(GAIN_ID, if i == MAX_CHANGES_PER_BLOCK { 2.0 } else { 0.5 })
                .unwrap();
        }
        processor.process(&[1.0], &mut [0.0; 2]);
        assert_eq!(processor.params().values(), [0.5]);
        processor.process(&[1.0], &mut [0.0; 2]);
        assert_eq!(processor.params().values(), [2.0]);
        slot.close(processor);
    }

    #[test]
    fn rejects_other_port_layouts_and_unknown_plugins() {
        let entry = test_plugin::entry::<6>();
        let mut descriptor = test_plugin::descriptor::<6>();
        assert_eq!(
            inspect(&entry, descriptor.clone()).1,
            Err(PluginError::UnsupportedPorts("6 in, 6 out".into()))
        );
        descriptor.id = "other".into();
        assert_eq!(
            inspect(&entry, descriptor.clone()).1,
            Err(PluginError::NotFound("other".into()))
        );
    }
}
