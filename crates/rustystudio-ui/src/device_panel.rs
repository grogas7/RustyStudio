//! Device settings: backend, output, buffer size, audio input, and what the devices report.
//!
//! There is one panel for all places: the window that the button at the top right opens, and the pages
//! Welcome and Settings. It keeps nothing of its own. What it shows is in the [`ViewState`], which follows the
//! control thread, and what the user does goes there as [`AudioCommand`]s. So all places always show the same.

use egui::{ComboBox, DragValue, Grid, Label, Response, RichText, Sense, Ui, WidgetInfo, vec2};
use rustystudio_core::input::LatencyCompensation;
use rustystudio_core::message::{AudioCommand, BackendKind, DeviceInfo};
use rustystudio_core::mixer::MAX_COMPENSATION_MS;

use crate::app::ViewState;
use crate::theme::colors;
use crate::track_controls::paint_level_across;
use crate::widgets::section;

/// Enough for most names, which Windows makes rather long.
const OUTPUT_WIDTH: f32 = 340.0;

const BUFFER_SIZES: [u32; 5] = [64, 128, 256, 512, 1024];

const METER_WIDTH: f32 = 200.0;

/// Enough for all rates that drivers usually support.
const RATES_HEIGHT: f32 = 340.0;

const NO_DRIVER_INPUTS: &str = "ASIO driver has no input channels";

/// Whoever hears the input through loudspeakers next to the microphone will not forget it.
const HEADPHONES: &str = "Tracks that are armed for audio play what the input picks up. \
    Use headphones to avoid feedback.";

/// The panel with its heading, as a part of a page.
pub(crate) fn show_on_page(ui: &mut Ui, view: &mut ViewState, commands: &mut Vec<AudioCommand>) {
    section(ui, "Audio Devices");
    ui.add_space(8.0);
    ui.spacing_mut().item_spacing.y = 6.0;
    show(ui, view, commands);
}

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
        show_outputs(ui, view, backend, &info, commands).labelled_by(label);
        ui.end_row();

        // Shows the size in use, which may be one that is not offered.
        let current = view.telemetry.buffer_frames;
        let sample_rate = view.telemetry.sample_rate;
        let label = ui.label("Buffer size").id;
        ComboBox::from_id_salt("buffer size")
            .selected_text(buffer_label(current, sample_rate))
            .show_ui(ui, |ui| {
                for frames in BUFFER_SIZES {
                    if ui
                        .selectable_label(frames == current, buffer_label(frames, sample_rate))
                        .clicked()
                    {
                        commands.push(AudioCommand::SetBufferSize(frames));
                    }
                }
            })
            .response
            .labelled_by(label);
        ui.end_row();

        let label = ui.label("Sample rate").id;
        show_sample_rate(ui, sample_rate, &info.sample_rates, commands).labelled_by(label);
        ui.end_row();

        ui.label("Total latency");
        show_total_latency(ui, view);
        ui.end_row();

        match info.driver_inputs {
            None => {
                let label = ui.label("Input device").id;
                show_inputs(ui, view, commands).labelled_by(label);
            }
            Some(channels) => {
                ui.label("Input");
                show_driver_input(ui, &info.name, channels);
            }
        }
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

/// A buffer size, and how long that is.
fn buffer_label(frames: u32, sample_rate: u32) -> String {
    if sample_rate == 0 {
        return format!("{frames} frames");
    }
    let ms = f64::from(frames) / f64::from(sample_rate) * 1000.0;
    format!("{frames} frames ({ms:.1} ms)")
}

/// The sample rate, with those to choose from if the driver leaves the choice.
fn show_sample_rate(
    ui: &mut Ui,
    current: u32,
    rates: &[u32],
    commands: &mut Vec<AudioCommand>,
) -> Response {
    if rates.is_empty() {
        return ui
            .label(format!("{current} Hz"))
            .on_hover_text("Set in the settings of the system");
    }
    ComboBox::from_id_salt("sample rate")
        .height(RATES_HEIGHT)
        .selected_text(format!("{current} Hz"))
        .show_ui(ui, |ui| {
            for rate in rates {
                let is_current = *rate == current;
                if ui
                    .selectable_label(is_current, format!("{rate} Hz"))
                    .clicked()
                {
                    commands.push(AudioCommand::SetSampleRate(*rate));
                }
            }
        })
        .response
        .on_hover_text(
            "Set on the driver, for its input and its output. Clips only play at their own sample rate.",
        )
}

/// Where the input comes from if there is nothing to choose.
fn show_driver_input(ui: &mut Ui, driver: &str, channels: u16) {
    if channels == 0 {
        ui.weak(NO_DRIVER_INPUTS);
        return;
    }
    let text = format!("{driver}, the same driver as the output");
    ui.label(text).on_hover_text(format!(
        "Which devices the driver listens to is set in its own control panel. {HEADPHONES}"
    ));
}

/// None, and all audio inputs that are devices of their own.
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

/// How late everything is heard, and why.
fn show_total_latency(ui: &mut Ui, view: &ViewState) {
    let telemetry = &view.telemetry;
    let (plugins, total) = telemetry.latencies_ms();
    let device = telemetry.latency_ms;
    ui.vertical(|ui| {
        // As wide as the fields above.
        ui.set_max_width(OUTPUT_WIDTH);
        ui.label(format!(
            "{device:.1} ms device + {plugins:.1} ms plugins = {total:.1} ms"
        ))
        .on_hover_text(
            "Everything waits for the track or bus whose plugins take the longest, so that all of them are \
             heard at the same time. What you hear of the audio input waits as well. Recordings are not \
             affected, but if you play along to what you hear, you are that much later.",
        );
        if telemetry.exceeds_compensation() {
            let rate = f64::from(telemetry.sample_rate.max(1));
            let longest = f64::from(telemetry.longest_latency) * 1_000.0 / rate;
            let text = format!(
                "The plugins on one path take {longest:.0} ms. RustyStudio makes up for \
                 {MAX_COMPENSATION_MS} ms at most, so they are heard too late."
            );
            ui.add(Label::new(RichText::new(text).color(colors().error_text)).wrap());
        }
    });
}

fn show_input_latency(ui: &mut Ui, view: &mut ViewState, label: egui::Id) {
    const HINT: &str = "What you play while listening arrives later than it was meant to. That much \
        is left out at the beginning of an audio recording, so that its clip is in time. A change \
        applies to the next recording.\n\n\
        Auto only estimates the latency of the buffers, often about 20 ms. USB headsets and the shared \
        mode of WASAPI can add 70 to 80 ms more. Use Manual when recordings land late, with about 98 ms \
        for example.\n\n\
        The latency of plugins is not in it, see Total latency. If you play along while the mix waits for \
        plugins, add that by hand.";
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

/// The default output, and all others of the backend. `device` is the one in use.
fn show_outputs(
    ui: &mut Ui,
    view: &ViewState,
    backend: BackendKind,
    device: &DeviceInfo,
    commands: &mut Vec<AudioCommand>,
) -> Response {
    let default = backend.default_output_label();
    let chosen = view.output.as_deref();
    let current = &*device.name;
    let text = match chosen {
        Some(name) => name.to_owned(),
        // There is no such thing as a default driver, so the name says everything.
        None if device.driver_inputs.is_some() => current.to_owned(),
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
