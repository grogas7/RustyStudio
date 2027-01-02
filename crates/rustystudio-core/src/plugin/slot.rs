//! A loaded plugin of either format.

use std::sync::Arc;

use super::clap::{ClapProcessor, ClapSlot};
use super::notes::{MAX_NOTE_EVENTS, NoteQueue};
use super::suspension::Suspension;
use super::vst3::{self, Vst3Processor, Vst3Slot};
use super::{
    EditorState, ParamInfo, PluginDescriptor, PluginError, PluginFormat, PluginInput, PluginState,
    PluginStateData,
};
use crate::message::{ParamSnapshot, PluginName};

/// A plugin instance, on the control thread.
///
/// Plugins are tied to the thread that created them, so this is not `Send`. The part that
/// processes audio is a separate [`PluginProcessor`]. Give it back with
/// [`close`](Self::close) at the end, or the plugin is leaked rather than shut down.
pub struct PluginSlot {
    format: FormatSlot,
    suspension: Arc<Suspension>,
}

enum FormatSlot {
    Clap(ClapSlot),
    Vst3(Vst3Slot),
}

/// The audio half of a [`PluginSlot`]. All of its memory is allocated in advance.
pub struct PluginProcessor {
    format: FormatProcessor,
    suspension: Arc<Suspension>,
    /// See [`latency_samples`](Self::latency_samples).
    latency: u32,
    /// Whether the last block has left the plugin alone, or has faded out before that.
    is_suspended: bool,
    /// The notes for the next block of an instrument. Effects have no room for any.
    notes: NoteQueue,
}

enum FormatProcessor {
    Clap(ClapProcessor),
    Vst3(Vst3Processor),
}

impl PluginSlot {
    /// Loads a plugin and prepares it to process blocks of up to `max_block_size` frames.
    /// Allocates everything that the processor needs.
    pub fn new(
        descriptor: &PluginDescriptor,
        sample_rate: u32,
        max_block_size: usize,
    ) -> Result<(Self, Box<PluginProcessor>), PluginError> {
        match descriptor.format {
            PluginFormat::Clap => {
                ClapSlot::new(descriptor, sample_rate, max_block_size).map(Self::from_clap)
            }
            PluginFormat::Vst3 => {
                Vst3Slot::new(descriptor, sample_rate, max_block_size).map(Self::from_vst3)
            }
        }
    }

    pub(super) fn from_clap(
        (slot, processor): (ClapSlot, ClapProcessor),
    ) -> (Self, Box<PluginProcessor>) {
        Self::with(FormatSlot::Clap(slot), FormatProcessor::Clap(processor))
    }

    pub(super) fn from_vst3(
        (slot, processor): (Vst3Slot, Vst3Processor),
    ) -> (Self, Box<PluginProcessor>) {
        Self::with(FormatSlot::Vst3(slot), FormatProcessor::Vst3(processor))
    }

    fn with(format: FormatSlot, processor: FormatProcessor) -> (Self, Box<PluginProcessor>) {
        let mut slot = Self {
            format,
            suspension: Arc::new(Suspension::new()),
        };
        let capacity = match slot.descriptor().is_instrument {
            true => MAX_NOTE_EVENTS,
            false => 0,
        };
        let processor = slot.processor(processor, NoteQueue::new(capacity));
        (slot, processor)
    }

    /// `notes` are those of the previous processor, if there was one, so that the plugin gets the ends
    /// of all that it has begun. Not every plugin forgets them when it is restarted.
    fn processor(&mut self, format: FormatProcessor, mut notes: NoteQueue) -> Box<PluginProcessor> {
        notes.all_notes_off();
        Box::new(PluginProcessor {
            format,
            suspension: Arc::clone(&self.suspension),
            latency: self.latency().unwrap_or(0),
            is_suspended: false,
            notes,
        })
    }

    pub fn descriptor(&self) -> &PluginDescriptor {
        match &self.format {
            FormatSlot::Clap(slot) => slot.descriptor(),
            FormatSlot::Vst3(slot) => slot.descriptor(),
        }
    }

    pub fn sample_rate(&self) -> u32 {
        match &self.format {
            FormatSlot::Clap(slot) => slot.sample_rate(),
            FormatSlot::Vst3(slot) => slot.sample_rate(),
        }
    }

    /// The parameters that the user can change, with their current values.
    pub fn params(&mut self) -> Vec<ParamInfo> {
        match &mut self.format {
            FormatSlot::Clap(slot) => slot.params(),
            FormatSlot::Vst3(slot) => slot.params(),
        }
    }

    /// The current value of a parameter, if there is one with this ID. While it follows automation, that may be
    /// what automation does.
    pub fn param_value(&mut self, param_id: u32) -> Option<f64> {
        match &mut self.format {
            FormatSlot::Clap(slot) => slot.param_value(param_id),
            FormatSlot::Vst3(slot) => slot.param_value(param_id),
        }
    }

    /// By how many samples the plugin delays the sound, or `None` if it does not say. The
    /// [mixer](crate::mixer) makes up for it. It may have changed if [`update`](Self::update) says so.
    pub fn latency(&mut self) -> Option<u32> {
        match &mut self.format {
            FormatSlot::Clap(slot) => slot.latency(),
            FormatSlot::Vst3(slot) => Some(slot.latency()),
        }
    }

    /// Whether the plugin has asked for a [`restart`](Self::restart) since the last call, or since it was
    /// started. CLAP plugins do so if they want another latency. VST3 plugins just have another one then.
    pub fn take_restart_request(&mut self) -> bool {
        match &mut self.format {
            FormatSlot::Clap(slot) => slot.take_restart_request(),
            FormatSlot::Vst3(_) => false,
        }
    }

    /// Queues a parameter change for the audio thread, which applies it at the beginning of the next
    /// block. Limits `value` to the parameter's range.
    pub fn set_param(&mut self, param_id: u32, value: f64) -> Result<(), PluginError> {
        self.send_param(param_id, value, false)
    }

    /// The same for one of many values that follow each other while the user drags a control. The parameter
    /// gets there on a straight line within the block, if it is one that can.
    pub fn glide_param(&mut self, param_id: u32, value: f64) -> Result<(), PluginError> {
        self.send_param(param_id, value, true)
    }

    fn send_param(&mut self, param_id: u32, value: f64, glides: bool) -> Result<(), PluginError> {
        match &mut self.format {
            FormatSlot::Clap(slot) => slot.set_param(param_id, value, glides),
            FormatSlot::Vst3(slot) => slot.set_param(param_id, value, glides),
        }
    }

    /// Does what the plugin and its editor window have asked for since the last call. To be
    /// called regularly. Returns whether [`params`](Self::params), [`latency`](Self::latency) or
    /// [`editor_state`](Self::editor_state) may have changed.
    pub fn update(&mut self) -> bool {
        match &mut self.format {
            FormatSlot::Clap(slot) => slot.update(),
            FormatSlot::Vst3(slot) => slot.update(),
        }
    }

    /// Opens the plugin's own window, or brings it to the front if it is open.
    ///
    /// The window belongs to this thread, which has to handle its messages.
    pub fn open_editor(&mut self) -> Result<(), PluginError> {
        match &mut self.format {
            FormatSlot::Clap(slot) => slot.open_editor(),
            FormatSlot::Vst3(slot) => slot.open_editor(),
        }
    }

    pub fn close_editor(&mut self) {
        match &mut self.format {
            FormatSlot::Clap(slot) => slot.close_editor(),
            FormatSlot::Vst3(slot) => slot.close_editor(),
        }
    }

    pub fn editor_state(&mut self) -> EditorState {
        match &mut self.format {
            FormatSlot::Clap(slot) => slot.editor_state(),
            FormatSlot::Vst3(slot) => slot.editor_state(),
        }
    }

    /// Whether the user has changed something about the plugin in its own window since the last
    /// call. While that is closed, nothing counts: plugins also report changes when they start,
    /// or after their state was restored.
    pub fn take_edited(&mut self) -> bool {
        match &mut self.format {
            FormatSlot::Clap(slot) => slot.take_edited(),
            FormatSlot::Vst3(slot) => slot.take_edited(),
        }
    }

    /// Asks the audio thread to leave the plugin alone, which is silent in the meantime. See
    /// [`is_suspended`](Self::is_suspended).
    pub fn suspend(&self) {
        self.suspension.suspend();
    }

    /// Whether the audio thread has noticed. This takes a few blocks, and forever if there is no
    /// audio.
    pub fn is_suspended(&self) -> bool {
        self.suspension.is_suspended()
    }

    pub fn resume(&self) {
        self.suspension.resume();
    }

    /// Saves everything about the plugin.
    ///
    /// The audio thread must not have the processor at the moment, or the plugin has to be
    /// [suspended](Self::suspend). Otherwise, `is_quiet` has to be false, and this only collects
    /// the values of the parameters, which is always allowed.
    pub fn save_state(&mut self, is_quiet: bool) -> PluginState {
        let native = match &mut self.format {
            _ if !is_quiet => None,
            FormatSlot::Clap(slot) => slot.save_state(),
            FormatSlot::Vst3(slot) => slot.save_state(),
        };
        let manual = if self.is_suspended() {
            self.suspension.manual_values()
        } else {
            Vec::new()
        };
        let data = match native {
            Some(data) => PluginStateData::Native(data),
            None => {
                let params = self.params().into_iter();
                PluginStateData::Params(params.map(|param| (param.id, param.current)).collect())
            }
        };
        PluginState { data, manual }
    }

    /// Brings back what [`save_state`](Self::save_state) has saved. This restarts the plugin.
    ///
    /// If the plugin does not accept the state, it runs as it is, and there is an error in
    /// addition to the processor. If it does not run any more, there is only an error.
    pub fn restore_state(
        &mut self,
        processor: Box<PluginProcessor>,
        state: &PluginState,
    ) -> Result<(Box<PluginProcessor>, Result<(), PluginError>), PluginError> {
        let PluginProcessor { format, notes, .. } = *processor;
        let (processor, mut result) = match (&mut self.format, format) {
            (FormatSlot::Clap(slot), FormatProcessor::Clap(processor)) => {
                let (processor, result) = slot.restore_state(processor, &state.data)?;
                (FormatProcessor::Clap(processor), result)
            }
            (FormatSlot::Vst3(slot), FormatProcessor::Vst3(processor)) => {
                let (processor, result) = slot.restore_state(processor, &state.data)?;
                (FormatProcessor::Vst3(processor), result)
            }
            _ => return Err(wrong_processor()),
        };
        for (param_id, value) in &state.manual {
            result = result.and(self.set_param(*param_id, *value));
        }
        Ok((self.processor(processor, notes), result))
    }

    /// Restarts the plugin at another sample rate. It keeps its parameter values.
    pub fn set_sample_rate(
        &mut self,
        processor: Box<PluginProcessor>,
        sample_rate: u32,
    ) -> Result<Box<PluginProcessor>, PluginError> {
        let PluginProcessor { format, notes, .. } = *processor;
        let processor = match (&mut self.format, format) {
            (FormatSlot::Clap(slot), FormatProcessor::Clap(processor)) => {
                FormatProcessor::Clap(slot.set_sample_rate(processor, sample_rate)?)
            }
            (FormatSlot::Vst3(slot), FormatProcessor::Vst3(processor)) => {
                FormatProcessor::Vst3(slot.set_sample_rate(processor, sample_rate)?)
            }
            _ => return Err(wrong_processor()),
        };
        Ok(self.processor(processor, notes))
    }

    /// Stops the plugin and starts it again, which is when it can change its latency. It keeps its
    /// parameter values.
    pub fn restart(
        &mut self,
        processor: Box<PluginProcessor>,
    ) -> Result<Box<PluginProcessor>, PluginError> {
        self.set_sample_rate(processor, self.sample_rate())
    }

    /// Closes the editor and shuts the plugin down.
    pub fn close(self, processor: Box<PluginProcessor>) {
        match (self.format, processor.format) {
            (FormatSlot::Clap(slot), FormatProcessor::Clap(processor)) => slot.close(processor),
            (FormatSlot::Vst3(slot), FormatProcessor::Vst3(processor)) => slot.close(processor),
            // No player mixes them up. If one did, there would be nothing to shut down in order.
            _ => {}
        }
    }
}

fn wrong_processor() -> PluginError {
    PluginError::ActivationFailed("the processor belongs to another plugin".into())
}

impl PluginProcessor {
    pub fn name(&self) -> PluginName {
        match &self.format {
            FormatProcessor::Clap(processor) => processor.name(),
            FormatProcessor::Vst3(processor) => processor.name(),
        }
    }

    /// By how many samples the plugin delays the sound, as it said on the control thread when it was started.
    /// Zero if it did not say.
    pub fn latency_samples(&self) -> u32 {
        self.latency
    }

    /// The values of the first parameters, as of the last block.
    pub fn params(&self) -> ParamSnapshot {
        match &self.format {
            FormatProcessor::Clap(processor) => processor.params(),
            FormatProcessor::Vst3(processor) => processor.params(),
        }
    }

    /// Lets a parameter follow automation in the next block, whatever the user has set. It gets the value at
    /// the frame `offset` of the block. Or without a value, it returns there to the one set by hand.
    ///
    /// Values are limited to the parameter's range. To be called again before every block, as often as
    /// [`MAX_PARAM_EVENTS`](super::MAX_PARAM_EVENTS) allows: in the first block without it, the parameter
    /// returns to the value set by hand.
    ///
    /// For the audio thread, like [`process`](Self::process).
    pub fn automate(&mut self, param_id: u32, offset: usize, value: Option<f64>) {
        match &mut self.format {
            FormatProcessor::Clap(processor) => processor.automate(param_id, offset, value),
            FormatProcessor::Vst3(processor) => processor.automate(param_id, offset, value),
        }
    }

    /// The ID of a parameter, given its place among the others.
    pub fn param_at(&self, place: usize) -> Option<u32> {
        match &self.format {
            FormatProcessor::Clap(processor) => processor.param_at(place),
            FormatProcessor::Vst3(processor) => processor.param_at(place),
        }
    }

    /// Begins a note of an instrument, at the frame of the next block that [`advance`](Self::advance)
    /// has got to. `velocity` is from 0 to 127. For the audio thread, like everything about notes.
    pub fn note_on(&mut self, pitch: u8, velocity: u8) {
        self.notes.note_on(pitch, velocity);
    }

    pub fn note_off(&mut self, pitch: u8) {
        self.notes.note_off(pitch);
    }

    /// Lets go of all notes that the plugin has got from here.
    pub fn all_notes_off(&mut self) {
        self.notes.all_notes_off();
    }

    /// Goes on by some frames of the next block, so that the notes that follow are later.
    pub fn advance(&mut self, frames: usize) {
        self.notes.advance(frames);
    }

    /// Lets an instrument play its notes, and writes interleaved stereo to `output`.
    pub fn play(&mut self, output: &mut [f32]) {
        self.run(PluginInput::Silence(output.len() / 2), output);
    }

    /// Runs mono `input` through the plugin and writes interleaved stereo to `output`,
    /// which holds two samples per input sample. Every input channel of the plugin gets
    /// the same signal. A mono result goes to both sides, and a failing plugin is silent.
    ///
    /// Runs on the audio thread: it does not allocate, lock, perform I/O or panic. What
    /// the plugin itself does is up to the plugin.
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) {
        self.run(PluginInput::Mono(input), output);
    }

    /// Like [`process`](Self::process) for `input` that is interleaved stereo itself. A plugin
    /// with a mono input gets the average of both sides.
    pub fn process_stereo(&mut self, input: &[f32], output: &mut [f32]) {
        self.run(PluginInput::Stereo(input), output);
    }

    fn run(&mut self, input: PluginInput, output: &mut [f32]) {
        if output.is_empty() {
            // The notes wait for a block that has any frames.
            return self.postpone_params();
        }
        // See the `suspension` module. From the block after the one that fades out until the one
        // that fades in, nothing here touches the plugin.
        match (self.is_suspended, self.suspension.is_wanted()) {
            (false, false) => self.run_plugin(input, output),
            (false, true) => {
                self.run_plugin(input, output);
                fade(output, 1.0, 0.0);
                self.hand_over_manual_values();
                self.is_suspended = true;
            }
            (true, true) => {
                output.fill(0.0);
                self.notes.postpone();
                self.postpone_params();
                self.suspension.count_block();
            }
            (true, false) => {
                self.is_suspended = false;
                self.run_plugin(input, output);
                fade(output, 0.0, 1.0);
            }
        }
    }

    fn run_plugin(&mut self, input: PluginInput, output: &mut [f32]) {
        let notes = self.notes.events();
        match &mut self.format {
            FormatProcessor::Clap(processor) => processor.process(input, notes, output),
            FormatProcessor::Vst3(processor) => processor.process(input, notes, output),
        }
        self.notes.clear();
    }

    fn postpone_params(&mut self) {
        match &mut self.format {
            FormatProcessor::Clap(processor) => processor.postpone_params(),
            FormatProcessor::Vst3(processor) => processor.postpone_params(),
        }
    }

    fn hand_over_manual_values(&self) {
        let suspension = &self.suspension;
        match &self.format {
            FormatProcessor::Clap(processor) => {
                suspension.set_manual_values(processor.manual_values());
            }
            FormatProcessor::Vst3(processor) => {
                suspension.set_manual_values(processor.manual_values());
            }
        }
    }

    /// Tells the plugin that no more blocks will follow for now. To be called on the
    /// audio thread before giving the processor back.
    pub fn stop(&mut self) {
        match &mut self.format {
            FormatProcessor::Clap(processor) => processor.stop(),
            // The control thread does this for VST3, once it has the processor back.
            FormatProcessor::Vst3(_) => {}
        }
    }
}

/// Changes the level of interleaved stereo on a straight line.
fn fade(output: &mut [f32], from: f32, to: f32) {
    let (frames, _) = output.as_chunks_mut::<2>();
    let step = (to - from) / frames.len().max(1) as f32;
    let mut gain = from;
    for frame in frames {
        gain += step;
        for sample in frame {
            *sample *= gain;
        }
    }
}

/// Says goodbye to every plugin file that is still loaded. To be called once all plugins are
/// closed and before the process exits, on the thread that loaded them.
pub fn shut_down() {
    vst3::exit_modules();
}

#[cfg(test)]
mod tests {
    use super::super::is_instrument;
    use super::*;
    use crate::plugin::test_plugin::{self, GAIN_ID};
    use crate::plugin::vst3::test_plugin as vst3_plugin;

    const BLOCK: usize = 4;

    type Loaded = (PluginSlot, Box<PluginProcessor>);

    fn both_formats() -> [Loaded; 2] {
        let clap = test_plugin::slot::<2>(48_000, BLOCK);
        [clap, vst3_plugin::slot(48_000, BLOCK)]
    }

    /// The left side of a block with an input of 1.
    fn run(processor: &mut PluginProcessor) -> [f32; BLOCK] {
        let mut out = [9.0; BLOCK * 2];
        processor.process(&[1.0; BLOCK], &mut out);
        std::array::from_fn(|frame| out[frame * 2])
    }

    fn gain(slot: &mut PluginSlot) -> f64 {
        slot.params()[0].current
    }

    #[test]
    fn states_survive_in_another_instance() {
        for ((mut slot, mut processor), (mut other, other_processor)) in
            both_formats().into_iter().zip(both_formats())
        {
            slot.set_param(GAIN_ID, 0.5).unwrap();
            run(&mut processor);
            let state = slot.save_state(true);
            assert!(matches!(state.data, PluginStateData::Native(_)));
            assert!(state.manual.is_empty());

            let (mut other_processor, result) =
                other.restore_state(other_processor, &state).unwrap();
            assert_eq!(result, Ok(()));
            assert_eq!(gain(&mut other), 0.5);
            // Not even the first block has the old value, and the audio half knows as well.
            assert_eq!(run(&mut other_processor), [0.5; BLOCK]);
            assert_eq!(other_processor.params().values()[0], 0.5);
            assert!(!other.take_edited());
            assert_eq!(other.save_state(true), state);
            slot.close(processor);
            other.close(other_processor);
        }
    }

    #[test]
    fn single_values_are_those_of_all_parameters() {
        for (mut slot, mut processor) in both_formats() {
            slot.set_param(GAIN_ID, 0.25).unwrap();
            run(&mut processor);
            for param in slot.params() {
                assert_eq!(slot.param_value(param.id), Some(param.current));
            }
            assert_eq!(gain(&mut slot), 0.25);
            assert_eq!(slot.param_value(77), None);
            slot.close(processor);
        }
    }

    #[test]
    fn plugins_that_cannot_save_get_their_parameters_back() {
        // The mono version has no state of its own.
        let (mut slot, mut processor) = test_plugin::slot::<1>(48_000, BLOCK);
        slot.set_param(GAIN_ID, 0.25).unwrap();
        run(&mut processor);
        let state = slot.save_state(true);
        assert_eq!(state.data, PluginStateData::Params(vec![(GAIN_ID, 0.25)]));
        let (mut other, other_processor) = test_plugin::slot::<1>(48_000, BLOCK);
        let (mut other_processor, result) = other.restore_state(other_processor, &state).unwrap();
        assert_eq!(result, Ok(()));
        assert_eq!(gain(&mut other), 0.25);
        assert_eq!(run(&mut other_processor), [0.25; BLOCK]);
        slot.close(processor);
        other.close(other_processor);
    }

    #[test]
    fn parameters_work_as_a_state_for_both_formats() {
        for (mut slot, processor) in both_formats() {
            let state = PluginState {
                data: PluginStateData::Params(vec![(GAIN_ID, 0.75)]),
                manual: Vec::new(),
            };
            let (mut processor, result) = slot.restore_state(processor, &state).unwrap();
            assert_eq!(result, Ok(()));
            assert_eq!(run(&mut processor), [0.75; BLOCK]);
            assert_eq!(gain(&mut slot), 0.75);

            // One that the plugin does not have any more does not get in the way of the others.
            let state = PluginState {
                data: PluginStateData::Params(vec![(99, 0.1), (GAIN_ID, 0.5)]),
                manual: Vec::new(),
            };
            let (mut processor, result) = slot.restore_state(processor, &state).unwrap();
            assert_eq!(result, Err(PluginError::StateFailed));
            assert_eq!(run(&mut processor), [0.5; BLOCK]);
            slot.close(processor);
        }
    }

    #[test]
    fn a_plugin_that_rejects_a_state_still_runs() {
        for (mut slot, processor) in both_formats() {
            let state = PluginState {
                data: PluginStateData::Native(vec![1]),
                manual: Vec::new(),
            };
            let (mut processor, result) = slot.restore_state(processor, &state).unwrap();
            assert_eq!(result, Err(PluginError::StateFailed));
            assert_eq!(run(&mut processor), [1.0; BLOCK]);
            slot.close(processor);
        }
    }

    #[test]
    fn a_suspended_plugin_is_silent_and_left_alone() {
        for (mut slot, mut processor) in both_formats() {
            slot.suspend();
            assert!(!slot.is_suspended());
            // Without a click: it fades out, and in again later.
            assert_eq!(run(&mut processor), [0.75, 0.5, 0.25, 0.0]);
            assert!(!slot.is_suspended());
            slot.set_param(GAIN_ID, 0.5).unwrap();
            assert_eq!(run(&mut processor), [0.0; BLOCK]);
            assert!(!slot.is_suspended());
            assert_eq!(run(&mut processor), [0.0; BLOCK]);
            assert!(slot.is_suspended());
            assert_eq!(run(&mut processor), [0.0; BLOCK]);
            // The change waits. Nothing has reached the plugin in the meantime.
            assert_eq!(processor.params().values()[0], 1.0);
            slot.resume();
            assert_eq!(run(&mut processor), [0.125, 0.25, 0.375, 0.5]);
            assert_eq!(run(&mut processor), [0.5; BLOCK]);
            slot.close(processor);
        }
    }

    #[test]
    fn what_the_user_has_set_is_saved_in_place_of_automated_values() {
        for (mut slot, mut processor) in both_formats() {
            slot.set_param(GAIN_ID, 0.5).unwrap();
            processor.automate(GAIN_ID, 0, Some(0.125));
            assert_eq!(run(&mut processor), [0.125; BLOCK]);
            slot.suspend();
            for _ in 0..3 {
                processor.automate(GAIN_ID, 0, Some(0.125));
                run(&mut processor);
            }
            assert!(slot.is_suspended());
            let state = slot.save_state(true);
            slot.resume();
            assert_eq!(state.manual, [(GAIN_ID, 0.5)]);

            let (mut processor, result) = slot.restore_state(processor, &state).unwrap();
            assert_eq!(result, Ok(()));
            assert_eq!(run(&mut processor), [0.5; BLOCK]);
            slot.close(processor);
        }
    }

    #[test]
    fn a_plugin_in_use_only_tells_its_parameters() {
        for (mut slot, processor) in both_formats() {
            let state = slot.save_state(false);
            let PluginStateData::Params(params) = state.data else {
                panic!("asked for its state while processing");
            };
            assert_eq!(params[0], (GAIN_ID, 1.0));
            slot.close(processor);
        }
    }

    fn instruments() -> [Loaded; 3] {
        [
            test_plugin::instrument_slot(48_000, BLOCK),
            test_plugin::instrument_slot_for::<true>(48_000, BLOCK),
            vst3_plugin::instrument_slot(48_000, BLOCK),
        ]
    }

    /// The left side of the next frames.
    fn played(processor: &mut PluginProcessor, frames: usize) -> Vec<f32> {
        let mut out = vec![9.0; frames * 2];
        processor.play(&mut out);
        let (sides, _) = out.as_chunks::<2>();
        assert!(sides.iter().all(|[left, right]| *right == left / 2.0));
        sides.iter().map(|[left, _]| *left).collect()
    }

    /// The level at full velocity, without anybody having touched the parameter.
    fn full(slot: &mut PluginSlot) -> f32 {
        let params = slot.params();
        let named = |name| params.iter().find(|param| param.name == name);
        named("Level").or(named("Gain")).unwrap().current as f32
    }

    #[test]
    fn notes_are_played_exact_to_the_sample() {
        for (mut slot, mut processor) in instruments() {
            assert!(slot.descriptor().is_instrument);
            let full = full(&mut slot);
            assert_eq!(played(&mut processor, 3), [0.0; 3]);
            // Longer than the blocks of the plugin.
            let frames = 2 * BLOCK + 3;
            processor.advance(BLOCK - 1);
            processor.note_on(60, 127);
            processor.advance(BLOCK);
            processor.note_off(60);
            processor.advance(4);
            let mut expected = vec![0.0; frames];
            expected[BLOCK - 1..2 * BLOCK - 1].fill(full);
            assert_eq!(played(&mut processor, frames), expected);

            // From live input: at the start of the next block, and as long as it takes.
            processor.note_on(60, 127);
            processor.note_on(64, 127);
            assert_eq!(played(&mut processor, 0), Vec::<f32>::new());
            assert_eq!(played(&mut processor, 2), [2.0 * full; 2]);
            assert_eq!(played(&mut processor, 2), [2.0 * full; 2]);
            processor.advance(1);
            processor.all_notes_off();
            assert_eq!(played(&mut processor, 3), [2.0 * full, 0.0, 0.0]);
            slot.close(processor);
        }
    }

    /// Nothing may sound forever because the plugin did not get to know that a note has ended.
    #[test]
    fn a_suspended_instrument_does_not_miss_the_ends_of_notes() {
        for (mut slot, mut processor) in instruments() {
            let full = full(&mut slot);
            processor.note_on(60, 127);
            played(&mut processor, 2);
            slot.suspend();
            played(&mut processor, 2);
            processor.note_off(60);
            processor.note_on(62, 127);
            assert_eq!(played(&mut processor, 2), [0.0; 2]);
            processor.note_on(64, 127);
            processor.note_off(64);
            assert_eq!(played(&mut processor, 2), [0.0; 2]);
            slot.resume();
            assert_eq!(played(&mut processor, 2), [0.0; 2]);
            processor.note_on(65, 127);
            assert_eq!(played(&mut processor, 1), [full]);
            slot.close(processor);
        }
    }

    /// Whether the plugin forgets its notes when it is restarted is up to the plugin.
    #[test]
    fn restarted_instruments_let_go_of_their_notes() {
        for (mut slot, mut processor) in instruments() {
            processor.note_on(60, 127);
            played(&mut processor, 2);
            let mut processor = slot.set_sample_rate(processor, 44_100).unwrap();
            assert_eq!(played(&mut processor, 2), [0.0; 2]);
            processor.note_on(60, 127);
            played(&mut processor, 2);
            let state = slot.save_state(true);
            let (mut processor, result) = slot.restore_state(processor, &state).unwrap();
            assert_eq!((result, played(&mut processor, 2)), (Ok(()), vec![0.0; 2]));
            slot.close(processor);
        }
    }

    #[test]
    fn parameters_can_be_automated_by_their_place() {
        let (slot, mut processor) = test_plugin::instrument_slot(48_000, BLOCK);
        processor.note_on(60, 127);
        assert_eq!(played(&mut processor, 1), [0.5]);
        // The level is the second one, although its ID is the lowest.
        let [tone, level] = [0, 1].map(|place| processor.param_at(place).unwrap());
        assert_eq!(processor.param_at(2), None);
        processor.automate(level, 0, Some(0.25));
        processor.automate(tone, 0, Some(1.0));
        assert_eq!(played(&mut processor, 1), [0.25]);
        assert_eq!(processor.params().values(), [1.0, 0.25]);
        assert_eq!(played(&mut processor, 1), [0.5]);
        slot.close(processor);
    }

    /// Notes and new values are in the order of their frames, in a single block and in several.
    #[test]
    fn notes_and_parameters_come_in_their_order() {
        for (slot, mut processor) in [
            test_plugin::instrument_slot(48_000, BLOCK),
            vst3_plugin::instrument_slot(48_000, BLOCK),
        ] {
            let id = match processor.param_at(1) {
                Some(test_plugin::LEVEL_ID) => test_plugin::LEVEL_ID,
                _ => GAIN_ID,
            };
            for (offset, value) in [(0, 0.5), (3, 0.25), (6, 1.0)] {
                processor.automate(id, offset, Some(value));
            }
            processor.advance(2);
            processor.note_on(60, 127);
            processor.advance(4);
            processor.note_on(62, 127);
            processor.advance(1);
            processor.note_off(60);
            let expected = [0.0, 0.0, 0.5, 0.25, 0.25, 0.25, 2.0, 1.0];
            assert_eq!(played(&mut processor, 8), expected);
            slot.close(processor);
        }
    }

    /// While a control is dragged, its values arrive in small steps. The beginning is where the last one ended.
    #[test]
    fn dragged_parameters_glide() {
        let blocks = |loaded: Loaded| {
            let (mut slot, mut processor) = loaded;
            slot.set_param(GAIN_ID, 0.0).unwrap();
            let mut out = vec![0.0; 256];
            processor.process(&[1.0; 128], &mut out);
            assert!(out.iter().all(|sample| *sample == 0.0));
            slot.glide_param(GAIN_ID, 1.0).unwrap();
            processor.process(&[1.0; 128], &mut out);
            let steps: Vec<f32> = out.chunks(64).map(|part| part[0]).collect();
            assert_eq!(steps, [0.25, 0.5, 0.75, 1.0]);
            assert!(out.chunks(64).all(|part| part[62] == part[0]));
            slot.close(processor);
        };
        blocks(crate::plugin::test_delay::slot(0, 48_000, 128));
        blocks(vst3_plugin::slot(48_000, 128));
    }

    /// Effects do not get any notes, and have no room for them.
    #[test]
    fn effects_ignore_notes() {
        for (slot, mut processor) in both_formats() {
            assert!(!slot.descriptor().is_instrument);
            processor.note_on(60, 127);
            processor.note_off(60);
            assert_eq!(processor.notes.events().len(), 0);
            slot.close(processor);
        }
    }

    #[test]
    fn instruments_are_told_from_effects() {
        // An effect that can also get notes, such as Guitar Rig.
        assert!(!is_instrument(false, 1, 1) && !is_instrument(false, 0, 0));
        // One that does not say so, and one with an input for a vocoder.
        assert!(is_instrument(false, 0, 1) && is_instrument(true, 1, 1));
    }
}
