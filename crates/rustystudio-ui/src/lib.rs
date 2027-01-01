//! egui/eframe shell, timeline and mixer.
//!
//! The UI sends [`AudioCommand`](rustystudio_core::message::AudioCommand)s and displays
//! the telemetry and events it receives. It has no access to the playback engine: this
//! crate does not even depend on `rustystudio-io`. Plugins are out of bounds as well: of
//! `rustystudio_core::plugin`, only the descriptions of plugins, parameters and folders may be
//! used.
//!
//! The window has a menu bar and tabs, see [`shell`]. The most important tab is the edit. It
//! consists of the [timeline](timeline) with one row per track and a [toolbar](toolbar) above
//! it, the [panel on the left](left_panel), the [browser] on the right, and the
//! [transport bar](transport). A track's gain, pan, mute, solo and plugin are at the right end
//! of its row, see [`track_controls`], and in its strip in the [`mixer`], which can be shown at
//! the bottom. In the same place, the [`piano_roll`] shows the notes of a MIDI clip. The
//! parameters of instruments are in windows of their own, see [`instrument_panel`]. Below each
//! row there can be a lane for its [`automation`]. The [`editor`] turns what the user does to
//! clips into commands. Everything else that can be asked for, by menu, panel or key, is an
//! [`Action`](action::Action), which the [`app`] carries out. What has to be settled before
//! another project can be opened is up to [`projects`]. The page to begin with is [`welcome`], with the
//! [`recent`] projects and the settings of the audio device. All colours are in the [`theme`], and the
//! [`scheme_editor`] changes them. New versions of the program are offered by
//! [`updates`].

mod action;
mod app;
mod automation;
mod browser;
mod clip;
mod device_panel;
mod editor;
mod effect_chips;
mod icons;
mod instrument_panel;
mod left_panel;
mod mixer;
mod open_plugins;
mod piano_roll;
mod plugin_rack;
mod projects;
mod recent;
mod scheme_editor;
mod settings;
mod settings_page;
mod shell;
mod theme;
mod timeline;
mod toolbar;
mod touch;
mod track_controls;
mod transport;
mod updates;
mod welcome;
mod widgets;

pub use app::RustyStudioApp;
pub use settings::Settings;

/// Tells why the program cannot go on. For when there is no window that could do it.
pub fn show_fatal_error(reason: &str) {
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("RustyStudio")
        .set_description(format!("RustyStudio has to close: {reason}"))
        .show();
}
