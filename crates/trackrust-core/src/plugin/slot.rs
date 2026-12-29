//! A loaded plugin of either format.

use super::clap::{ClapProcessor, ClapSlot};
use super::vst3::{self, Vst3Processor, Vst3Slot};
use super::{EditorState, ParamInfo, PluginDescriptor, PluginError, PluginFormat, PluginInput};
use crate::message::{ParamSnapshot, PluginName};

/// A plugin instance, on the control thread.
///
/// Plugins are tied to the thread that created them, so this is not `Send`. The part that
/// processes audio is a separate [`PluginProcessor`]. Give it back with
/// [`close`](Self::close) at the end, or the plugin is leaked rather than shut down.
pub enum PluginSlot {
    Clap(ClapSlot),
    Vst3(Vst3Slot),
}

/// The audio half of a [`PluginSlot`]. All of its memory is allocated in advance.
pub enum PluginProcessor {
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
        (Self::Clap(slot), Box::new(PluginProcessor::Clap(processor)))
    }

    pub(super) fn from_vst3(
        (slot, processor): (Vst3Slot, Vst3Processor),
    ) -> (Self, Box<PluginProcessor>) {
        (Self::Vst3(slot), Box::new(PluginProcessor::Vst3(processor)))
    }

    pub fn descriptor(&self) -> &PluginDescriptor {
        match self {
            Self::Clap(slot) => slot.descriptor(),
            Self::Vst3(slot) => slot.descriptor(),
        }
    }

    pub fn sample_rate(&self) -> u32 {
        match self {
            Self::Clap(slot) => slot.sample_rate(),
            Self::Vst3(slot) => slot.sample_rate(),
        }
    }

    /// The parameters that the user can change, with their current values.
    pub fn params(&mut self) -> Vec<ParamInfo> {
        match self {
            Self::Clap(slot) => slot.params(),
            Self::Vst3(slot) => slot.params(),
        }
    }

    /// Queues a parameter change for the audio thread. Limits `value` to the parameter's
    /// range.
    pub fn set_param(&mut self, param_id: u32, value: f64) -> Result<(), PluginError> {
        match self {
            Self::Clap(slot) => slot.set_param(param_id, value),
            Self::Vst3(slot) => slot.set_param(param_id, value),
        }
    }

    /// Does what the plugin and its editor window have asked for since the last call. To be
    /// called regularly. Returns whether [`params`](Self::params) or
    /// [`editor_state`](Self::editor_state) may have changed.
    pub fn update(&mut self) -> bool {
        match self {
            Self::Clap(slot) => slot.update(),
            Self::Vst3(slot) => slot.update(),
        }
    }

    /// Opens the plugin's own window, or brings it to the front if it is open.
    ///
    /// The window belongs to this thread, which has to handle its messages.
    pub fn open_editor(&mut self) -> Result<(), PluginError> {
        match self {
            Self::Clap(slot) => slot.open_editor(),
            Self::Vst3(slot) => slot.open_editor(),
        }
    }

    pub fn close_editor(&mut self) {
        match self {
            Self::Clap(slot) => slot.close_editor(),
            Self::Vst3(slot) => slot.close_editor(),
        }
    }

    pub fn editor_state(&mut self) -> EditorState {
        match self {
            Self::Clap(slot) => slot.editor_state(),
            Self::Vst3(slot) => slot.editor_state(),
        }
    }

    /// Restarts the plugin at another sample rate. It keeps its parameter values.
    pub fn set_sample_rate(
        &mut self,
        processor: Box<PluginProcessor>,
        sample_rate: u32,
    ) -> Result<Box<PluginProcessor>, PluginError> {
        let processor = match (self, *processor) {
            (Self::Clap(slot), PluginProcessor::Clap(processor)) => {
                PluginProcessor::Clap(slot.set_sample_rate(processor, sample_rate)?)
            }
            (Self::Vst3(slot), PluginProcessor::Vst3(processor)) => {
                PluginProcessor::Vst3(slot.set_sample_rate(processor, sample_rate)?)
            }
            _ => return Err(wrong_processor()),
        };
        Ok(Box::new(processor))
    }

    /// Closes the editor and shuts the plugin down.
    pub fn close(self, processor: Box<PluginProcessor>) {
        match (self, *processor) {
            (Self::Clap(slot), PluginProcessor::Clap(processor)) => slot.close(processor),
            (Self::Vst3(slot), PluginProcessor::Vst3(processor)) => slot.close(processor),
            _ => debug_assert!(false, "{}", wrong_processor()),
        }
    }
}

fn wrong_processor() -> PluginError {
    PluginError::ActivationFailed("the processor belongs to another plugin".into())
}

impl PluginProcessor {
    pub fn name(&self) -> PluginName {
        match self {
            Self::Clap(processor) => processor.name(),
            Self::Vst3(processor) => processor.name(),
        }
    }

    /// The values of the first parameters, as of the last block.
    pub fn params(&self) -> ParamSnapshot {
        match self {
            Self::Clap(processor) => processor.params(),
            Self::Vst3(processor) => processor.params(),
        }
    }

    /// Lets a parameter follow automation in the next block, whatever the user has set. The
    /// value is limited to the parameter's range. To be called again before every block: in the
    /// first block without it, the parameter returns to the value set by hand.
    ///
    /// For the audio thread, like [`process`](Self::process).
    pub fn automate(&mut self, param_id: u32, value: f64) {
        match self {
            Self::Clap(processor) => processor.automate(param_id, value),
            Self::Vst3(processor) => processor.automate(param_id, value),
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
        match self {
            Self::Clap(processor) => processor.process(input, output),
            Self::Vst3(processor) => processor.process(input, output),
        }
    }

    /// Tells the plugin that no more blocks will follow for now. To be called on the
    /// audio thread before giving the processor back.
    pub fn stop(&mut self) {
        match self {
            Self::Clap(processor) => processor.stop(),
            // The control thread does this for VST3, once it has the processor back.
            Self::Vst3(_) => {}
        }
    }
}

/// Says goodbye to every plugin file that is still loaded. To be called once all plugins are
/// closed and before the process exits, on the thread that loaded them.
pub fn shut_down() {
    vst3::exit_modules();
}
