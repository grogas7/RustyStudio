//! The effects of a track or bus as chips on top of each other, in the order that the sound goes through them.
//! The timeline and the mixer show the same ones.
//!
//! A click on a chip opens the window of the plugin, or brings it to the front. While that is open, there is a
//! cross at the right end, which closes it. Neither has anything to do with whether the plugin is loaded: everything else that can
//! be done to it is in the menu of a right click.

use egui::text::LayoutJob;
use egui::{
    Align2, Button, FontId, Id, Popup, Rangef, Rect, RectAlign, Response, Role, ScrollArea, Sense,
    Stroke, StrokeKind, Tooltip, Ui, WidgetInfo,
};
use rustystudio_core::mixer::{Effect, MAX_EFFECTS_PER_STRIP, PluginPlace, StripId};
use rustystudio_core::plugin::{EditorState, PluginDescriptor};

use crate::action::Action;
use crate::app::ViewState;
use crate::theme::{self, colors, text_on};
use crate::track_controls::mark_automated;
use crate::widgets::icon;

/// The height that a chip needs at least, with the space to the next one.
pub(crate) const LINE: f32 = 15.0;
const MAX_LINE: f32 = 23.0;
const SPACING: f32 = 1.0;
/// Wide enough to be hit without aiming, although the chips are low.
const CROSS_WIDTH: f32 = 20.0;
const ADD_WIDTH: f32 = 15.0;

/// How high the chips of a track with `count` effects have to be, so that all of them can be seen.
pub(crate) fn height(count: usize) -> f32 {
    (count + 1) as f32 * LINE
}

/// Divides the place for the chips of a track: one for its `count` effects, and one for its instrument below
/// them. With a single effect, both of them have half of the `usual` height.
pub(crate) fn split(chips: Rect, usual: f32, count: usize) -> (Rect, Rect) {
    if count <= 1 {
        let (effect, instrument) = chips
            .with_max_y(chips.top() + usual)
            .split_top_bottom_at_fraction(0.5);
        return (
            effect.with_max_y(effect.bottom() - SPACING),
            instrument.with_min_y(instrument.top() + SPACING),
        );
    }
    let line =
        (chips.height() / (count + 1) as f32).clamp(LINE.min(chips.height() / 2.0), MAX_LINE);
    // As many of them as there is room for, and the instrument right below.
    let lines = ((chips.height() / line + 0.01) as usize - 1).min(count);
    let middle = chips.top() + line * lines as f32;
    (
        chips.with_max_y(middle - SPACING),
        Rect::from_x_y_ranges(chips.x_range(), middle..=middle + line - SPACING),
    )
}

/// Leaves room for a button to add an effect next to something else, unless there are no effects. The chip
/// that says so does the same then.
pub(crate) fn with_add_button(rect: Rect, effects: &[Effect]) -> (Rect, Option<Rect>) {
    if effects.is_empty() {
        return (rect, None);
    }
    let (rest, button) = rect.split_left_right_at_x(rect.right() - ADD_WIDTH);
    (rest.with_max_x(rest.right() - 2.0), Some(button))
}

/// Shows all effects of a track or bus with the name `owner`. If there is not enough room, the last chip has a
/// menu with the rest. Without any effects, a click opens a menu to choose one.
pub(crate) fn show(
    ui: &Ui,
    rect: Rect,
    id: Id,
    view: &ViewState,
    strip: StripId,
    owner: &str,
) -> Option<Action> {
    let effects = view.arrangement.effects(strip);
    if effects.is_empty() {
        let rect = rect.with_max_y(rect.bottom().min(rect.top() + MAX_LINE));
        return show_none(ui, rect, id, view, strip, owner);
    }
    let count = effects.len();
    let room = ((rect.height() + SPACING) / LINE + 0.05) as usize;
    let shown = if count <= room.max(1) {
        count
    } else {
        room.saturating_sub(1)
    };
    let lines = if shown < count { shown + 1 } else { shown };
    let line = ((rect.height() + SPACING) / lines as f32).min(MAX_LINE + SPACING);
    let place = |index: usize| {
        let top = rect.top() + line * index as f32;
        Rect::from_x_y_ranges(rect.x_range(), top..=top + line - SPACING)
    };
    let mut action = None;
    for index in 0..shown {
        let new = show_effect(ui, place(index), id, view, strip, owner, index);
        action = new.or(action);
    }
    if shown < count {
        let new = show_rest(ui, place(shown), id.with("rest"), view, strip, owner, shown);
        action = new.or(action);
    }
    action
}

fn show_none(
    ui: &Ui,
    rect: Rect,
    id: Id,
    view: &ViewState,
    strip: StripId,
    owner: &str,
) -> Option<Action> {
    let response = ui.interact(rect, id, Sense::click());
    let label = format!("Plugin of {owner}: None");
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
    paint_chip(ui, rect, &response, rect.x_range(), "None", Look::Empty);
    let mut action = response.clicked().then_some(Action::Select(strip));
    Popup::menu(&response)
        .id(id.with("menu"))
        .style(theme::menu_style)
        .show(|ui| {
            action = choose_effect(ui, view, strip).or(action.take());
        });
    response.on_hover_text("Choose a plugin");
    action
}

/// The effect with an `index` among those of the track or bus.
fn show_effect(
    ui: &Ui,
    rect: Rect,
    id: Id,
    view: &ViewState,
    strip: StripId,
    owner: &str,
    index: usize,
) -> Option<Action> {
    let effect = view.arrangement.effects(strip).get(index)?;
    let place = PluginPlace::new(strip, effect.slot);
    let id = id.with(effect.slot);
    let name = &effect.plugin.name;
    let editor = view.loaded_plugins.get(&place).map(|plugin| plugin.editor);
    let is_open = editor == Some(EditorState::Open);

    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| {
        let state = if effect.bypass { ", bypassed" } else { "" };
        let label = format!("Plugin of {owner}: {name}{state}");
        WidgetInfo::labeled(Role::Button, true, label)
    });
    // Comes after the chip, so that it gets the clicks and the chip does not. Without a window, there is
    // nothing to close, and a cross that does nothing would only be confusing.
    let (body, corner) = rect.split_left_right_at_x(rect.right() - CROSS_WIDTH);
    let cross = is_open.then(|| ui.interact(corner, id.with("close"), Sense::click()));
    if let Some(cross) = &cross {
        cross.widget_info(|| {
            let label = format!("Close the window of {name} on {owner}");
            WidgetInfo::labeled(Role::Button, true, label)
        });
    }

    let look = match (effect.bypass, is_open) {
        (true, _) => Look::Bypassed,
        (false, true) => Look::Open,
        (false, false) => Look::Loaded,
    };
    let text = if is_open { body } else { rect }.x_range();
    paint_chip(ui, rect, &response, text.shrink(2.0), name, look);
    if let Some(cross) = &cross {
        let is_lit = cross.hovered() || cross.has_focus();
        let painter = ui.painter();
        if is_lit {
            painter.rect_filled(corner.shrink(1.0), 4.0, colors().accent);
        }
        let color = if is_lit {
            text_on(colors().accent)
        } else {
            colors().strong_text
        };
        let font = FontId::proportional(13.0);
        let anchor = Align2::CENTER_CENTER;
        painter.text(corner.center(), anchor, icon::CLOSE, font, color);
    }
    if view.has_automated_params(place) {
        // The other end belongs to the cross.
        mark_automated(ui, rect.with_max_x(rect.left() + 8.0));
    }

    let mut action = response.clicked().then_some(Action::OpenPlugin(place));
    response.context_menu(|ui| {
        action = effect_menu(ui, view, strip, index).or(action.take());
    });
    let has_window = editor.is_some_and(|editor| editor != EditorState::Unavailable);
    let what = match (is_open, has_window) {
        (true, _) => "Click: bring its window to the front",
        (false, true) => "Click: open its window",
        (false, false) => "Click: show its parameters",
    };
    let state = if effect.bypass { " (bypassed)" } else { "" };
    hint_beside(
        &response,
        &format!("{name}{state}\n{what}\nRight-click: more"),
    );
    if let Some(cross) = cross {
        hint_beside(&cross, "Closes the window. The plugin stays loaded.");
        if cross.clicked() {
            return Some(Action::ClosePlugin(place));
        }
    }
    action
}

/// Shows a text on the left of a chip. Below it, it would cover the next ones.
fn hint_beside(response: &Response, text: &str) {
    let mut hint = Tooltip::for_enabled(response);
    hint.popup = hint.popup.align(RectAlign::LEFT);
    hint.show(|ui| ui.label(text));
}

/// Everything that can be done to an effect.
fn effect_menu(ui: &mut Ui, view: &ViewState, strip: StripId, index: usize) -> Option<Action> {
    let effects = view.arrangement.effects(strip);
    let effect = effects.get(index)?;
    let place = PluginPlace::new(strip, effect.slot);
    let editor = view.loaded_plugins.get(&place).map(|plugin| plugin.editor);
    let has_window = editor.is_some_and(|editor| editor != EditorState::Unavailable);
    let mut action = None;
    let mut entry = |ui: &mut Ui, enabled: bool, text: &str, wanted: Action| {
        if ui.add_enabled(enabled, Button::new(text)).clicked() {
            action = Some(wanted);
        }
    };
    entry(ui, has_window, "Open Editor", Action::OpenPlugin(place));
    if editor == Some(EditorState::Open) {
        entry(ui, true, "Close Editor", Action::ClosePlugin(place));
    }
    entry(ui, true, "Show Parameters", Action::ShowPluginParams(place));
    ui.separator();
    let bypass = match effect.bypass {
        true => "Turn Bypass Off",
        false => "Bypass",
    };
    entry(
        ui,
        true,
        bypass,
        Action::BypassEffect(place, !effect.bypass),
    );
    let up = Action::MoveEffect(place, index.saturating_sub(1));
    entry(ui, index > 0, "Move Up", up);
    let down = Action::MoveEffect(place, index + 1);
    entry(ui, index + 1 < effects.len(), "Move Down", down);
    ui.separator();
    entry(ui, true, "Unload Plugin", Action::UnloadPlugin(place));
    if effects.len() < MAX_EFFECTS_PER_STRIP {
        ui.menu_button("Add Effect", |ui| {
            action = choose_effect(ui, view, strip).or(action.take());
        });
    }
    action
}

/// Stands for all effects from the one with the index `first` on, which are in its menu.
fn show_rest(
    ui: &Ui,
    rect: Rect,
    id: Id,
    view: &ViewState,
    strip: StripId,
    owner: &str,
    first: usize,
) -> Option<Action> {
    let effects = view.arrangement.effects(strip);
    let text = match first {
        0 => format!("{} effects", effects.len()),
        first => format!("+{} more", effects.len() - first),
    };
    let response = ui.interact(rect, id, Sense::click());
    let label = format!("More plugins of {owner}: {}", effects.len() - first);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
    paint_chip(ui, rect, &response, rect.x_range(), &text, Look::Loaded);
    let mut action = None;
    Popup::menu(&response)
        .id(id.with("menu"))
        .style(theme::menu_style)
        .show(|ui| {
            for (index, effect) in effects.iter().enumerate().skip(first) {
                let state = if effect.bypass { " (bypassed)" } else { "" };
                let text = format!("{}. {}{state}", index + 1, effect.plugin.name);
                ui.push_id(effect.slot, |ui| {
                    ui.menu_button(text, |ui| {
                        action = effect_menu(ui, view, strip, index).or(action.take());
                    });
                });
            }
        });
    response.on_hover_text("Shows the other effects. A higher track has room for all of them.");
    action
}

/// Adds one more effect.
pub(crate) fn add_button(
    ui: &Ui,
    rect: Rect,
    id: Id,
    view: &ViewState,
    strip: StripId,
) -> Option<Action> {
    let owner = view.arrangement.strip_name(strip).unwrap_or_default();
    let has_room = view.arrangement.effects(strip).len() < MAX_EFFECTS_PER_STRIP;
    let sense = if has_room {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, id, sense);
    let label = format!("Add an effect to {owner}");
    response.widget_info(|| WidgetInfo::labeled(Role::Button, has_room, &label));
    let look = if has_room { Look::Loaded } else { Look::Empty };
    paint_chip(ui, rect, &response, rect.x_range(), "+", look);
    let mut action = None;
    if has_room {
        Popup::menu(&response)
            .id(id.with("menu"))
            .style(theme::menu_style)
            .show(|ui| action = choose_effect(ui, view, strip));
        response.on_hover_text("Adds another effect after the others");
    } else {
        response.on_hover_text(format!(
            "There can be at most {MAX_EFFECTS_PER_STRIP} effects"
        ));
    }
    action
}

/// Lists the installed effects. Loads the one that the user chooses.
fn choose_effect(ui: &mut Ui, view: &ViewState, strip: StripId) -> Option<Action> {
    choose_plugin(ui, view).map(|plugin| Action::LoadPluginOn(strip, plugin))
}

fn choose_plugin(ui: &mut Ui, view: &ViewState) -> Option<PluginDescriptor> {
    ui.set_min_width(190.0);
    let mut plugins = view.plugins_of_kind(false);
    if plugins.is_empty() {
        ui.weak(match view.scan {
            Some(_) => "Still scanning for plugins",
            None => "No plugins found",
        });
        return None;
    }
    if view.device.is_none() {
        ui.weak("Plugins need an audio device");
        return None;
    }
    plugins.sort_by_key(|plugin| plugin.name.to_lowercase());
    let mut chosen = None;
    ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
        for plugin in plugins {
            // Some plugins are there in both formats.
            let button = Button::new(&plugin.name).shortcut_text(plugin.format.label());
            if ui
                .add(button)
                .on_hover_text(format!("{} {}", plugin.vendor, plugin.version))
                .clicked()
            {
                chosen = Some(plugin.clone());
            }
        }
    });
    if chosen.is_some() {
        ui.close();
    }
    chosen
}

#[derive(Clone, Copy, PartialEq)]
enum Look {
    /// There is no plugin.
    Empty,
    Loaded,
    /// Its window is open.
    Open,
    Bypassed,
}

/// `text` is where the name belongs.
fn paint_chip(ui: &Ui, rect: Rect, response: &Response, text: Rangef, name: &str, look: Look) {
    let (fill, color) = match look {
        Look::Empty => (colors().lane, colors().weak_text),
        Look::Loaded => (colors().raised, colors().strong_text),
        Look::Open => (
            colors().raised.lerp_to_gamma(colors().accent, 0.3),
            colors().strong_text,
        ),
        Look::Bypassed => (colors().lane, colors().weak_text),
    };
    let stroke = if response.hovered() || response.has_focus() {
        Stroke::new(1.0, colors().accent)
    } else {
        Stroke::new(1.0, colors().raised)
    };
    let painter = ui.painter();
    let corners = 6.0_f32.min(rect.height() / 3.0);
    painter.rect(rect, corners, fill, stroke, StrokeKind::Inside);
    let area = Rect::from_x_y_ranges(text, rect.y_range());
    let font = FontId::proportional(11.5_f32.min(rect.height() * 0.8));
    let mut job = LayoutJob::simple(name.to_owned(), font.clone(), color, area.width() - 2.0);
    if look == Look::Bypassed {
        for section in &mut job.sections {
            section.format.strikethrough = Stroke::new(1.0, color);
        }
    }
    // Ends with dots if there is not enough room.
    job.wrap.max_rows = (rect.height() / 15.0).max(1.0) as usize;
    job.wrap.break_anywhere = job.wrap.max_rows == 1;
    let galley = painter.layout_job(job);
    let position = Align2::CENTER_CENTER.anchor_size(area.center(), galley.size());
    painter
        .with_clip_rect(rect.intersect(painter.clip_rect()))
        .galley(position.min, galley, color);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2};

    #[test]
    fn the_instrument_stays_below_all_effects() {
        for height in [24.0, 46.0, 70.0, 294.0] {
            let chips = Rect::from_min_size(pos2(10.0, 20.0), vec2(88.0, height));
            for count in 0..=MAX_EFFECTS_PER_STRIP {
                let (effects, instrument) = split(chips, height.min(70.0), count);
                assert!(chips.contains_rect(effects), "{height} {count}: {effects}");
                let is_inside = chips.expand(0.01).contains_rect(instrument);
                assert!(is_inside, "{height} {count}: {instrument}");
                assert!(effects.bottom() < instrument.top());
                assert!(effects.height() >= 9.0 && instrument.height() >= 9.0);
                assert!(count < 2 || instrument.height() <= MAX_LINE);
            }
            // The usual height has room for two and the instrument.
            let (effects, _) = split(chips, height.min(70.0), 2);
            assert!(height < 46.0 || effects.height() + SPACING >= 2.0 * LINE);
        }
    }
}
