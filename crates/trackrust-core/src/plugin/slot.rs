//! A loaded plugin: [`PluginSlot`] on the control thread and [`PluginProcessor`] on the
//! audio thread.

use std::ffi::CString;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use clack_extensions::audio_ports::{AudioPortInfoBuffer, PluginAudioPorts};
use clack_extensions::params::{
    HostParams, HostParamsImplMainThread, HostParamsImplShared, ParamClearFlags, ParamInfoBuffer,
    ParamInfoFlags, ParamRescanFlags, PluginParams,
};
use clack_host::events::event_types::ParamValueEvent;
use clack_host::events::io::{OutputEventBuffer, TryPushError};
use clack_host::events::{Pckn, UnknownEvent};
use clack_host::prelude::*;

use super::discovery::descriptors;
use super::{ParamInfo, PluginDescriptor, PluginError};
use crate::message::{ParamSnapshot, PluginName};

/// Parameter changes that can wait for the audio thread.
const PARAM_QUEUE_CAPACITY: usize = 1024;

/// Parameter changes handed to the plugin per block. Any more wait for the next block.
const MAX_EVENTS_PER_BLOCK: usize = 128;

/// The callbacks we offer to plugins. They may arrive on any thread, so they only set
/// flags for [`PluginSlot::update`] to act on.
struct Host;

impl HostHandlers for Host {
    type Shared<'a> = HostShared;
    type MainThread<'a> = HostMainThread<'a>;
    type AudioProcessor<'a> = ();

    fn declare_extensions(builder: &mut HostExtensions<Self>, _: &Self::Shared<'_>) {
        builder.register::<HostParams>();
    }
}

#[derive(Default)]
struct HostShared {
    callback_requested: AtomicBool,
    params_changed: AtomicBool,
}

impl SharedHandler<'_> for HostShared {
    // Plugins ask for this after changes such as a new latency or port layout, which are
    // not supported yet.
    fn request_restart(&self) {}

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

struct HostMainThread<'a> {
    shared: &'a HostShared,
}

impl<'a> MainThreadHandler<'a> for HostMainThread<'a> {}

impl HostParamsImplMainThread for HostMainThread<'_> {
    fn rescan(&self, _: ParamRescanFlags) {
        self.shared.params_changed.store(true, Ordering::Release);
    }

    // Would remove automation, which does not exist yet.
    fn clear(&self, _: ClapId, _: ParamClearFlags) {}
}

#[derive(Debug, Clone, Copy)]
struct ParamChange {
    id: ClapId,
    value: f64,
}

/// The channel counts of a plugin's only input and output port, each 1 or 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ports {
    inputs: usize,
    outputs: usize,
}

/// A plugin instance, on the control thread.
///
/// CLAP ties an instance to the thread that created it, so this is not `Send`. The part
/// that processes audio is a separate [`PluginProcessor`]. Give it back with
/// [`close`](Self::close) at the end, or the plugin is leaked rather than shut down.
///
/// Parameter changes reach the processor through a lock-free rtrb queue. It turns them
/// into CLAP input events at the start of the next block. A queue suits this better than
/// one atomic per parameter: the processor sees only what has changed, in order, without
/// searching through what may be thousands of parameters in every block.
pub struct PluginSlot {
    instance: PluginInstance<Host>,
    descriptor: PluginDescriptor,
    ports: Ports,
    sample_rate: u32,
    max_block_size: usize,
    changes: rtrb::Producer<ParamChange>,
}

impl PluginSlot {
    /// Loads a plugin and prepares it to process blocks of up to `max_block_size` frames.
    /// Allocates everything that the processor needs.
    pub fn new(
        descriptor: &PluginDescriptor,
        sample_rate: u32,
        max_block_size: usize,
    ) -> Result<(Self, Box<PluginProcessor>), PluginError> {
        let entry = load_entry(&descriptor.path)?;
        Self::from_entry(&entry, descriptor, sample_rate, max_block_size)
    }

    /// Like [`new`](Self::new), for a plugin file that is already loaded.
    pub(super) fn from_entry(
        entry: &PluginEntry,
        descriptor: &PluginDescriptor,
        sample_rate: u32,
        max_block_size: usize,
    ) -> Result<(Self, Box<PluginProcessor>), PluginError> {
        let mut instance = instantiate(entry, descriptor)?;
        let ports = find_ports(&mut instance)?;
        let mut slot = Self {
            instance,
            descriptor: descriptor.clone(),
            ports,
            sample_rate,
            max_block_size: max_block_size.max(1),
            // Replaced by `activate`.
            changes: rtrb::RingBuffer::new(0).0,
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

    /// Queues a parameter change for the audio thread. Limits `value` to the parameter's
    /// range.
    pub fn set_param(&mut self, param_id: u32, value: f64) -> Result<(), PluginError> {
        let param = self
            .params()
            .into_iter()
            .find(|param| param.id == param_id)
            .ok_or(PluginError::UnknownParameter(param_id))?;
        let id = ClapId::from_raw(param_id).ok_or(PluginError::UnknownParameter(param_id))?;
        // Unlike `clamp`, this cannot panic if a plugin reports an invalid range.
        let value = value.max(param.min).min(param.max);
        self.changes
            .push(ParamChange { id, value })
            .map_err(|_| PluginError::ParameterQueueFull)
    }

    /// Does what the plugin has asked for since the last call. To be called regularly.
    /// Returns whether [`params`](Self::params) may have changed.
    pub fn update(&mut self) -> bool {
        let take = |flag: fn(&HostShared) -> &AtomicBool, instance: &PluginInstance<Host>| {
            instance.access_shared_handler(|shared| flag(shared).swap(false, Ordering::AcqRel))
        };
        if take(|shared| &shared.callback_requested, &self.instance) {
            self.instance.call_on_main_thread_callback();
        }
        take(|shared| &shared.params_changed, &self.instance)
    }

    /// Restarts the plugin at another sample rate. It keeps its parameter values.
    pub fn set_sample_rate(
        &mut self,
        mut processor: Box<PluginProcessor>,
        sample_rate: u32,
    ) -> Result<Box<PluginProcessor>, PluginError> {
        let mut pending = Vec::new();
        while let Ok(change) = processor.changes.pop() {
            pending.push(change);
        }
        self.instance.deactivate(processor.processor.into_stopped());
        self.sample_rate = sample_rate;
        let processor = self.activate()?;
        for change in pending {
            // Has the same capacity as the queue it came from.
            let _ = self.changes.push(change);
        }
        Ok(processor)
    }

    /// Shuts the plugin down.
    pub fn close(mut self, processor: Box<PluginProcessor>) {
        self.instance.deactivate(processor.processor.into_stopped());
    }

    fn activate(&mut self) -> Result<Box<PluginProcessor>, PluginError> {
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

        let (changes, change_receiver) = rtrb::RingBuffer::new(PARAM_QUEUE_CAPACITY);
        self.changes = changes;
        Ok(Box::new(PluginProcessor {
            processor: processor.into(),
            name: PluginName::new(&self.descriptor.name),
            max_block_size: self.max_block_size,
            input_ports: AudioPorts::with_capacity(self.ports.inputs, 1),
            output_ports: AudioPorts::with_capacity(self.ports.outputs, 1),
            input: vec![0.0; self.max_block_size * self.ports.inputs],
            output: vec![0.0; self.max_block_size * self.ports.outputs],
            changes: change_receiver,
            events: EventBuffer::with_capacity(MAX_EVENTS_PER_BLOCK),
            feedback: ParamFeedback {
                values: ParamSnapshot::new(params.iter().map(|param| param.current)),
                ids: params
                    .iter()
                    .take(ParamSnapshot::CAPACITY)
                    .map(|param| param.id)
                    .collect(),
            },
            steady_time: 0,
        }))
    }
}

/// The audio half of a [`PluginSlot`]. All of its memory is allocated in advance.
pub struct PluginProcessor {
    processor: PluginAudioProcessor<Host>,
    name: PluginName,
    max_block_size: usize,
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

impl PluginProcessor {
    pub fn name(&self) -> PluginName {
        self.name
    }

    /// The values of the first parameters, as of the last block.
    pub fn params(&self) -> ParamSnapshot {
        self.feedback.values
    }

    /// Runs mono `input` through the plugin and writes interleaved stereo to `output`,
    /// which holds two samples per input sample. Every input channel of the plugin gets
    /// the same signal. A mono result goes to both sides, and a failing plugin is silent.
    ///
    /// Runs on the audio thread: it does not allocate, lock, perform I/O or panic. What
    /// the plugin itself does is up to the plugin.
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) {
        let blocks = input.chunks(self.max_block_size);
        for (input, output) in blocks.zip(output.chunks_mut(self.max_block_size * 2)) {
            if self.process_block(input).is_none() {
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
    }

    /// Processes one block into `self.output`. Returns `None` if the plugin fails.
    fn process_block(&mut self, input: &[f32]) -> Option<()> {
        let frames = input.len();
        for channel in self.input.chunks_mut(self.max_block_size) {
            channel.get_mut(..frames)?.copy_from_slice(input);
        }
        self.output.fill(0.0);

        // Stays within the capacity of `events`, so pushing does not allocate.
        self.events.clear();
        while self.events.len() < MAX_EVENTS_PER_BLOCK as u32 {
            let Ok(ParamChange { id, value }) = self.changes.pop() else {
                break;
            };
            let event = ParamValueEvent::new(0, id, Pckn::match_all(), value);
            self.events.push(&event);
            self.feedback.set(id, value);
        }

        let inputs = self.input_ports.with_input_buffers([AudioPortBuffer {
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
        }]);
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

/// Tracks parameter values, including changes that the plugin makes itself.
struct ParamFeedback {
    values: ParamSnapshot,
    /// The ID for each of `values`.
    ids: Vec<u32>,
}

impl ParamFeedback {
    fn set(&mut self, id: ClapId, value: f64) {
        if let Some(index) = self.ids.iter().position(|other| *other == id.get()) {
            self.values.set(index, value);
        }
    }
}

impl OutputEventBuffer for ParamFeedback {
    fn try_push(&mut self, event: &UnknownEvent) -> Result<(), TryPushError> {
        if let Some(event) = event.as_event::<ParamValueEvent>()
            && let Some(id) = event.param_id()
        {
            self.set(id, event.value());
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

/// Whether the plugin's inputs and outputs are supported. Has to create an instance to
/// find out.
pub(super) fn check_ports(
    entry: &PluginEntry,
    descriptor: &PluginDescriptor,
) -> Result<(), PluginError> {
    find_ports(&mut instantiate(entry, descriptor)?).map(|_| ())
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
        "TrackRust",
        "TrackRust",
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

fn find_ports(instance: &mut PluginInstance<Host>) -> Result<Ports, PluginError> {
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
    match (channels(true).as_slice(), channels(false).as_slice()) {
        (&[inputs @ (1 | 2)], &[outputs @ (1 | 2)]) => Ok(Ports { inputs, outputs }),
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
    fn many_changes_are_spread_over_blocks() {
        let (mut slot, mut processor) = test_plugin::slot::<2>(48_000, BLOCK);
        for i in 0..=MAX_EVENTS_PER_BLOCK {
            slot.set_param(GAIN_ID, if i == MAX_EVENTS_PER_BLOCK { 2.0 } else { 0.5 })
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
            check_ports(&entry, &descriptor),
            Err(PluginError::UnsupportedPorts("6 in, 6 out".into()))
        );
        descriptor.id = "other".into();
        assert_eq!(
            check_ports(&entry, &descriptor),
            Err(PluginError::NotFound("other".into()))
        );
    }
}
