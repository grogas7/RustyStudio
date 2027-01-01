//! Audio output and input: device backends, the playback engine, its control thread and WAV files.

#[cfg(all(windows, feature = "asio"))]
mod asio;
mod backend;
mod control;
mod engine;
mod input;
mod meter;
mod player;
mod recorder;
mod tone;
mod wav;

#[cfg(all(windows, feature = "asio"))]
pub use asio::AsioBackend;
pub use backend::{AudioBackend, AudioCallback, CpalBackend, render_converted};
pub use control::{StartOptions, spawn_control_thread};
pub use engine::PlaybackEngine;
pub use input::{
    CpalInput, InputBackend, InputCallback, InputReceiver, InputSender, input_channel,
    list_input_devices,
};
pub use meter::{CallbackMeter, CallbackStats, MemoryUse};
pub use player::{AudioInputChange, Player, PluginStatus};
pub use recorder::{RecordReceiver, RecordSender, Recorder, Recording, record_channel};
pub use rustystudio_core::error::AudioError;
pub use rustystudio_core::message::DeviceInfo;
pub use wav::{WavData, load_sample, load_wav};
