//! Audio output: device backends, the playback engine, its control thread and WAV files.

#[cfg(all(windows, feature = "asio"))]
mod asio;
mod backend;
mod control;
mod engine;
mod player;
mod tone;
mod wav;

use std::fmt;

use trackrust_core::edit::EditError;
use trackrust_core::mixer::{MixerError, SampleRateMismatch};
use trackrust_core::plugin::PluginError;
use trackrust_core::project::ProjectError;

#[cfg(all(windows, feature = "asio"))]
pub use asio::AsioBackend;
pub use backend::{AudioBackend, AudioCallback, CpalBackend, render_converted};
pub use control::{StartOptions, spawn_control_thread};
pub use engine::PlaybackEngine;
pub use player::{Player, PluginStatus};
pub use trackrust_core::message::DeviceInfo;
pub use wav::{WavData, load_wav};

/// Everything that can go wrong in the audio output layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioError {
    /// There is no output device, or it was disconnected.
    DeviceNotFound,
    /// The output stream could not be built, started or kept running.
    StreamError(String),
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
    /// There is no track to record to.
    NothingArmed,
    /// A MIDI input could not be opened, or was disconnected.
    MidiError(String),
    /// A project could not be opened or saved.
    ProjectError(String),
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DeviceNotFound => write!(f, "no audio output device is available"),
            Self::StreamError(reason) => write!(f, "audio stream error: {reason}"),
            Self::BufferSizeNotSupported { frames } => {
                write!(f, "the device does not support a buffer of {frames} frames")
            }
            Self::WavDecodeError(reason) => write!(f, "could not load WAV: {reason}"),
            Self::SampleRateMismatch(error) => error.fmt(f),
            Self::TrackNotFound => write!(f, "the track does not exist"),
            Self::EditError(error) => error.fmt(f),
            Self::MixerError(error) => error.fmt(f),
            Self::PluginError(error) => error.fmt(f),
            Self::NothingArmed => write!(f, "no track is armed to record MIDI"),
            Self::MidiError(reason) | Self::ProjectError(reason) => reason.fmt(f),
        }
    }
}

impl std::error::Error for AudioError {}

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
        Self::ProjectError(error.to_string())
    }
}
