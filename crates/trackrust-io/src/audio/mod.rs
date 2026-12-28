//! Audio output: device backends, the playback engine and WAV loading.

#[cfg(all(windows, feature = "asio"))]
mod asio;
mod backend;
mod engine;
mod wav;

use std::fmt;

#[cfg(all(windows, feature = "asio"))]
pub use asio::AsioBackend;
pub use backend::{AudioBackend, AudioCallback, CpalBackend, render_converted};
pub use engine::{PlaybackEngine, render};
pub use wav::{WavData, load_wav};

/// Everything that can go wrong in the audio output layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioError {
    /// There is no output device, or it was disconnected.
    DeviceNotFound,
    /// The output stream could not be built, started or kept running.
    StreamError(String),
    /// The device does not support the requested buffer size.
    BufferSizeNotSupported { frames: u32 },
    /// The WAV file could not be read or decoded.
    WavDecodeError(String),
    /// The WAV file's sample rate differs from the device's.
    SampleRateMismatch { file: u32, device: u32 },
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
        }
    }
}

impl std::error::Error for AudioError {}

/// A description of the output device and how it is currently configured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub name: String,
    pub sample_rate: u32,
    pub channels: u16,
    /// Frames per callback. Zero if the host does not reveal it until a stream
    /// has been started.
    pub buffer_size: u32,
    pub backend_name: String,
}
