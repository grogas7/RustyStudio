//! Audio output: device backends, the playback engine, its control thread and sources.

#[cfg(all(windows, feature = "asio"))]
mod asio;
mod backend;
mod control;
mod engine;
mod player;
mod source;
mod wav;

use std::fmt;

use trackrust_core::plugin::PluginError;

#[cfg(all(windows, feature = "asio"))]
pub use asio::AsioBackend;
pub use backend::{AudioBackend, AudioCallback, CpalBackend, render_converted};
pub use control::spawn_control_thread;
pub use engine::{PlaybackEngine, render};
pub use player::Player;
pub use source::Source;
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
    /// The WAV file's sample rate differs from the device's.
    SampleRateMismatch {
        file: u32,
        device: u32,
    },
    PluginError(PluginError),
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
            Self::SampleRateMismatch { file, device } => write!(
                f,
                "the WAV is {file} Hz but the device runs at {device} Hz (resampling is not supported yet)"
            ),
            Self::PluginError(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for AudioError {}

impl From<PluginError> for AudioError {
    fn from(error: PluginError) -> Self {
        Self::PluginError(error)
    }
}
