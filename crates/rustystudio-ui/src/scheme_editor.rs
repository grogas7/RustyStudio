//! The window in which the user makes a colour scheme. It can stay open while working in the rest of the window,
//! which shows every change at once.
//!
//! The editor keeps nothing of its own. It changes the scheme in the [`Settings`], and the
//! [`app`](crate::app) applies that before the next frame. As soon as anything of a preset is changed, the
//! result is the user's own scheme.
//!
//! For the Welcome page, there is a [small panel](show_on_page) with the choice between dark, light and the editor.

use egui::color_picker::{Alpha, color_picker_color32};
use egui::{
    Align2, Button, Color32, ComboBox, DragValue, EventFilter, FontId, Key, Popup,
    PopupCloseBehavior, Rangef, Rect, Response, RichText, Role, Sense, Stroke, StrokeKind, Ui,
    UiBuilder, WidgetInfo, Window, pos2, vec2,
};

use crate::action::Action;
use crate::icons::{self, Icon};
use crate::settings::Settings;
use crate::theme::scheme::{MAX_HUE, MAX_PERCENT};
use crate::theme::{self, ColorScheme, Hsv, SWATCHES, Scheme, colors, text_on};
use crate::widgets::{icon, section};

const WIDTH: f32 = 580.0;
const ROW_HEIGHT: f32 = 29.0;
/// Where the fields with the numbers begin, and the sliders.
const FIELD_LEFT: f32 = 116.0;
const NUMBER_WIDTH: f32 = 80.0;
const SLIDER_LEFT: f32 = FIELD_LEFT + NUMBER_WIDTH + 14.0;
const KNOB_RADIUS: f32 = 6.0;
const RAIL_HEIGHT: f32 = 5.0;
/// The tiles on the Welcome page.
pub(crate) const TILE_HEIGHT: f32 = 72.0;
const TILE_ICON_RADIUS: f32 = 21.0;

pub(crate) fn show(ui: &Ui, open: &mut bool, settings: &mut Settings, actions: &mut Vec<Action>) {
    Window::new("Colour Scheme")
        .open(open)
        .collapsible(false)
        .resizable(false)
        .pivot(Align2::CENTER_CENTER)
        .default_pos(ui.ctx().content_rect().center())
        .show(ui.ctx(), |ui| {
            ui.set_width(WIDTH);
            ui.spacing_mut().item_spacing.y = 0.0;
            show_presets(ui, settings, actions);
            let before = settings.scheme();
            let mut scheme = before;
            for (name, value, max, hint) in [
                (
                    "Hue",
                    &mut scheme.hue,
                    MAX_HUE,
                    "The tint of the whole window, around the colour wheel",
                ),
                (
                    "Saturation",
                    &mut scheme.saturation,
                    MAX_PERCENT,
                    "How much of that tint there is",
                ),
                (
                    "Background",
                    &mut scheme.background,
                    MAX_PERCENT,
                    "How bright the window is. From 50 on, text is dark.",
                ),
                (
                    "Highlights",
                    &mut scheme.highlights,
                    MAX_PERCENT,
                    "How far buttons, lines and text stand out from the background",
                ),
                (
                    "Vividness",
                    &mut scheme.vividness,
                    MAX_PERCENT,
                    "How colourful the accents, the meters and the tracks are",
                ),
            ] {
                show_value(ui, name, value, max, hint);
            }
            show_accent(ui, "Primary Accent", &mut scheme.primary);
            show_accent(ui, "Secondary Accent", &mut scheme.secondary);
            show_swatches(ui, &mut scheme);
            if scheme != before {
                settings.customize(scheme);
                ui.ctx().request_repaint();
            }
        });
}

/// The choice between a dark scheme, a light one and the user's own, as a part of a page.
pub(crate) fn show_on_page(ui: &mut Ui, settings: &mut Settings, actions: &mut Vec<Action>) {
    section(ui, "Colour Scheme");
    ui.add_space(8.0);
    let size = vec2(ui.available_width(), TILE_HEIGHT);
    let (strip, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(strip, 6.0, colors().shell);
    let (dark, light) = (ColorScheme::WaveformDark, ColorScheme::Light);
    let current = settings.color_scheme;
    let other = if [dark, light].contains(&current) {
        "Opens the editor for your own colours. It has more schemes to choose from.".to_owned()
    } else {
        format!("{} is chosen. Click to open the editor.", current.label())
    };
    let tiles: [(_, _, Icon, _); 3] = [
        (Some(dark), dark.label(), icons::moon, "A dark window"),
        (Some(light), light.label(), icons::sun, "A bright window"),
        (None, "Your Own Colours", icons::palette, &other),
    ];
    let width = strip.width() / tiles.len() as f32;
    for (index, (preset, name, icon, hint)) in tiles.into_iter().enumerate() {
        let left = strip.left() + index as f32 * width;
        let tile = Rect::from_x_y_ranges(left..=left + width, strip.y_range());
        // Everything that is neither of the first two is found in the editor.
        let active = match preset {
            Some(preset) => preset == current,
            None => ![dark, light].contains(&current),
        };
        if !show_tile(ui, tile, name, icon, active, hint).clicked() {
            continue;
        }
        if let Some(preset) = preset {
            settings.color_scheme = preset;
        } else {
            if !active && settings.custom_scheme.is_some() {
                settings.color_scheme = ColorScheme::Custom;
            }
            actions.push(Action::ShowSchemeEditor);
        }
        ui.ctx().request_repaint();
    }
}

/// An icon to click, with an outline if it stands for what is chosen.
fn show_tile(ui: &Ui, rect: Rect, name: &str, icon: Icon, active: bool, hint: &str) -> Response {
    let id = ui.scope_id().with(("tile", name));
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, active, name));
    let colors = colors();
    let painter = ui.painter();
    let is_lit = response.hovered() || response.has_focus();
    if is_lit {
        painter.rect_filled(rect, 6.0, colors.raised);
    }
    if active {
        let outline = Stroke::new(3.0, colors.accent);
        painter.rect_stroke(rect, 6.0, outline, StrokeKind::Inside);
    }
    let color = if active || is_lit {
        colors.strong_text
    } else {
        colors.weak_text
    };
    icon(painter, rect.center(), TILE_ICON_RADIUS, color);
    response.on_hover_text(format!("{name}\n{hint}"))
}

/// The schemes to choose from. The user's own one is among them as soon as there is one.
pub(crate) fn preset_options(ui: &mut Ui, settings: &mut Settings) {
    let own = settings.custom_scheme.map(|_| ColorScheme::Custom);
    for option in ColorScheme::PRESETS.into_iter().chain(own) {
        ui.selectable_value(&mut settings.color_scheme, option, option.label());
    }
}

/// The preset, and two buttons for files.
fn show_presets(ui: &mut Ui, settings: &mut Settings, actions: &mut Vec<Action>) {
    const BUTTON_WIDTH: f32 = 28.0;
    let row = row(ui, "Preset").shrink2(vec2(0.0, 3.0));
    // The row has its place already. What is put into it does not move the next one.
    let mut ui = ui.new_child(UiBuilder::new().max_rect(row));
    let mut right = row.right();
    for (icon, name, hint, action) in [
        (
            icon::SAVE,
            "Save colour scheme",
            "Saves this scheme to a file",
            Action::SaveScheme,
        ),
        (
            icon::FOLDER,
            "Load colour scheme",
            "Loads a scheme from a file. It takes the place of your own one.",
            Action::LoadScheme,
        ),
    ] {
        let place = Rect::from_x_y_ranges(right - BUTTON_WIDTH..=right, row.y_range());
        right = place.left() - 4.0;
        let button = ui.put(place, Button::new(RichText::new(icon).size(15.0)));
        if button.accessible_name(name).on_hover_text(hint).clicked() {
            actions.push(action);
        }
    }
    let field = Rect::from_x_y_ranges(row.left() + FIELD_LEFT..=right, row.y_range());
    let mut ui = ui.new_child(UiBuilder::new().max_rect(field));
    let label = settings.color_scheme.label();
    ComboBox::from_id_salt("preset")
        .selected_text(label)
        .width(field.width())
        .show_ui(&mut ui, |ui| preset_options(ui, settings))
        .response
        .accessible_name("Preset");
}

/// A line with a label at its beginning.
fn row(ui: &mut Ui, name: &str) -> Rect {
    let (rect, _) = ui.allocate_exact_size(vec2(WIDTH, ROW_HEIGHT), Sense::hover());
    let font = FontId::proportional(13.0);
    let position = pos2(rect.left(), rect.center().y);
    let text = format!("{name}:");
    ui.painter()
        .text(position, Align2::LEFT_CENTER, text, font, colors().text);
    rect
}

/// A number with a slider, which have the same value.
fn show_value(ui: &mut Ui, name: &str, value: &mut u16, max: u16, hint: &str) {
    let row = row(ui, name);
    let left = row.left() + FIELD_LEFT;
    let field = Rect::from_x_y_ranges(left..=left + NUMBER_WIDTH, row.y_range().shrink(4.0));
    ui.scope(|ui| {
        let widgets = &mut ui.visuals_mut().widgets;
        for widget in [&mut widgets.inactive, &mut widgets.hovered] {
            widget.weak_bg_fill = colors().display;
            widget.bg_stroke = Stroke::new(1.0, colors().separator);
            widget.corner_radius = 0.into();
        }
        widgets.hovered.bg_stroke.color = colors().accent;
        let number = DragValue::new(value).range(0..=max).speed(0.5);
        ui.put(field, number)
            .accessible_name(name)
            .on_hover_text(hint);
    });

    let bar = Rect::from_x_y_ranges(row.left() + SLIDER_LEFT..=row.right(), row.y_range());
    let part = f32::from(*value) / f32::from(max);
    let response = show_bar(ui, bar, name, part, colors().text);
    if response.is_pointer_button_down_on()
        && let Some(pointer) = response.interact_pointer_pos()
    {
        *value = (part_at(bar, pointer.x) * f32::from(max)).round() as u16;
    }
    let steps = arrow_keys(ui, &response);
    *value = value.saturating_add_signed(steps).min(max);
    response.on_hover_text(hint);
}

/// An accent colour: dragging changes its hue, and a click shows all colours.
fn show_accent(ui: &mut Ui, name: &str, color: &mut Color32) {
    let row = row(ui, name);
    let bar = Rect::from_x_y_ranges(row.left() + FIELD_LEFT..=row.right(), row.y_range());
    let hue = Hsv::of(*color).hue;
    let response = show_bar(ui, bar, name, hue / 360.0, *color);
    let steps = arrow_keys(ui, &response);
    if response.dragged()
        && let Some(pointer) = response.interact_pointer_pos()
    {
        // The same hue is at both ends, but the knob should stay where the pointer is.
        *color = with_hue(*color, (part_at(bar, pointer.x) * 360.0).min(359.0));
    } else if steps != 0 {
        *color = with_hue(*color, hue + f32::from(steps) * 2.0);
    }
    pick(&response, color);
    response.on_hover_text("Drag to change the hue, or click for all colours");
}

/// Keeps how strong and how bright a colour is. Black, white and greys become colourful, or else nothing would
/// change.
fn with_hue(color: Color32, hue: f32) -> Color32 {
    let old = Hsv::of(color);
    let is_gray = old.saturation < 0.1 || old.value < 0.1;
    let (saturation, value) = if is_gray {
        (0.65, 0.9)
    } else {
        (old.saturation, old.value)
    };
    Hsv::new(hue, saturation, value).color()
}

/// A rail with a knob on it, whose place is a part of the way from 0 to 1.
fn show_bar(ui: &Ui, rect: Rect, name: &str, part: f32, knob: Color32) -> Response {
    let id = ui.scope_id().with(("bar", name));
    let response = ui.interact(rect, id, Sense::click_and_drag());
    response.widget_info(|| WidgetInfo::slider(true, f64::from(part), name));
    let painter = ui.painter();
    let rail = Rect::from_x_y_ranges(
        rect.x_range(),
        Rangef::point(rect.center().y).expand(RAIL_HEIGHT / 2.0),
    );
    let round = RAIL_HEIGHT / 2.0;
    // With an outline, because both are black on a black background.
    let outline = Stroke::new(1.0, colors().button);
    painter.rect(rail, round, colors().display, outline, StrokeKind::Outside);
    let x = egui::lerp(ways(rect), part.clamp(0.0, 1.0));
    painter.rect_filled(rail.with_max_x(x), round, colors().separator);
    let is_lit = response.hovered() || response.has_focus() || response.dragged();
    let outline = if is_lit {
        Stroke::new(1.5, colors().strong_text)
    } else {
        Stroke::NONE
    };
    painter.circle(pos2(x, rect.center().y), KNOB_RADIUS, knob, outline);
    response
}

/// Where the middle of the knob can be.
fn ways(bar: Rect) -> std::ops::RangeInclusive<f32> {
    bar.left() + KNOB_RADIUS..=bar.right() - KNOB_RADIUS
}

fn part_at(bar: Rect, x: f32) -> f32 {
    egui::remap_clamp(x, ways(bar), 0.0..=1.0)
}

/// How often the right arrow key was pressed while this is in focus, less the left one.
fn arrow_keys(ui: &Ui, response: &Response) -> i16 {
    if !response.has_focus() {
        return 0;
    }
    // Otherwise they would go to the next widget.
    let filter = EventFilter {
        horizontal_arrows: true,
        ..EventFilter::default()
    };
    ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, filter));
    let pressed = |key| ui.input(|input| input.num_presses(key)) as i16;
    pressed(Key::ArrowRight) - pressed(Key::ArrowLeft)
}

/// Shows all colours next to a widget after a click on it. Returns whether the user has chosen another one.
fn pick(response: &Response, color: &mut Color32) -> bool {
    Popup::from_toggle_button_response(response)
        .id(response.id.with("colours"))
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.spacing_mut().slider_width = 220.0;
            color_picker_color32(ui, color, Alpha::Opaque)
        })
        .is_some_and(|picker| picker.inner)
}

/// The colours for tracks. A click changes one of them.
fn show_swatches(ui: &mut Ui, scheme: &mut Scheme) {
    ui.add_space(3.0);
    let (row, _) = ui.allocate_exact_size(vec2(WIDTH, 26.0), Sense::hover());
    let font = FontId::proportional(13.0);
    let position = pos2(row.left(), row.center().y);
    let anchor = Align2::LEFT_CENTER;
    ui.painter()
        .text(position, anchor, "Tracks:", font, colors().text);
    let left = row.left() + FIELD_LEFT;
    let width = (row.right() - left) / SWATCHES as f32;
    for index in 0..SWATCHES {
        let left = left + index as f32 * width;
        let rect = Rect::from_x_y_ranges(left..=left + width, row.y_range());
        let id = ui.scope_id().with(("swatch", index));
        let response = ui.interact(rect, id, Sense::click());
        let name = format!("Track colour {}", index + 1);
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
        let mut color = colors().swatches[index];
        let painter = ui.painter();
        painter.rect_filled(rect.shrink2(vec2(0.5, 0.0)), 0.0, color);
        if scheme.edited[index].is_some() {
            let corner = rect.right_top() + vec2(-6.0, 6.0);
            painter.circle_filled(corner, 2.0, text_on(color));
        }
        if response.hovered() || response.has_focus() {
            let outline = Stroke::new(2.0, colors().strong_text);
            painter.rect_stroke(rect, 0.0, outline, StrokeKind::Inside);
        }
        if pick(&response, &mut color) {
            scheme.edited[index] = Some(color);
        }
        Popup::context_menu(&response)
            .id(id.with("menu"))
            .style(theme::menu_style)
            .show(|ui| {
                let is_edited = scheme.edited[index].is_some();
                let button = Button::new("Use the Colour of the Scheme");
                if ui.add_enabled(is_edited, button).clicked() {
                    scheme.edited[index] = None;
                }
                let any_edited = scheme.edited.iter().any(Option::is_some);
                let button = Button::new("The Same for All Colours");
                if ui.add_enabled(any_edited, button).clicked() {
                    scheme.edited = [None; SWATCHES];
                }
            });
        let origin = if scheme.edited[index].is_some() {
            "You have chosen this one. Right-click to let it follow the scheme again."
        } else {
            "It follows from the scheme. Click to choose another one."
        };
        response.on_hover_text(format!("{name}. {origin}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_hue_is_as_strong_as_the_one_before() {
        let purple = Color32::from_rgb(168, 85, 247);
        let mut color = purple;
        // Dragging goes through many steps, which must not wear the colour out.
        for hue in 0..3_600 {
            color = with_hue(color, hue as f32 / 10.0);
        }
        let color = with_hue(color, Hsv::of(purple).hue);
        assert_eq!(color, purple);
        assert!(Hsv::of(with_hue(Color32::GRAY, 120.0)).saturation > 0.5);
        assert!(Hsv::of(with_hue(Color32::BLACK, 120.0)).value > 0.5);
    }

    #[test]
    fn the_knob_reaches_both_ends() {
        let bar = Rect::from_min_size(pos2(100.0, 0.0), vec2(300.0, 20.0));
        assert_eq!((part_at(bar, 0.0), part_at(bar, 999.0)), (0.0, 1.0));
        assert_eq!(part_at(bar, 250.0), 0.5);
    }
}
