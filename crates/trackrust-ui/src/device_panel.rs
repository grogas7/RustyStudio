//! Device settings: backend, buffer size, and what the device reports.

use egui::{ComboBox, Grid, Ui};
use trackrust_core::message::{AudioCommand, BackendKind};

use crate::app::ViewState;

const BUFFER_SIZES: [u32; 5] = [64, 128, 256, 512, 1024];

pub(crate) fn show(ui: &mut Ui, view: &ViewState, commands: &mut Vec<AudioCommand>) {
    ui.heading("Device");
    let Some((backend, info)) = &view.device else {
        ui.label("No audio device");
        for backend in BackendKind::ALL {
            if ui.button(format!("Try {}", backend.label())).clicked() {
                commands.push(AudioCommand::SetBackend(*backend));
            }
        }
        return;
    };

    Grid::new("device settings").num_columns(2).show(ui, |ui| {
        let label = ui.label("Backend").id;
        ComboBox::from_id_salt("backend")
            .selected_text(backend.label())
            .show_ui(ui, |ui| {
                for option in BackendKind::ALL {
                    if ui
                        .selectable_label(option == backend, option.label())
                        .clicked()
                    {
                        commands.push(AudioCommand::SetBackend(*option));
                    }
                }
            })
            .response
            .labelled_by(label);
        ui.end_row();

        // Shows the size in use, which may be one that is not offered.
        let current = view.telemetry.buffer_frames;
        let label = ui.label("Buffer size").id;
        ComboBox::from_id_salt("buffer size")
            .selected_text(format!("{current} frames"))
            .show_ui(ui, |ui| {
                for frames in BUFFER_SIZES {
                    if ui
                        .selectable_label(frames == current, format!("{frames} frames"))
                        .clicked()
                    {
                        commands.push(AudioCommand::SetBufferSize(frames));
                    }
                }
            })
            .response
            .labelled_by(label);
        ui.end_row();

        ui.label("Sample rate");
        ui.label(format!("{} Hz", view.telemetry.sample_rate))
            .on_hover_text("Set in the system or driver settings");
        ui.end_row();

        ui.label("Device");
        ui.label(&info.name);
        ui.end_row();
    });
}
