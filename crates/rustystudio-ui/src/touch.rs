//! What the user does to a fader, a slider or a number: takes hold of it, moves it and lets go.
//!
//! The control thread has to know when a movement begins and ends, because all of it is one step to undo,
//! and because automation can be recorded like that. A value that is typed, or chosen with a click, has
//! neither. It is a step of its own.

use egui::Response;
use rustystudio_core::automation::AutomationTarget;
use rustystudio_core::message::AudioCommand;

/// What has happened to a control in this frame.
#[must_use]
#[derive(Debug, Clone, Copy)]
pub(crate) struct Movement<T> {
    value: Option<T>,
    began: bool,
    ended: bool,
    /// Whether a double click has reset it. The first of the two clicks has changed the value already, so
    /// both of them belong together.
    reset: bool,
}

/// Nothing has happened.
impl<T> Default for Movement<T> {
    fn default() -> Self {
        Self {
            value: None,
            began: false,
            ended: false,
            reset: false,
        }
    }
}

impl<T> Movement<T> {
    /// `value` is the new one, if the user changes it.
    pub fn of(response: &Response, value: Option<T>) -> Self {
        Self {
            began: response.drag_started(),
            ended: response.drag_stopped(),
            reset: response.double_clicked() && value.is_some(),
            value,
        }
    }

    /// The same movement, if there is one, or else another one for the same value.
    pub fn or(self, other: Self) -> Self {
        let is_at_rest = self.value.is_none() && !self.began && !self.ended;
        if is_at_rest { other } else { self }
    }

    /// The same movement with another value.
    pub fn with(self, value: Option<T>) -> Self {
        Self { value, ..self }
    }

    /// Sends what has happened to `target`. `command` sets its value.
    pub fn send(
        self,
        target: AutomationTarget,
        command: impl FnOnce(T) -> AudioCommand,
        commands: &mut Vec<AudioCommand>,
    ) {
        if self.began || self.reset {
            commands.push(AudioCommand::TouchControl {
                target,
                again: self.reset,
            });
        }
        commands.extend(self.value.map(command));
        if self.ended || self.reset {
            commands.push(AudioCommand::ReleaseControl);
        }
    }
}
