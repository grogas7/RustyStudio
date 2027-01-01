//! Device settings: backend, output, buffer size, audio input, and what the devices report.

use egui::{ComboBox, DragValue, Grid, Label, Response, RichText, Sense, Ui, WidgetInfo, vec2};
use rustystudio_core::input::LatencyCompensation;
use rustystudio_core::message::{AudioCommand, BackendKind};

use crate::app::ViewState;
use crate::theme::colors;
use crate::track_controls::paint_level_across;

/// Enough for most names, which Windows makes rather long.
const OUTPUT_WIDTH: f32 = 340.0;

const BUFFER_SIZES: [u32; 5] = [64, 128, 256, 512, 1024];

const METER_WIDTH: f32 = 200.0;

/// Whoever hears the input through loudspeakers next to the microphone will not forget it.
const HEADPHONES: &str = "Tracks that are armed for audio play what the input picks up. \
    Use headphones to avoid feedback.";

pub(crate) fn show(ui: &mut Ui, view: &mut ViewState, commands: &mut Vec<AudioCommand>) {
    let Some((backend, info)) = view.device.clone() else {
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
                        .selectable_label(*option == backend, option.label())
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
        show_outputs(ui, view, backend, &info.name, commands).labelled_by(label);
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

        let label = ui.label("Input device").id;
        show_inputs(ui, view, commands).labelled_by(label);
        ui.end_row();
        if let Some(problem) = &view.input_problem {
            ui.label("");
            let text = RichText::new(problem).color(colors().error_text);
            ui.scope(|ui| {
                // As wide as the fields above.
                ui.set_max_width(OUTPUT_WIDTH);
                ui.add(Label::new(text).wrap());
            });
            ui.end_row();
        }

        ui.label("Input level");
        show_input_level(ui, view);
        ui.end_row();

        let label = ui.label("Input latency compensation").id;
        show_input_latency(ui, view, label);
        ui.end_row();
    });
}

/// None, and all audio inputs. They do not depend on the backend.
fn show_inputs(ui: &mut Ui, view: &ViewState, commands: &mut Vec<AudioCommand>) -> Response {
    let open = view.input.as_ref().map(|input| &*input.name);
    let response = ComboBox::from_id_salt("input device")
        .selected_text(open.unwrap_or("None"))
        .width(OUTPUT_WIDTH)
        .truncate()
        .show_ui(ui, |ui| {
            let names = view.inputs.iter().map(|input| Some(&*input.name));
            for option in [None].into_iter().chain(names) {
                // Also if it is in use already, as with outputs.
                let name = option.unwrap_or("None");
                if ui.selectable_label(option == open, name).clicked() {
                    commands.push(AudioCommand::SetInputDevice {
                        name: option.map(str::to_owned),
                    });
                }
            }
        })
        .response
        .on_hover_text(HEADPHONES);
    if response.clicked() {
        commands.push(AudioCommand::ListInputDevices);
    }
    response
}

/// The level before any track, and what is known about the input.
fn show_input_level(ui: &mut Ui, view: &ViewState) {
    let telemetry = &view.telemetry;
    ui.horizontal(|ui| {
        let (rect, response) = ui.allocate_exact_size(vec2(METER_WIDTH, 8.0), Sense::hover());
        let level = telemetry.input_peak;
        paint_level_across(ui, rect, level);
        response
            .widget_info(|| WidgetInfo::slider(true, f64::from(level), "Level of the audio input"));
        response.on_hover_text(format!(
            "{} samples were missing, {} were dropped",
            telemetry.input_underruns, telemetry.input_dropped
        ));
        ui.weak(match &view.input {
            None => "Off".into(),
            Some(input) if input.channels == 1 => format!("1 channel, {} Hz", input.sample_rate),
            Some(input) => format!(
                "{} channels mixed to one, {} Hz",
                input.channels, input.sample_rate
            ),
        });
    });
}

fn show_input_latency(ui: &mut Ui, view: &mut ViewState, label: egui::Id) {
    const HINT: &str = "What you play while listening arrives later than it was meant to. That much \
        is left out at the beginning of an audio recording, so that its clip is in time. A change \
        applies to the next recording.\n\n\
        Auto only estimates the latency of the buffers, often about 20 ms. USB headsets and the shared \
        mode of WASAPI can add 70 to 80 ms more. Use Manual when recordings land late, with about 98 ms \
        for example.";
    let estimate = view.estimated_input_latency_ms();
    let setting = &mut view.settings.input_latency;
    ui.horizontal(|ui| {
        let is_auto = *setting == LatencyCompensation::Auto;
        ComboBox::from_id_salt("input latency")
            .selected_text(if is_auto { "Auto" } else { "Manual" })
            .show_ui(ui, |ui| {
                if ui.selectable_label(is_auto, "Auto").clicked() {
                    *setting = LatencyCompensation::Auto;
                }
                if ui.selectable_label(!is_auto, "Manual").clicked() && is_auto {
                    // A good value to begin with.
                    *setting = LatencyCompensation::Manual(estimate).limited();
                }
            })
            .response
            .labelled_by(label)
            .on_hover_text(HINT);
        match setting {
            LatencyCompensation::Auto => {
                ui.label(format!("{estimate:.1} ms")).on_hover_text(HINT);
            }
            LatencyCompensation::Manual(ms) => {
                ui.add(
                    DragValue::new(ms)
                        .range(0.0..=LatencyCompensation::MAX_MS)
                        .speed(0.1)
                        .fixed_decimals(1)
                        .suffix(" ms"),
                )
                .accessible_name("Latency of the audio input")
                .on_hover_text(HINT);
            }
        }
        ui.weak("applied to audio recordings");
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
