//! Device settings: backend, output, buffer size, and what the device reports.

use egui::{ComboBox, Grid, Response, Ui};
use trackrust_core::message::{AudioCommand, BackendKind};

use crate::app::ViewState;

/// Enough for most names, which Windows makes rather long.
const OUTPUT_WIDTH: f32 = 280.0;

const BUFFER_SIZES: [u32; 5] = [64, 128, 256, 512, 1024];

pub(crate) fn show(ui: &mut Ui, view: &ViewState, commands: &mut Vec<AudioCommand>) {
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

        let label = ui.label("Output device").id;
        show_outputs(ui, view, *backend, &info.name, commands).labelled_by(label);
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
    });
}

/// The default output, and all others of the backend. `current` is the name of the device in use.
fn show_outputs(
    ui: &mut Ui,
    view: &ViewState,
    backend: BackendKind,
    current: &str,
    commands: &mut Vec<AudioCommand>,
) -> Response {
    let default = backend.default_output_label();
    let chosen = view.output.as_deref();
    let text = match chosen {
        Some(name) => name.to_owned(),
        None => format!("{default}: {current}"),
    };
    let response = ComboBox::from_id_salt("output device")
        .selected_text(text)
        .width(OUTPUT_WIDTH)
        .truncate()
        .show_ui(ui, |ui| {
            let names = view.outputs.iter().map(|name| Some(&**name));
            for option in [None].into_iter().chain(names) {
                let name = option.unwrap_or(default);
                // Also if it is in use already, because it may have been lost and come back.
                if ui.selectable_label(option == chosen, name).clicked() {
                    commands.push(AudioCommand::SetOutputDevice {
                        name: option.map(str::to_owned),
                    });
                }
            }
        })
        .response
        .on_hover_text(current);
    if response.clicked() {
        // Something may have been plugged in since the last time.
        commands.push(AudioCommand::ListOutputDevices);
    }
    response
}
