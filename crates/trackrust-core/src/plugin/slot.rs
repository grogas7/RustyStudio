//! A loaded plugin of either format.

use std::sync::Arc;

use super::clap::{ClapProcessor, ClapSlot};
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
    /// Whether the last block has left the plugin alone, or has faded out before that.
    is_suspended: bool,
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
        let slot = Self {
            format,
            suspension: Arc::new(Suspension::new()),
        };
        let processor = slot.processor(processor);
        (slot, processor)
    }

    fn processor(&self, format: FormatProcessor) -> Box<PluginProcessor> {
        Box::new(PluginProcessor {
            format,
            suspension: Arc::clone(&self.suspension),
            is_suspended: false,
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

    /// By how many samples the plugin delays the sound, or `None` if it does not say. Only for
    /// display: nothing makes up for it.
    pub fn latency(&mut self) -> Option<u32> {
        match &mut self.format {
            FormatSlot::Clap(slot) => slot.latency(),
            FormatSlot::Vst3(slot) => Some(slot.latency()),
        }
    }

    /// Queues a parameter change for the audio thread. Limits `value` to the parameter's
    /// range.
    pub fn set_param(&mut self, param_id: u32, value: f64) -> Result<(), PluginError> {
        match &mut self.format {
            FormatSlot::Clap(slot) => slot.set_param(param_id, value),
            FormatSlot::Vst3(slot) => slot.set_param(param_id, value),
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
        let (processor, mut result) = match (&mut self.format, processor.format) {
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
        Ok((self.processor(processor), result))
    }

    /// Restarts the plugin at another sample rate. It keeps its parameter values.
    pub fn set_sample_rate(
        &mut self,
        processor: Box<PluginProcessor>,
        sample_rate: u32,
    ) -> Result<Box<PluginProcessor>, PluginError> {
        let processor = match (&mut self.format, processor.format) {
            (FormatSlot::Clap(slot), FormatProcessor::Clap(processor)) => {
                FormatProcessor::Clap(slot.set_sample_rate(processor, sample_rate)?)
            }
            (FormatSlot::Vst3(slot), FormatProcessor::Vst3(processor)) => {
                FormatProcessor::Vst3(slot.set_sample_rate(processor, sample_rate)?)
            }
            _ => return Err(wrong_processor()),
        };
        Ok(self.processor(processor))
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

    /// The values of the first parameters, as of the last block.
    pub fn params(&self) -> ParamSnapshot {
        match &self.format {
            FormatProcessor::Clap(processor) => processor.params(),
            FormatProcessor::Vst3(processor) => processor.params(),
        }
    }

    /// Lets a parameter follow automation in the next block, whatever the user has set. The
    /// value is limited to the parameter's range. To be called again before every block: in the
    /// first block without it, the parameter returns to the value set by hand.
    ///
    /// For the audio thread, like [`process`](Self::process).
    pub fn automate(&mut self, param_id: u32, value: f64) {
        match &mut self.format {
            FormatProcessor::Clap(processor) => processor.automate(param_id, value),
            FormatProcessor::Vst3(processor) => processor.automate(param_id, value),
        }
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
        match &mut self.format {
            FormatProcessor::Clap(processor) => processor.process(input, output),
            FormatProcessor::Vst3(processor) => processor.process(input, output),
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
            processor.automate(GAIN_ID, 0.125);
            assert_eq!(run(&mut processor), [0.125; BLOCK]);
            slot.suspend();
            for _ in 0..3 {
                processor.automate(GAIN_ID, 0.125);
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
}
