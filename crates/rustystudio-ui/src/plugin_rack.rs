//! The panel with all plugins in use: a card for each effect of every track and bus, with its delay,
//! and the parameters of the selected one below its card. Those that are instruments have a card as well,
//! but their parameters are in the window of the [instrument](crate::instrument_panel).
//!
//! Only one card is open, because the audio thread reports the values of one plugin at a time.
//! While automation has a parameter, its slider shows what automation does. Moving the slider then
//! changes the value that returns afterwards.

use egui::{
    Align, Button, DragValue, FontId, Frame, Id, Label, Layout, Margin, RichText, ScrollArea,
    Sense, Slider, Stroke, Ui, UiBuilder, pos2, vec2,
};
use rustystudio_core::automation::AutomationTarget;
use rustystudio_core::message::{AudioCommand, Telemetry};
use rustystudio_core::mixer::{MAX_COMPENSATION_MS, PluginPlace, StripId};
use rustystudio_core::plugin::{EditorState, ParamInfo};

use crate::action::Action;
use crate::app::{LoadedPlugin, ViewState};
use crate::automation::automation_button;
use crate::shell::Pane;
use crate::theme::colors;
use crate::touch::Movement;
use crate::widgets::icon;

pub(crate) const WIDTH: f32 = 300.0;

const HEADER_HEIGHT: f32 = 26.0;
const TITLE_HEIGHT: f32 = 31.0;
const ROW_HEIGHT: f32 = 23.0;
const SLIDER_WIDTH: f32 = 84.0;
const VALUE_WIDTH: f32 = 54.0;
const BUTTON_WIDTH: f32 = 20.0;
const SPACING: f32 = 6.0;

/// What stays the same from one frame to the next.
#[derive(Default)]
pub(crate) struct PluginRack {
    /// Whether to scroll to the card of the selected effect in the next frame.
    reveal: bool,
}

impl PluginRack {
    pub fn reveal(&mut self) {
        self.reveal = true;
    }

    /// `selected` is the effect whose card is open.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        view: &mut ViewState,
        selected: Option<PluginPlace>,
        actions: &mut Vec<Action>,
        commands: &mut Vec<AudioCommand>,
    ) {
        let places = view.arrangement.plugin_places();
        let is_loaded = |place: &PluginPlace| view.loaded_plugins.contains_key(place);
        let places: Vec<PluginPlace> = places.filter(is_loaded).collect();

        show_header(ui, places.len(), &view.telemetry, actions);
        let reveal = std::mem::take(&mut self.reveal);
        let margin = Margin::symmetric(6, 4);
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            Frame::new().inner_margin(margin).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 5.0;
                if places.is_empty() {
                    ui.weak(
                        "No plugins are loaded. Double-click one in the browser to load it on the \
                         selected track or bus.",
                    );
                }
                for place in places {
                    let latency = view.strip_latency(place.strip);
                    // Taken out for a moment, because the sliders need the rest of the view too.
                    let Some(mut plugin) = view.loaded_plugins.remove(&place) else {
                        continue;
                    };
                    let is_open = selected == Some(place);
                    ui.push_id(place, |ui| {
                        let card = Card {
                            place,
                            plugin: &plugin,
                            strip_latency: latency,
                            is_open,
                            reveal,
                        };
                        show_card(ui, view, card, actions, commands);
                        if is_open {
                            show_params(ui, view, place, &mut plugin, actions, commands);
                        }
                    });
                    view.loaded_plugins.insert(place, plugin);
                }
            });
        });
    }
}

fn show_header(ui: &mut Ui, count: usize, telemetry: &Telemetry, actions: &mut Vec<Action>) {
    let size = vec2(ui.available_width(), HEADER_HEIGHT);
    ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
        ui.set_min_size(size);
        ui.add_space(8.0);
        ui.strong("Plugins");
        let count = match count {
            1 => "1 loaded".into(),
            count => format!("{count} loaded"),
        };
        ui.weak(RichText::new(count).size(11.0));
        show_wait(ui, telemetry);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(4.0);
            let close = ui.add(Button::new(icon::CLOSE).frame(false));
            if close
                .accessible_name("Close the plugins panel")
                .on_hover_text("Hides this panel. The plugins stay loaded.")
                .clicked()
            {
                actions.push(Action::Toggle(Pane::Plugins));
            }
        });
    });
}

/// For how long everything waits because of plugins, if it does.
fn show_wait(ui: &mut Ui, telemetry: &Telemetry) {
    let (plugins, _) = telemetry.latencies_ms();
    if telemetry.plugin_latency == 0 {
        return;
    }
    let text = RichText::new(format!("All wait {plugins:.1} ms")).size(11.0);
    let text = match telemetry.exceeds_compensation() {
        true => text.color(colors().warning),
        false => text.color(colors().weak_text),
    };
    let mut hint = String::from(
        "Every track and bus waits for the one whose plugins take the longest, so that all of them are \
         heard at the same time. That includes what you hear of the audio input.",
    );
    if telemetry.exceeds_compensation() {
        hint += &format!(
            "\n\nSome take even longer than {MAX_COMPENSATION_MS} ms, which is the most that RustyStudio waits \
             for. They are heard too late."
        );
    }
    ui.label(text).on_hover_text(hint);
}

/// What a card is about.
#[derive(Clone, Copy)]
struct Card<'a> {
    place: PluginPlace,
    plugin: &'a LoadedPlugin,
    /// By how many samples all plugins of the track or bus delay the sound.
    strip_latency: u64,
    is_open: bool,
    /// Whether to scroll to it.
    reveal: bool,
}

/// Whose plugin it is, buttons for its window and to unload it, and its delay. A click anywhere
/// else selects the track or bus.
fn show_card(
    ui: &mut Ui,
    view: &ViewState,
    card: Card,
    actions: &mut Vec<Action>,
    commands: &mut Vec<AudioCommand>,
) {
    let Card {
        place,
        plugin,
        is_open,
        reveal,
        ..
    } = card;
    let owner = view.arrangement.strip_name(place.strip).unwrap_or_default();
    let is_bypassed = view.arrangement.effect(place).is_some_and(|e| e.bypass);
    let name = &plugin.descriptor.name;
    let (fill, stroke) = if is_open {
        let fill = colors().header.lerp_to_gamma(colors().accent, 0.18);
        (fill, Stroke::new(1.0, colors().accent))
    } else {
        (colors().header, Stroke::new(1.0, colors().raised))
    };
    // Below the buttons, which come later.
    let sense = UiBuilder::new().sense(Sense::click());
    let response = ui.scope_builder(sense, |ui| {
        let frame = Frame::new().corner_radius(5.0).fill(fill).stroke(stroke);
        frame.inner_margin(Margin::symmetric(8, 5)).show(ui, |ui| {
            // As high as the two lines with the names, so that everything is in the middle.
            let size = vec2(ui.available_width(), TITLE_HEIGHT);
            ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
                ui.set_min_size(size);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    if ui
                        // Not a cross, which closes the window of a plugin everywhere else.
                        .add(Button::new("Unload"))
                        .accessible_name(format!("Unload {name} from {owner}"))
                        .on_hover_text("Unloads the plugin with its automation")
                        .clicked()
                    {
                        actions.push(Action::UnloadPlugin(place));
                    }
                    commands.extend(editor_button(ui, plugin.editor, place));
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let icon = match place.instrument_of() {
                            Some(_) => icon::NOTE,
                            None => icon::PLUGIN,
                        };
                        let icon = RichText::new(icon).size(15.0);
                        ui.add(Label::new(icon.color(colors().accent)).selectable(false));
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let line = |text| Label::new(text).selectable(false).truncate();
                            let owner = match is_bypassed {
                                true => format!("{owner}, bypassed"),
                                false => owner.to_owned(),
                            };
                            let owner = RichText::new(owner).size(10.5);
                            ui.add(line(owner.color(colors().weak_text)));
                            ui.add(line(RichText::new(name).strong()))
                                .on_hover_text(format!(
                                    "{} {}\n{}, {}",
                                    name,
                                    plugin.descriptor.version,
                                    plugin.descriptor.format.label(),
                                    plugin.descriptor.vendor
                                ));
                        });
                    });
                });
            });
        });
        commands.extend(show_delay(ui, card, view.telemetry.sample_rate));
    });
    let response = response.response;
    if response.clicked() {
        match place.instrument_of() {
            Some(track_id) => actions.push(Action::ShowInstrument(track_id)),
            None => actions.push(Action::ShowPluginParams(place)),
        }
    }
    if reveal && is_open {
        response.scroll_to_me(Some(Align::Min));
    }
}

/// Opens the plugin's own window, or brings it to the front. The list of [open
/// plugins](crate::open_plugins) closes it.
pub(crate) fn editor_button(
    ui: &mut Ui,
    editor: EditorState,
    place: PluginPlace,
) -> Option<AudioCommand> {
    let is_open = editor == EditorState::Open;
    let hint = if is_open {
        "Brings the window of the plugin to the front"
    } else {
        "Opens the window of the plugin"
    };
    let available = editor != EditorState::Unavailable;
    ui.add_enabled(available, Button::new("Editor").selected(is_open))
        .on_hover_text(hint)
        .on_disabled_hover_text("This plugin has no window of its own")
        .clicked()
        .then_some(AudioCommand::OpenPluginEditor { place })
}

/// How much later the sound comes because of the plugin, and because of all on the track or bus.
fn show_delay(ui: &mut Ui, card: Card, sample_rate: u32) -> Option<AudioCommand> {
    let (delay, total) = delay_texts(card, sample_rate);
    let frame = Frame::new()
        .corner_radius(5.0)
        .stroke(Stroke::new(1.0, colors().raised))
        .inner_margin(Margin::symmetric(8, 4));
    let response = frame.show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.set_min_width(ui.available_width());
            let icon = RichText::new(icon::RECENT).size(15.0);
            ui.add(Label::new(icon.color(colors().accent)).selectable(false));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                for text in [delay, total] {
                    ui.add(Label::new(RichText::new(text).size(11.0)).selectable(false));
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add(Button::new(icon::RELOAD).small())
                    .accessible_name(format!("Refresh latency of {}", card.plugin.descriptor.name))
                    .on_hover_text(
                        "Refresh latency: restarts the plugin and asks it for its delay again. Most \
                         plugins tell by themselves when it changes. The plugin is silent for a moment.",
                    )
                    .clicked()
            })
            .inner
        })
        .inner
    });
    // Without a sense of its own, so that clicks go to the card.
    response.response.on_hover_text(
        "RustyStudio makes up for the delay of plugins: everything else waits for it. A plugin that is \
         bypassed keeps its delay.",
    );
    let place = card.place;
    response
        .inner
        .then_some(AudioCommand::RefreshLatency { place })
}

/// The delay of the plugin, and that of its track or bus.
fn delay_texts(card: Card, sample_rate: u32) -> (String, String) {
    let text = |samples: u64| {
        let unit = if samples == 1 { "sample" } else { "samples" };
        let milliseconds = match sample_rate {
            0 => 0.0,
            rate => samples as f64 * 1_000.0 / f64::from(rate),
        };
        format!("{samples} {unit} ({milliseconds:.1} ms)")
    };
    let delay = match card.plugin.latency {
        Some(samples) => format!("Plugin delay: {}", text(samples.into())),
        None => "Plugin delay: unknown".into(),
    };
    let owner = match card.place.strip {
        StripId::Track(_) | StripId::Instrument(_) => "track",
        StripId::Bus(_) => "bus",
    };
    (
        delay,
        format!("Whole {owner}: {}", text(card.strip_latency)),
    )
}

/// A slider for each parameter.
fn show_params(
    ui: &mut Ui,
    view: &ViewState,
    place: PluginPlace,
    plugin: &mut LoadedPlugin,
    actions: &mut Vec<Action>,
    commands: &mut Vec<AudioCommand>,
) {
    let count = plugin.params.len();
    let plural = if count == 1 { "" } else { "s" };
    let name = &plugin.descriptor.name;
    ui.add_space(2.0);
    ui.label(RichText::new(format!("{name}: {count} parameter{plural}")).size(11.5));

    ui.spacing_mut().item_spacing.y = 0.0;
    // Some plugins have thousands of parameters, so only the visible ones are laid out.
    let top = ui.next_widget_position().y;
    let visible = ui.clip_rect().y_range();
    let row_at = |y: f32| (((y - top) / ROW_HEIGHT).max(0.0) as usize).min(count);
    let (first, end) = (row_at(visible.min), row_at(visible.max + ROW_HEIGHT));
    ui.add_space(first as f32 * ROW_HEIGHT);
    for param in plugin.params.get_mut(first..end).unwrap_or_default() {
        // Names may repeat, IDs do not.
        ui.push_id(param.id, |ui| {
            let target = AutomationTarget::param(place, param.id);
            let movement = show_param(ui, view, target, param, actions);
            let set = |value| {
                param.current = value;
                AudioCommand::SetPluginParam {
                    place,
                    param_id: param.id,
                    value,
                }
            };
            movement.send(target, set, commands);
        });
    }
    ui.add_space((count - end) as f32 * ROW_HEIGHT + 4.0);
}

/// Name, slider, value and the button for automation. Returns what the user does to the value.
fn show_param(
    ui: &mut Ui,
    view: &ViewState,
    target: AutomationTarget,
    param: &ParamInfo,
    actions: &mut Vec<Action>,
) -> Movement<f64> {
    // What automation does is only shown. The value set by hand returns.
    let mut value = view.automated_value(target).unwrap_or(param.current);
    let range = param.min..=param.max;

    let size = vec2(ui.available_width(), ROW_HEIGHT);
    let (row, _) = ui.allocate_exact_size(size, Sense::hover());
    let mut right = row.right();
    let mut next = |width: f32| {
        let part = egui::Rect::from_x_y_ranges(right - width..=right, row.y_range());
        right -= width + SPACING;
        part.shrink2(vec2(0.0, 2.0))
    };
    let (button, field, slider) = (next(BUTTON_WIDTH), next(VALUE_WIDTH), next(SLIDER_WIDTH));
    let label = row.with_max_x(right);

    let font = FontId::proportional(12.0);
    let galley = ui
        .painter()
        .layout_no_wrap(param.name.clone(), font, colors().text);
    let position = pos2(label.left() + 2.0, label.center().y - galley.size().y / 2.0);
    let is_cut_off = galley.size().x > label.width();
    let painter = ui.painter_at(label);
    painter.galley(position, galley, colors().text);
    if is_cut_off {
        ui.interact(label, Id::unique("name").with(target), Sense::hover())
            .on_hover_text(&param.name);
    }

    ui.spacing_mut().slider_width = SLIDER_WIDTH;
    ui.spacing_mut().interact_size = vec2(VALUE_WIDTH, field.height());
    let handle = Slider::new(&mut value, range.clone()).show_value(false);
    let handle = if param.stepped {
        handle.integer()
    } else {
        handle
    };
    let handle = ui.put(slider, handle).accessible_name(&param.name);

    let number = DragValue::new(&mut value)
        .range(range)
        .speed(if param.stepped {
            0.05
        } else {
            (param.max - param.min) / 400.0
        })
        .update_while_editing(false)
        .custom_formatter(|value, _| format_value(param, value))
        .custom_parser(|text| parse_value(param, text));
    ui.style_mut().override_font_id = Some(FontId::proportional(11.5));
    let number = ui
        .put(field, number)
        .accessible_name(format!("Value of {}", param.name));
    let response = handle.union(number);
    ui.spacing_mut().interact_size = button.size();
    ui.spacing_mut().button_padding = vec2(2.0, 0.0);
    let layout = Layout::centered_and_justified(egui::Direction::TopDown);
    ui.scope_builder(UiBuilder::new().max_rect(button).layout(layout), |ui| {
        automation_button(ui, view, target, &param.name, actions);
    });
    Movement::of(&response, response.changed().then_some(value))
}

/// Whether the parameter can only be on or off.
fn is_switch(param: &ParamInfo) -> bool {
    param.stepped && (param.min, param.max) == (0.0, 1.0)
}

pub(crate) fn format_value(param: &ParamInfo, value: f64) -> String {
    match value {
        value if is_switch(param) => if value < 0.5 { "Off" } else { "On" }.into(),
        value if param.stepped => format!("{value:.0}"),
        value if param.max - param.min >= 1_000.0 => format!("{value:.1}"),
        value => format!("{value:.3}"),
    }
}

pub(crate) fn parse_value(param: &ParamInfo, text: &str) -> Option<f64> {
    let text = text.trim().to_lowercase();
    match &*text {
        "off" if is_switch(param) => Some(0.0),
        "on" if is_switch(param) => Some(1.0),
        text => text.replace(',', ".").parse().ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_are_shown_in_samples_and_milliseconds() {
        let descriptor = rustystudio_core::plugin::PluginDescriptor {
            format: rustystudio_core::plugin::PluginFormat::Clap,
            id: "p".into(),
            name: "P".into(),
            vendor: String::new(),
            version: String::new(),
            path: "p.clap".into(),
            is_instrument: false,
        };
        let texts = |latency, strip_latency, strip: StripId, sample_rate| {
            let plugin = LoadedPlugin {
                descriptor: descriptor.clone(),
                params: Vec::new(),
                editor: EditorState::Closed,
                latency,
            };
            let card = Card {
                place: strip.into(),
                plugin: &plugin,
                strip_latency,
                is_open: false,
                reveal: false,
            };
            delay_texts(card, sample_rate)
        };
        let expect = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(
            texts(Some(480), 720, StripId::Track(1), 48_000),
            expect(
                "Plugin delay: 480 samples (10.0 ms)",
                "Whole track: 720 samples (15.0 ms)"
            )
        );
        assert_eq!(
            texts(Some(1), 1, StripId::Bus(1), 48_000),
            expect(
                "Plugin delay: 1 sample (0.0 ms)",
                "Whole bus: 1 sample (0.0 ms)"
            )
        );
        assert_eq!(
            texts(None, 0, StripId::Instrument(1), 48_000),
            expect("Plugin delay: unknown", "Whole track: 0 samples (0.0 ms)")
        );
        // Without a device, there is no sample rate.
        let (delay, _) = texts(Some(48), 48, StripId::Track(1), 0);
        assert_eq!(delay, "Plugin delay: 48 samples (0.0 ms)");
    }

    #[test]
    fn values_can_be_read_and_typed() {
        let param = |max, stepped| ParamInfo {
            id: 1,
            name: "P".into(),
            min: 0.0,
            max,
            default: 0.0,
            current: 0.0,
            stepped,
        };
        let (knob, switch, steps) = (param(1.0, false), param(1.0, true), param(4.0, true));
        assert_eq!(format_value(&knob, 0.25), "0.250");
        assert_eq!(format_value(&switch, 0.0), "Off");
        assert_eq!(format_value(&switch, 1.0), "On");
        assert_eq!(format_value(&steps, 3.0), "3");
        assert_eq!(format_value(&param(20_000.0, false), 440.04), "440.0");
        assert_eq!(parse_value(&switch, " ON "), Some(1.0));
        assert_eq!(parse_value(&switch, "0"), Some(0.0));
        assert_eq!(parse_value(&knob, "0,5"), Some(0.5));
        assert_eq!(parse_value(&knob, "on"), None);
    }
}
