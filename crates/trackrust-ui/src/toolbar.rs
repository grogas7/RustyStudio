//! The bar at the top: importing files, adding tracks, zoom and the audio device.

use egui::{Align, Button, Layout, Ui};
use trackrust_core::message::AudioCommand;

use crate::app::ViewState;
use crate::timeline::Zoom;

/// What the toolbar asks for, apart from the commands.
pub(crate) enum Request {
    ImportWav,
    Zoom(Zoom),
    ToggleDeviceWindow,
}

pub(crate) fn show(
    ui: &mut Ui,
    view: &ViewState,
    commands: &mut Vec<AudioCommand>,
) -> Option<Request> {
    let mut request = None;
    ui.horizontal_centered(|ui| {
        let has_tracks = !view.arrangement.tracks.is_empty();
        if ui
            .add_enabled(has_tracks, Button::new("Import WAV"))
            .on_hover_text("Adds a WAV file to the selected track, at the playhead")
            .clicked()
        {
            request = Some(Request::ImportWav);
        }
        if ui.button("Add Track").clicked() {
            commands.push(AudioCommand::AddTrack);
        }
        ui.separator();
        for (label, name, zoom) in [
            ("−", "Zoom out", Zoom::Out),
            ("+", "Zoom in", Zoom::In),
            ("Fit", "Show the whole arrangement", Zoom::Fit),
        ] {
            let button = Button::new(label).min_size(egui::vec2(26.0, 0.0));
            if ui
                .add(button)
                .accessible_name(name)
                .on_hover_text(name)
                .clicked()
            {
                request = Some(Request::Zoom(zoom));
            }
        }

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let telemetry = &view.telemetry;
            let text = match &view.device {
                Some((backend, _)) => format!(
                    "{}   {} Hz   {:.2} ms",
                    backend.label(),
                    telemetry.sample_rate,
                    telemetry.latency_ms
                ),
                None => "No audio device".into(),
            };
            if ui
                .button(text)
                .on_hover_text("Audio device settings")
                .clicked()
            {
                request = Some(Request::ToggleDeviceWindow);
            }
        });
    });
    request
}
