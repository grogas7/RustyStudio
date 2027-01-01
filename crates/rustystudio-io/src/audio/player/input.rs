//! Keeps the audio input open that the user has chosen, and in step with the output.
//!
//! The [`input`](crate::audio::input) module explains how the two streams work together. What matters
//! here is when the input has to be opened again: whenever the output has another sample rate or buffer
//! size than before. Any other change of the output does not touch it.
//!
//! If the driver of the output has an input of its own, as with ASIO, all of this is its business: it opens
//! both together. All that happens here is that it gets one end of a queue before that, and the audio callback the
//! other one. The input that the user has chosen has to wait until there is an output again that leaves the
//! choice.

use rustystudio_core::input::{InputDeviceInfo, InputStatus};

use super::Player;
use crate::audio::input::{InputBackend, input_channel};
use crate::audio::{AudioError, AudioInputChange};

/// The audio input of a [`Player`].
#[derive(Default)]
pub(super) struct AudioInput {
    /// The one that the user has chosen. It stays the same if the input cannot be used together with
    /// the current output, so that it is there again with the next one.
    chosen: Option<String>,
    /// Only if it is a device of its own.
    open: Option<OpenInput>,
    /// Whether the audio callback has a queue from the driver of the output.
    is_from_driver: bool,
    /// See [`Player::take_input_change`].
    change: Option<AudioInputChange>,
}

struct OpenInput {
    device: Box<dyn InputBackend>,
    /// The sample rate and buffer size of the output that it was opened for.
    output: (u32, u32),
}

impl Player {
    /// All audio inputs that are devices of their own. This may take a moment.
    pub fn inputs(&self) -> Vec<InputDeviceInfo> {
        self.backends.inputs()
    }

    /// Listens to an audio input by its name, in place of the one that is open. If that is not possible,
    /// there is none. `None` only closes the one that is open.
    ///
    /// While the input comes from the driver of the output, the choice is only kept for later.
    pub fn select_input(&mut self, name: Option<&str>) -> Result<(), AudioError> {
        self.input.chosen = name.map(str::to_owned);
        if self.has_driver_input() {
            return Ok(());
        }
        let result = self.open_input();
        if result.is_err() {
            self.input.chosen = None;
        }
        self.input_changed(&result);
        result
    }

    /// Whether the input has to come from the driver of the output, even if that has no channels for it.
    fn has_driver_input(&self) -> bool {
        self.engine.device_info().driver_inputs.is_some()
    }

    /// Gives the driver of the output the queue for its input, if it has one. To be called before the output
    /// is opened, and always with a new queue: the old one may belong to another driver.
    pub(super) fn connect_driver_input(&mut self) {
        let (sample_rate, buffer_frames) = self.format();
        let channels = self.engine.device_info().driver_inputs;
        let Some(channels) = channels.filter(|channels| *channels > 0) else {
            if std::mem::take(&mut self.input.is_from_driver) {
                self.engine.set_input(None);
                self.input_changed(&Ok(()));
            }
            return;
        };
        // Its buffers can become larger without another queue.
        let (mut sender, receiver) = input_channel(sample_rate / 10, buffer_frames);
        self.engine
            .set_input_callback(Box::new(move |buffer| sender.send(buffer, channels)));
        // There is no reserve: each buffer arrives right before the output needs it.
        self.engine.set_input(Some(receiver));
        self.input.is_from_driver = true;
    }

    /// Opens the input again if the output has changed in a way that matters to it.
    pub(super) fn fit_input(&mut self) {
        if self.has_driver_input() {
            // That has happened already, together with the output.
            let result = self.engine.input_problem().map_or(Ok(()), Err);
            return self.input_changed(&result);
        }
        let is_open = self.input.open.as_ref();
        if self.input.chosen.is_none() || is_open.is_some_and(|open| open.output == self.format()) {
            return;
        }
        let result = self.open_input();
        self.input_changed(&result);
    }

    /// Notices when the input is gone. To be called regularly.
    pub(super) fn update_input(&mut self) {
        self.engine.update_input();
        let open = self.input.open.as_ref();
        if let Some(error) = open.and_then(|open| open.device.failure()) {
            self.input.chosen = None;
            self.close_input();
            self.input_changed(&Err(error));
        }
    }

    /// The sample rate and buffer size of the output.
    fn format(&self) -> (u32, u32) {
        let info = self.engine.device_info();
        (info.sample_rate, info.buffer_size)
    }

    fn open_input(&mut self) -> Result<(), AudioError> {
        // First of all, because it may be the same device.
        self.close_input();
        let Some(name) = &self.input.chosen else {
            return Ok(());
        };
        if self.backend.is_none() {
            return Err(AudioError::DeviceNotFound);
        }
        let output @ (sample_rate, output_frames) = self.format();
        let mut device = self.backends.open_input(name, output_frames)?;
        // The size of its buffers is only known once it runs, and the queue is needed before that. Few
        // devices take more than a tenth of a second.
        let (mut sender, mut receiver) = input_channel(sample_rate / 10, output_frames);
        let channels = device.device_info().channels;
        device.start(
            sample_rate,
            Box::new(move |buffer| sender.send(buffer, channels)),
        )?;
        receiver.keep(device.reserve());
        self.engine.set_input(Some(receiver));
        self.input.open = Some(OpenInput { device, output });
        Ok(())
    }

    /// Closes the input if it is a device of its own.
    pub(super) fn close_input(&mut self) {
        if let Some(mut open) = self.input.open.take() {
            open.device.stop();
            self.engine.set_input(None);
        }
    }

    fn input_changed(&mut self, result: &Result<(), AudioError>) {
        let problem = result.as_ref().err().map(ToString::to_string);
        self.input.change = Some(AudioInputChange {
            input: self.input_status(),
            problem,
        });
    }

    /// The input that is open.
    pub fn input_status(&self) -> Option<InputStatus> {
        let output = self.engine.device_info();
        if let Some(channels) = output.driver_inputs {
            let is_open = self.engine.is_open() && self.engine.input_problem().is_none();
            return (channels > 0 && is_open).then_some(InputStatus {
                name: output.name,
                channels,
                sample_rate: output.sample_rate,
                buffer_frames: output.buffer_size,
            });
        }
        let OpenInput { device, output } = self.input.open.as_ref()?;
        let info = device.device_info();
        Some(InputStatus {
            name: info.name,
            channels: info.channels,
            sample_rate: output.0,
            buffer_frames: device.buffer_frames(),
        })
    }

    /// What has happened to the input since the last call, if anything.
    pub fn take_input_change(&mut self) -> Option<AudioInputChange> {
        self.input.change.take()
    }

    /// How many samples to leave out at the beginning of a recording of the input: as many as the
    /// estimated latency, or what the user has set instead.
    pub fn input_latency(&self) -> usize {
        let (sample_rate, output_frames) = self.format();
        let input_frames = self.input_status().map_or(0, |input| input.buffer_frames);
        let setting = self.project.preferences.input_latency;
        setting.samples(input_frames, output_frames, sample_rate)
    }
}
