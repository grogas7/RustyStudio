//! The windows with the parameters of instruments. Every track can have one, next to those of
//! other tracks. They float above the edit, so that they get along with the mixer and the notes at
//! the bottom.
//!
//! Like the faders and the parameters of plugins, these cannot be undone. While automation has a
//! parameter, its slider shows what automation does. Moving the slider then changes the value that
//! returns afterwards.

use std::collections::BTreeSet;

use egui::{Button, ComboBox, Grid, Id, LayerId, Order, Slider, Ui, Window, vec2};
use trackrust_core::arrangement::Track;
use trackrust_core::automation::AutomationTarget;
use trackrust_core::instrument::{InstrumentKind, InstrumentParamInfo};
use trackrust_core::message::AudioCommand;

use crate::action::Action;
use crate::app::ViewState;
use crate::automation::automation_button;

/// Where the first window opens: above the panel on the left, so that the clips and the automation
/// of the track can still be seen. The entry for saving is right above it.
const PLACE: [f32; 2] = [6.0, 190.0];
/// How far the window of the next track is from it, so that both can be seen.
const NEXT: [f32; 2] = [28.0, 28.0];
const SLIDER_WIDTH: f32 = 190.0;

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
            let (Some(index), Some(track), Some(instrument)) = (index, track, instrument) else {
                return false;
            };
            let mut open = true;
            // Begins again at some point, so that no window is out of sight.
            let shift = (index % 8) as f32;
            Window::new(format!("{} — {}", track.name, instrument.name()))
                .id(window_id(*track_id))
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .default_pos([PLACE[0] + shift * NEXT[0], PLACE[1] + shift * NEXT[1]])
                .show(ui.ctx(), |ui| {
                    show_header(ui, track, instrument, commands);
                    ui.separator();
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
    track: &Track,
    instrument: InstrumentKind,
    commands: &mut Vec<AudioCommand>,
) {
    ui.horizontal(|ui| {
        ComboBox::from_id_salt("instrument")
            .selected_text(instrument.name())
            .width(150.0)
            .show_ui(ui, |ui| {
                commands.extend(choose_instrument(ui, track));
            })
            .response
            .accessible_name("Instrument");
        let params = &track.instrument_params;
        let button = Button::new("Reset to defaults");
        if ui
            .add_enabled(!params.is_default(), button)
            .on_hover_text("Cannot be undone")
            .clicked()
        {
            let changed = instrument.params().iter();
            let changed = changed.filter(|info| params.get(info.id) != Some(info.default));
            commands.extend(changed.map(|info| AudioCommand::SetInstrumentParam {
                track_id: track.id,
                param_id: info.id,
                value: info.default,
            }));
        }
    });
}

/// Lists all instruments. Returns a command if the user chooses another one.
pub(crate) fn choose_instrument(ui: &mut Ui, track: &Track) -> Option<AudioCommand> {
    let mut chosen = None;
    let instruments = InstrumentKind::ALL.into_iter().map(Some);
    for option in [None].into_iter().chain(instruments) {
        let name = option.map_or("No Instrument", InstrumentKind::name);
        let button = Button::new(name).selected(option == track.instrument);
        if ui.add(button).clicked() && option != track.instrument {
            chosen = Some(option);
        }
    }
    chosen.map(|instrument| AudioCommand::SetTrackInstrument {
        track_id: track.id,
        instrument,
    })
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
    let manual = track.instrument_params.get(info.id);
    // What automation does is only shown. The value set by hand returns.
    let shown = view.automated_value(target).or(manual);
    let old = info.limited(shown.unwrap_or(info.default));
    let mut value = old;
    if info.choices.is_empty() {
        ui.spacing_mut().slider_width = SLIDER_WIDTH;
        ui.spacing_mut().interact_size = vec2(74.0, ui.spacing().interact_size.y);
        let slider = Slider::new(&mut value, info.min..=info.max)
            .logarithmic(info.logarithmic)
            .smallest_positive(info.min.max(0.001))
            .custom_formatter(|value, _| format(info, value))
            .custom_parser(|text| parse(info, text));
        ui.add(slider).accessible_name(info.name);
        value = rounded(value);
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
    }
    if value != rounded(old) {
        commands.push(AudioCommand::SetInstrumentParam {
            track_id: track.id,
            param_id: info.id,
            value: info.limited(value),
        });
    }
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
    use trackrust_core::instrument::SynthParams;
    use trackrust_core::instrument::synth::{ATTACK, CUTOFF, GAIN, WAVEFORM};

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
        ] {
            assert_eq!(format(SynthParams::info(param_id).unwrap(), value), text);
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
        ] {
            let typed = parse(SynthParams::info(param_id).unwrap(), text).unwrap();
            assert!((typed - value).abs() < 1e-9, "{text}: {typed}");
        }
        assert_eq!(parse(SynthParams::info(GAIN).unwrap(), "loud"), None);
        assert_eq!((rounded(437.218_309), rounded(0.0)), (437.2, 0.0));
        assert_eq!(rounded(0.012_345_6), 0.012_35);
    }
}
