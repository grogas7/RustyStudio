//! The windows with the parameters of instruments. Every track can have one, next to those of
//! other tracks. They float above the edit, so that they get along with the mixer and the notes at
//! the bottom.
//!
//! While automation has a parameter, its slider shows what automation does. Moving the slider then
//! changes the value that returns afterwards.

use std::collections::BTreeSet;

use egui::{
    Align, Button, ComboBox, Grid, Id, Label, LayerId, Layout, Order, RichText, ScrollArea, Slider,
    Ui, Window, vec2,
};
use rustystudio_core::arrangement::Track;
use rustystudio_core::automation::AutomationTarget;
use rustystudio_core::edit::{EditCommand, MixerEdit};
use rustystudio_core::instrument::{InstrumentKind, InstrumentParamInfo, Sample, plugin_param_id};
use rustystudio_core::message::AudioCommand;
use rustystudio_core::mixer::StripId;
use rustystudio_core::plugin::PluginDescriptor;

use crate::action::Action;
use crate::app::ViewState;
use crate::automation::automation_button;
use crate::piano_roll::{pitch_name, pitch_of};
use crate::plugin_rack::{editor_button, format_value, parse_value};
use crate::theme::colors;
use crate::touch::Movement;

/// Where the first window opens: above the panel on the left, so that the clips and the automation
/// of the track can still be seen. The entry for saving is right above it.
const PLACE: [f32; 2] = [6.0, 190.0];
/// How far the window of the next track is from it, so that both can be seen.
const NEXT: [f32; 2] = [28.0, 28.0];
const SLIDER_WIDTH: f32 = 190.0;

/// For plugins, whose parameters have longer names.
const PLUGIN_WIDTH: f32 = 380.0;
const PLUGIN_NAME_WIDTH: f32 = 150.0;
const PLUGIN_SLIDER_WIDTH: f32 = 110.0;
/// How many parameters are visible at once.
const PLUGIN_ROWS: f32 = 12.0;

/// Which windows are open.
#[derive(Default)]
pub(crate) struct InstrumentPanels {
    /// The IDs of the tracks.
    open: BTreeSet<u64>,
}

impl InstrumentPanels {
    /// Opens the window of a track, or brings it to the front if it is open.
    pub fn open(&mut self, ctx: &egui::Context, track_id: u64) {
        self.open.insert(track_id);
        ctx.move_to_top(LayerId::new(Order::Middle, window_id(track_id)));
    }

    #[cfg(test)]
    pub fn is_open(&self, track_id: u64) -> bool {
        self.open.contains(&track_id)
    }

    /// Shows all windows. Those of tracks without an instrument close.
    pub fn show(
        &mut self,
        ui: &Ui,
        view: &ViewState,
        actions: &mut Vec<Action>,
        commands: &mut Vec<AudioCommand>,
    ) {
        self.open.retain(|track_id| {
            let index = view.arrangement.track_index(*track_id);
            let track = index.and_then(|index| view.arrangement.tracks.get(index));
            let instrument = track.and_then(|track| track.instrument);
            let name = track.and_then(Track::instrument_name);
            let (Some(index), Some(track), Some(instrument), Some(name)) =
                (index, track, instrument, name)
            else {
                return false;
            };
            let mut open = true;
            // Begins again at some point, so that no window is out of sight.
            let shift = (index % 8) as f32;
            Window::new(format!("{} — {name}", track.name))
                .id(window_id(*track_id))
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .default_pos([PLACE[0] + shift * NEXT[0], PLACE[1] + shift * NEXT[1]])
                .show(ui.ctx(), |ui| {
                    show_header(ui, view, track, instrument, commands);
                    ui.separator();
                    match instrument {
                        InstrumentKind::Sampler => {
                            show_sample(ui, track, actions, commands);
                            ui.separator();
                        }
                        InstrumentKind::Plugin => {
                            show_plugin(ui, view, track, actions, commands);
                            return;
                        }
                        InstrumentKind::Synth => {}
                    }
                    Grid::new("parameters").num_columns(3).show(ui, |ui| {
                        for info in instrument.params() {
                            show_param(ui, view, track, info, actions, commands);
                            ui.end_row();
                        }
                    });
                });
            open
        });
    }
}

fn window_id(track_id: u64) -> Id {
    Id::unique("instrument window").with(track_id)
}

fn show_header(
    ui: &mut Ui,
    view: &ViewState,
    track: &Track,
    instrument: InstrumentKind,
    commands: &mut Vec<AudioCommand>,
) {
    ui.horizontal(|ui| {
        ComboBox::from_id_salt("instrument")
            .selected_text(track.instrument_name().unwrap_or_default())
            .width(150.0)
            .truncate()
            .show_ui(ui, |ui| {
                commands.extend(choose_instrument(ui, view, track));
            })
            .response
            .accessible_name("Instrument");
        if instrument == InstrumentKind::Plugin {
            // Only the plugin knows its defaults, so there is no button for these.
            let hint = "Unloads the plugin with its automation";
            if ui.button("Remove instrument").on_hover_text(hint).clicked() {
                commands.push(AudioCommand::SetTrackInstrument {
                    track_id: track.id,
                    instrument: None,
                });
            }
            return;
        }
        let changed = instrument.params().iter();
        let changed = changed.filter(|info| track.instrument_param(info.id) != Some(info.default));
        let button = Button::new("Reset to defaults");
        if ui
            .add_enabled(changed.clone().next().is_some(), button)
            .on_hover_text("Sets all parameters to what they were at first")
            .clicked()
        {
            // All of them are one step to undo.
            let edits = changed.map(|info| {
                EditCommand::from(MixerEdit::SetInstrumentParam {
                    track_id: track.id,
                    param_id: info.id,
                    value: info.default,
                })
            });
            commands.push(AudioCommand::Edit(EditCommand::batch(edits.collect())));
        }
    });
}

/// The file that a sampler plays, and buttons to choose another one or none.
fn show_sample(
    ui: &mut Ui,
    track: &Track,
    actions: &mut Vec<Action>,
    commands: &mut Vec<AudioCommand>,
) {
    let sample = track.sampler.sample.as_ref();
    ui.horizontal(|ui| {
        let hint = "Choose a WAV file";
        if ui.button("Load sample…").on_hover_text(hint).clicked() {
            actions.push(Action::LoadSample(track.id));
        }
        let Some(sample) = sample else {
            ui.weak("No sample loaded");
            return;
        };
        let clear = Button::new("Clear");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.add(clear).on_hover_text("Take the sample out").clicked() {
                commands.push(AudioCommand::ClearSample { track_id: track.id });
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let path = sample.path.display();
                let about = match &sample.audio {
                    Some(audio) => {
                        let channels = match audio.channels {
                            1 => "mono".into(),
                            2 => "stereo".into(),
                            channels => format!("{channels} channels mixed to one"),
                        };
                        let (rate, seconds) = (audio.sample_rate, audio.seconds());
                        format!("{path}\n{channels}, {rate} Hz, {seconds:.2} s")
                    }
                    None => path.to_string(),
                };
                ui.add(Label::new(sample.name()).truncate())
                    .on_hover_text(about);
            });
        });
    });
    if sample.is_some_and(Sample::is_missing) {
        let text = "The sample is missing, so this track is silent. Load it again.";
        ui.colored_label(colors().red, text);
    }
}

/// What there is to know about a plugin, a button for its own window, and its parameters.
fn show_plugin(
    ui: &mut Ui,
    view: &ViewState,
    track: &Track,
    actions: &mut Vec<Action>,
    commands: &mut Vec<AudioCommand>,
) {
    let place = StripId::Instrument(track.id).into();
    let Some(plugin) = view.loaded_plugins.get(&place) else {
        ui.weak("Loading…");
        return;
    };
    let PluginDescriptor {
        format,
        name,
        vendor,
        version,
        ..
    } = &plugin.descriptor;
    ui.horizontal(|ui| {
        ui.set_min_width(PLUGIN_WIDTH);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.strong(name);
            let about = format!("{}, {vendor}, {version}", format.label());
            ui.weak(RichText::new(about).size(11.0));
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            commands.extend(editor_button(ui, plugin.editor, place));
        });
    });
    ui.separator();
    if plugin.params.is_empty() {
        ui.weak("This plugin has no parameters.");
        return;
    }
    // Some plugins have hundreds, so only the visible ones are laid out.
    let height = ui.spacing().interact_size.y;
    let list = ScrollArea::vertical()
        .max_height(PLUGIN_ROWS * (height + ui.spacing().item_spacing.y))
        .auto_shrink([false, true]);
    list.show_rows(ui, height, plugin.params.len(), |ui, places| {
        for place in places {
            // Names may repeat.
            ui.push_id(place, |ui| {
                ui.horizontal(|ui| {
                    show_plugin_param(ui, view, track.id, place, actions, commands);
                });
            });
        }
    });
}

/// The same as [`show_param`] for a parameter of a plugin, which is given by its place.
fn show_plugin_param(
    ui: &mut Ui,
    view: &ViewState,
    track_id: u64,
    place: usize,
    actions: &mut Vec<Action>,
    commands: &mut Vec<AudioCommand>,
) {
    let plugin_place = StripId::Instrument(track_id).into();
    let plugin = view.loaded_plugins.get(&plugin_place);
    let param = plugin.and_then(|plugin| plugin.params.get(place));
    let (Some(param), Some(param_id)) = (param, plugin_param_id(place)) else {
        return;
    };
    let target = AutomationTarget::InstrumentParam { track_id, param_id };
    automation_button(ui, view, target, &param.name, actions);
    let size = vec2(PLUGIN_NAME_WIDTH, ui.spacing().interact_size.y);
    let layout = Layout::left_to_right(Align::Center);
    ui.allocate_ui_with_layout(size, layout, |ui| {
        ui.set_min_size(size);
        ui.add(Label::new(&param.name).truncate());
    });
    // What automation does is only shown. The value set by hand returns.
    let mut value = view.automated_value(target).unwrap_or(param.current);
    ui.spacing_mut().slider_width = PLUGIN_SLIDER_WIDTH;
    ui.spacing_mut().interact_size = vec2(60.0, size.y);
    let slider = Slider::new(&mut value, param.min..=param.max)
        .step_by(if param.stepped { 1.0 } else { 0.0 })
        .update_while_editing(false)
        .custom_formatter(|value, _| format_value(param, value))
        .custom_parser(|text| parse_value(param, text));
    let response = ui.add(slider).accessible_name(&param.name);
    let set = |value| AudioCommand::SetPluginParam {
        place: plugin_place,
        param_id: param.id,
        value,
    };
    Movement::of(&response, response.changed().then_some(value)).send(target, set, commands);
}

/// Lists all instruments: those of the program, and then all plugins. Returns a command if the user
/// chooses another one.
pub(crate) fn choose_instrument(
    ui: &mut Ui,
    view: &ViewState,
    track: &Track,
) -> Option<AudioCommand> {
    let mut chosen = None;
    let instruments = InstrumentKind::BUILT_IN.into_iter().map(Some);
    for option in [None].into_iter().chain(instruments) {
        let name = option.map_or("No Instrument", InstrumentKind::name);
        let button = Button::new(name).selected(option == track.instrument);
        if ui.add(button).clicked() && option != track.instrument {
            chosen = Some(option);
        }
    }
    let track_id = track.id;
    let mut command = chosen.map(|instrument| AudioCommand::SetTrackInstrument {
        track_id,
        instrument,
    });
    let mut plugins = view.plugins_of_kind(true);
    // They cannot be loaded without knowing the sample rate.
    if plugins.is_empty() || view.device.is_none() {
        return command;
    }
    plugins.sort_by_key(|plugin| plugin.name.to_lowercase());
    ui.separator();
    let list = ScrollArea::vertical().max_height(260.0);
    list.show(ui, |ui| {
        for plugin in plugins {
            let current = track.instrument_plugin.as_ref();
            let is_it = |current: &PluginDescriptor| {
                (current.format, &current.id) == (plugin.format, &plugin.id)
            };
            // Some are there in both formats.
            let button = Button::new(&plugin.name)
                .shortcut_text(plugin.format.label())
                .selected(current.is_some_and(is_it));
            let hint = format!("{} {}", plugin.vendor, plugin.version);
            if ui.add(button).on_hover_text(hint).clicked() && !current.is_some_and(is_it) {
                command = Some(AudioCommand::SetInstrumentPlugin {
                    track_id,
                    plugin: plugin.clone(),
                });
            }
        }
    });
    command
}

fn show_param(
    ui: &mut Ui,
    view: &ViewState,
    track: &Track,
    info: &InstrumentParamInfo,
    actions: &mut Vec<Action>,
    commands: &mut Vec<AudioCommand>,
) {
    let target = AutomationTarget::InstrumentParam {
        track_id: track.id,
        param_id: info.id,
    };
    automation_button(ui, view, target, info.name, actions);
    ui.label(info.name);
    let manual = track.instrument_param(info.id);
    // What automation does is only shown. The value set by hand returns.
    let shown = view.automated_value(target).or(manual);
    let old = info.limited(shown.unwrap_or(info.default));
    let mut value = old;
    let movement = if info.choices.is_empty() {
        ui.spacing_mut().slider_width = SLIDER_WIDTH;
        ui.spacing_mut().interact_size = vec2(74.0, ui.spacing().interact_size.y);
        let slider = Slider::new(&mut value, info.min..=info.max)
            .logarithmic(info.logarithmic)
            .smallest_positive(info.min.max(0.001))
            .step_by(if info.stepped { 1.0 } else { 0.0 })
            .update_while_editing(false)
            .custom_formatter(|value, _| format(info, value))
            .custom_parser(|text| parse(info, text));
        let response = ui.add(slider).accessible_name(info.name);
        value = rounded(value);
        Movement::of(&response, None::<f64>)
    } else {
        ComboBox::from_id_salt(info.id)
            .selected_text(format(info, value))
            .width(SLIDER_WIDTH)
            .show_ui(ui, |ui| {
                for (option, name) in (0..).zip(info.choices) {
                    ui.selectable_value(&mut value, f64::from(option), *name);
                }
            })
            .response
            .accessible_name(info.name);
        Movement::default()
    };
    let changed = (value != rounded(old)).then(|| info.limited(value));
    let set = |value| AudioCommand::SetInstrumentParam {
        track_id: track.id,
        param_id: info.id,
        value,
    };
    movement.with(changed).send(target, set, commands);
}

/// More digits than these cannot be told apart, and would only fill project files.
fn rounded(value: f64) -> f64 {
    if value == 0.0 {
        return value;
    }
    let digits = 10.0_f64.powf(3.0 - value.abs().log10().floor());
    (value * digits).round() / digits
}

/// A value of a parameter with its unit, for display.
pub(crate) fn format(info: &InstrumentParamInfo, value: f64) -> String {
    if !info.choices.is_empty() {
        let index = info.limited(value) as usize;
        return info.choices.get(index).copied().unwrap_or_default().into();
    }
    match info.unit {
        "note" => pitch_name(info.limited(value) as u8),
        "s" if value < 0.01 => format!("{:.1} ms", value * 1_000.0),
        "s" if value < 1.0 => format!("{:.0} ms", value * 1_000.0),
        "Hz" if value >= 1_000.0 => format!("{:.2} kHz", value / 1_000.0),
        "Hz" => format!("{value:.0} Hz"),
        "" => format!("{value:.2}"),
        unit => format!("{value:.2} {unit}"),
    }
}

/// The value that the user has typed. A number without a unit is in the one of the parameter.
fn parse(info: &InstrumentParamInfo, text: &str) -> Option<f64> {
    let text = text.trim().to_lowercase();
    if info.unit == "note"
        && let Some(pitch) = pitch_of(&text)
    {
        return Some(pitch.into());
    }
    let number = text.trim_end_matches(|letter: char| letter.is_alphabetic());
    let factor = match (info.unit, text[number.len()..].trim()) {
        ("s", "ms") => 0.001,
        ("Hz", "k" | "khz") => 1_000.0,
        _ => 1.0,
    };
    Some(number.trim().replace(',', ".").parse::<f64>().ok()? * factor)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustystudio_core::instrument::sampler;
    use rustystudio_core::instrument::synth::{ATTACK, CUTOFF, GAIN, WAVEFORM};

    fn info(param_id: u32) -> &'static InstrumentParamInfo {
        InstrumentKind::of_param(param_id).unwrap().1
    }

    #[test]
    fn values_are_shown_with_their_unit() {
        for (param_id, value, text) in [
            (WAVEFORM, 1.0, "Saw"),
            (WAVEFORM, 2.6, "Triangle"),
            (ATTACK, 0.005, "5.0 ms"),
            (ATTACK, 0.25, "250 ms"),
            (ATTACK, 1.5, "1.50 s"),
            (CUTOFF, 440.0, "440 Hz"),
            (CUTOFF, 12_345.0, "12.35 kHz"),
            (GAIN, 0.8, "0.80"),
            (sampler::ROOT_NOTE, 60.0, "C4"),
            (sampler::ROOT_NOTE, 0.0, "C-1"),
            (sampler::RELEASE, 0.05, "50 ms"),
        ] {
            assert_eq!(format(info(param_id), value), text);
        }
    }

    #[test]
    fn values_can_be_typed_with_and_without_a_unit() {
        for (param_id, text, value) in [
            (ATTACK, "5 ms", 0.005),
            (ATTACK, "0.25", 0.25),
            (ATTACK, "1.5s", 1.5),
            (CUTOFF, " 1.2 kHz ", 1_200.0),
            (CUTOFF, "2k", 2_000.0),
            (CUTOFF, "440hz", 440.0),
            (GAIN, "0,5", 0.5),
            (sampler::ROOT_NOTE, "C4", 60.0),
            (sampler::ROOT_NOTE, " f#2 ", 42.0),
            (sampler::ROOT_NOTE, "c-1", 0.0),
            (sampler::ROOT_NOTE, "69", 69.0),
        ] {
            let typed = parse(info(param_id), text).unwrap();
            assert!((typed - value).abs() < 1e-9, "{text}: {typed}");
        }
        assert_eq!(parse(info(GAIN), "loud"), None);
        assert_eq!((rounded(437.218_309), rounded(0.0)), (437.2, 0.0));
        assert_eq!(rounded(0.012_345_6), 0.012_35);
    }
}
