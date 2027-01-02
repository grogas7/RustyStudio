//! What can go wrong, from the point of view of the whole program.
//!
//! Every module has its own error type, which says exactly what happened and is easy to test.
//! Where a module hands a problem to the user or to the operating system, it becomes a
//! [`RustyStudioError`]:
//!
//! - the control thread, for the result of every command, which ends up as a message in the window,
//! - `main`, which ends the program with it.
//!
//! All of them are values. Nothing in the program is meant to panic, least of all because of a file,
//! a device, or anything that the user does. What still can is listed in
//! `rustystudio-io/tests/audio_path_audit.rs`, as far as the audio thread is concerned.

use std::error::Error;
use std::fmt;
use std::io;

use crate::edit::EditError;
use crate::mixer::{MAX_COMPENSATION_MS, MixerError, SampleRateMismatch};
use crate::plugin::PluginError;
use crate::project::ProjectError;

/// Any error of the program. Its text is the one of the actual error, which is also its
/// [`source`](Error::source).
#[derive(Debug)]
pub enum RustyStudioError {
    /// A device, a file, or a command that cannot be carried out.
    Audio(AudioError),
    /// A plugin that cannot be scanned or loaded.
    Plugin(PluginError),
    /// A project that cannot be opened or saved.
    Project(ProjectError),
    /// The operating system does not let the program do something, such as starting a thread.
    System(io::Error),
    /// The window cannot be opened.
    Window(String),
    /// A part of the program has ended that is needed all the time. That is a bug.
    Stopped(&'static str),
    /// Something that should be impossible. That is a bug as well, but not the end: the program
    /// goes on without it.
    Unexpected(String),
}

impl fmt::Display for RustyStudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Audio(error) => error.fmt(f),
            Self::Plugin(error) => error.fmt(f),
            Self::Project(error) => error.fmt(f),
            Self::System(error) => error.fmt(f),
            Self::Window(reason) => write!(f, "could not open the window: {reason}"),
            Self::Stopped(part) => write!(f, "{part} has stopped unexpectedly"),
            Self::Unexpected(what) => write!(f, "unexpected: {what}"),
        }
    }
}

impl Error for RustyStudioError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Audio(error) => Some(error),
            Self::Plugin(error) => Some(error),
            Self::Project(error) => Some(error),
            Self::System(error) => Some(error),
            Self::Window(_) | Self::Stopped(_) | Self::Unexpected(_) => None,
        }
    }
}

impl From<AudioError> for RustyStudioError {
    fn from(error: AudioError) -> Self {
        Self::Audio(error)
    }
}

impl From<PluginError> for RustyStudioError {
    fn from(error: PluginError) -> Self {
        Self::Plugin(error)
    }
}

impl From<ProjectError> for RustyStudioError {
    fn from(error: ProjectError) -> Self {
        Self::Project(error)
    }
}

impl From<io::Error> for RustyStudioError {
    fn from(error: io::Error) -> Self {
        Self::System(error)
    }
}

/// Everything that can go wrong in the audio layer, which carries out all commands of the
/// user. Part of `rustystudio-io`, but here, so that [`RustyStudioError`] can contain it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioError {
    /// There is no output device, or it was disconnected.
    DeviceNotFound,
    /// The output device that was asked for is not there, but others may be.
    OutputNotFound,
    /// The ASIO driver cannot be changed while the program runs, for the given reason.
    DriverNotChanged(String),
    /// The output goes on at the sample rate that it had before, for the given reason.
    SampleRateNotChanged {
        current: u32,
        reason: String,
    },
    /// The output stream could not be built, started or kept running.
    StreamError(String),
    /// The audio input that was asked for is not there, or was disconnected.
    InputNotFound,
    /// The audio input does not run at the sample rate of the output, and there is no resampling.
    InputSampleRateNotSupported {
        /// The sample rate of the output.
        wanted: u32,
        /// The one that the input is set to.
        default: u32,
    },
    /// The audio input could not be opened, or kept running.
    InputError(String),
    /// Audio could not be recorded, or not all of it.
    RecordingError(String),
    /// The device does not support the requested buffer size.
    BufferSizeNotSupported {
        frames: u32,
    },
    /// The WAV file could not be read or decoded.
    WavDecodeError(String),
    /// A clip's sample rate differs from the device's.
    SampleRateMismatch(SampleRateMismatch),
    TrackNotFound,
    EditError(EditError),
    /// There is no such track or bus, or a limit is reached.
    MixerError(MixerError),
    PluginError(PluginError),
    /// A plugin is not as it was, although the change that removed it was undone.
    PluginNotRestored {
        name: String,
        reason: String,
    },
    /// Plugins delay the sound for longer than the mixer [makes up for](crate::mixer::compensation). Everything
    /// is played nevertheless.
    TooMuchLatency {
        milliseconds: u64,
    },
    /// There is no track to record to.
    NothingArmed,
    /// A MIDI input could not be opened, or was disconnected.
    MidiError(String),
    /// A project could not be opened or saved.
    ProjectError(ProjectError),
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DeviceNotFound => write!(f, "no audio output device is available"),
            Self::OutputNotFound => write!(f, "the output device is not connected"),
            Self::DriverNotChanged(reason) => write!(
                f,
                "could not change the ASIO driver: {reason}. The current one stays in use. \
                 Another device has to be chosen in the ASIO control panel of the driver"
            ),
            Self::SampleRateNotChanged { current, reason } => {
                write!(f, "the sample rate stays at {current} Hz: {reason}")
            }
            Self::StreamError(reason) => write!(f, "audio stream error: {reason}"),
            Self::InputNotFound => write!(f, "the audio input is not connected"),
            Self::InputSampleRateNotSupported { wanted, default } => write!(
                f,
                "the audio input runs at {default} Hz and does not support the {wanted} Hz of the \
                 output. Set both to the same sample rate in the settings of the system"
            ),
            Self::InputError(reason) => write!(f, "audio input error: {reason}"),
            Self::BufferSizeNotSupported { frames } => {
                write!(f, "the device does not support a buffer of {frames} frames")
            }
            Self::WavDecodeError(reason) => write!(f, "could not load WAV: {reason}"),
            Self::SampleRateMismatch(error) => error.fmt(f),
            Self::TrackNotFound => write!(f, "the track does not exist"),
            Self::EditError(error) => error.fmt(f),
            Self::PluginNotRestored { name, reason } => {
                write!(f, "{name} could not be restored completely: {reason}")
            }
            Self::TooMuchLatency { milliseconds } => write!(
                f,
                "the plugins on one path delay the sound by {milliseconds} ms, but RustyStudio only makes up for \
                 {MAX_COMPENSATION_MS} ms. What goes through them is heard too late. Unload one of them, or choose \
                 a setting with less latency in its window"
            ),
            Self::MixerError(error) => error.fmt(f),
            Self::PluginError(error) => error.fmt(f),
            Self::NothingArmed => write!(f, "no track is armed to record audio or MIDI"),
            Self::MidiError(reason) | Self::RecordingError(reason) => reason.fmt(f),
            Self::ProjectError(error) => error.fmt(f),
        }
    }
}

impl Error for AudioError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::SampleRateMismatch(error) => Some(error),
            Self::EditError(error) => Some(error),
            Self::MixerError(error) => Some(error),
            Self::PluginError(error) => Some(error),
            Self::ProjectError(error) => Some(error),
            Self::DeviceNotFound
            | Self::PluginNotRestored { .. }
            | Self::TooMuchLatency { .. }
            | Self::StreamError(_)
            | Self::BufferSizeNotSupported { .. }
            | Self::WavDecodeError(_)
            | Self::TrackNotFound
            | Self::NothingArmed
            | Self::OutputNotFound
            | Self::DriverNotChanged(_)
            | Self::SampleRateNotChanged { .. }
            | Self::InputNotFound
            | Self::InputSampleRateNotSupported { .. }
            | Self::InputError(_)
            | Self::RecordingError(_)
            | Self::MidiError(_) => None,
        }
    }
}

impl From<SampleRateMismatch> for AudioError {
    fn from(error: SampleRateMismatch) -> Self {
        Self::SampleRateMismatch(error)
    }
}

impl From<EditError> for AudioError {
    fn from(error: EditError) -> Self {
        Self::EditError(error)
    }
}

impl From<MixerError> for AudioError {
    fn from(error: MixerError) -> Self {
        Self::MixerError(error)
    }
}

impl From<PluginError> for AudioError {
    fn from(error: PluginError) -> Self {
        Self::PluginError(error)
    }
}

impl From<ProjectError> for AudioError {
    fn from(error: ProjectError) -> Self {
        Self::ProjectError(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_tell_what_is_behind_them() {
        let plugin = PluginError::UnknownParameter(7);
        let text = plugin.to_string();
        let error = RustyStudioError::from(AudioError::from(plugin));
        // The user reads the actual reason, no matter how deep it is.
        assert_eq!(error.to_string(), text);
        let audio = error.source().unwrap();
        let found = audio.source().unwrap().downcast_ref::<PluginError>();
        assert_eq!(found, Some(&PluginError::UnknownParameter(7)));

        let error = RustyStudioError::from(ProjectError::NotAProject);
        assert!(error.source().unwrap().is::<ProjectError>());
        let denied = io::Error::from(io::ErrorKind::PermissionDenied);
        assert!(
            RustyStudioError::from(denied)
                .source()
                .unwrap()
                .is::<io::Error>()
        );
        let error = RustyStudioError::Stopped("the audio control thread");
        assert!(error.source().is_none());
        assert!(error.to_string().contains("audio control thread"));
    }
}
