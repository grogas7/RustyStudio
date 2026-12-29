//! egui/eframe shell, timeline and mixer.
//!
//! The UI sends [`AudioCommand`](trackrust_core::message::AudioCommand)s and displays
//! the telemetry and events it receives. It has no access to the playback engine: this
//! crate does not even depend on `trackrust-io`. Plugins are out of bounds as well: of
//! `trackrust_core::plugin`, only the descriptions of plugins and parameters may be used.
//!
//! The window consists of a [toolbar](toolbar), the [timeline](timeline) with one row per
//! track, and the [transport bar](transport). A track's gain, pan, mute, solo and plugin are
//! at the right end of its row, see [`track_controls`]. The [`editor`] turns what the user
//! does to clips into commands.

mod app;
mod clip;
mod device_panel;
mod editor;
mod icons;
mod plugin_panel;
mod theme;
mod timeline;
mod toolbar;
mod track_controls;
mod transport;

pub use app::TrackRustApp;
