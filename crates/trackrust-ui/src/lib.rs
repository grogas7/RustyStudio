//! egui/eframe shell, timeline and mixer.
//!
//! The UI sends [`AudioCommand`](trackrust_core::message::AudioCommand)s and displays
//! the telemetry and events it receives. It has no access to the playback engine: this
//! crate does not even depend on `trackrust-io`.

mod app;
mod device_panel;
mod transport;
mod waveform;

pub use app::TrackRustApp;
