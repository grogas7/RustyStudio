//! Audio output: device backends, the playback engine, its control thread and WAV files.

#[cfg(all(windows, feature = "asio"))]
mod asio;
mod backend;
mod control;
mod engine;
mod meter;
mod player;
mod tone;
mod wav;

#[cfg(all(windows, feature = "asio"))]
pub use asio::AsioBackend;
pub use backend::{AudioBackend, AudioCallback, CpalBackend, render_converted};
pub use control::{StartOptions, spawn_control_thread};
pub use engine::PlaybackEngine;
pub use meter::{CallbackMeter, CallbackStats, MemoryUse};
pub use player::{Player, PluginStatus};
pub use trackrust_core::error::AudioError;
pub use trackrust_core::message::DeviceInfo;
pub use wav::{WavData, load_wav};
