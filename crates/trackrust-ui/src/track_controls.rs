//! The controls at the right end of a track's row: plugin, pan, gain, level, mute, solo and
//! whether the track can be heard.

use egui::{
    Align2, Color32, CursorIcon, FontId, Id, Rect, Response, Role, Sense, Stroke, StrokeKind, Ui,
    WidgetInfo, accesskit, pos2, vec2,
};
use trackrust_core::arrangement::{MAX_GAIN, Track};
use trackrust_core::message::AudioCommand;

use crate::icons;
use crate::theme::colors;

pub(crate) const WIDTH: f32 = 220.0;

const MARGIN: f32 = 3.0;
const CHIP_WIDTH: f32 = 84.0;
const FADER_WIDTH: f32 = 44.0;
const LEVEL_WIDTH: f32 = 16.0;
const TOGGLE_WIDTH: f32 = 26.0;
const PAN_HEIGHT: f32 = 9.0;

/// Where the controls are. The master has the same columns, so that they line up.
pub(crate) struct Columns {
    pub plugin: Rect,
    pub fader: Rect,
    pub level: Rect,
    pub toggles: Rect,
    /// What is left at the right end.
    pub monitor: Rect,
}

impl Columns {
    pub fn new(rect: Rect) -> Self {
        let area = rect.shrink(MARGIN);
        let mut left = area.left();
        let mut next = |width: f32| {
            let part = Rect::from_min_size(pos2(left, area.top()), vec2(width, area.height()));
            left += width + MARGIN;
            part
        };
        Self {
            plugin: next(CHIP_WIDTH),
            fader: next(FADER_WIDTH),
            level: next(LEVEL_WIDTH),
            toggles: next(TOGGLE_WIDTH),
            monitor: Rect::from_min_max(pos2(left, area.top()), area.max),
        }
    }
}

/// What a track's controls ask for, apart from the commands.
pub(crate) enum Request {
    ShowPlugins,
}

/// `show_output` is whether to show if the track can be heard.
pub(crate) fn show(
    ui: &mut Ui,
    rect: Rect,
    track: &Track,
    audible: bool,
    level: f32,
    show_output: bool,
    commands: &mut Vec<AudioCommand>,
) -> Option<Request> {
    ui.painter().rect_filled(rect, 0.0, colors().header);
    let Columns {
        plugin,
        fader,
        level: level_rect,
        toggles,
        monitor,
    } = Columns::new(rect);
    let id = Id::unique("track controls").with(track.id);

    let request = plugin_chip(ui, plugin, id.with("plugin"), track);

    let (pan_rect, gain_rect) = fader.split_top_bottom_at_y(fader.top() + PAN_HEIGHT);
    if let Some(pan) = pan_slider(ui, pan_rect, id.with("pan"), track) {
        commands.push(AudioCommand::SetTrackPan {
            track_id: track.id,
            pan,
        });
    }
    let gain_rect = gain_rect.with_min_y(gain_rect.top() + 2.0);
    let name = format!("Gain of {}", track.name);
    if let Some(gain) = gain_fader(ui, gain_rect, id.with("gain"), &name, track.gain) {
        commands.push(AudioCommand::SetTrackGain {
            track_id: track.id,
            gain,
        });
    }

    paint_level(ui, level_rect, level);

    let (mute, solo) = toggles.split_top_bottom_at_fraction(0.5);
    let name = format!("Mute {}", track.name);
    if toggle(ui, mute, id.with("mute"), "M", &name, track.mute) {
        commands.push(AudioCommand::SetTrackMute {
            track_id: track.id,
            mute: !track.mute,
        });
    }
    let name = format!("Solo {}", track.name);
    if toggle(ui, solo, id.with("solo"), "S", &name, track.solo) {
        commands.push(AudioCommand::SetTrackSolo {
            track_id: track.id,
            solo: !track.solo,
        });
    }

    if !show_output {
        return request;
    }
    let color = if audible {
        colors().text
    } else {
        colors().raised
    };
    icons::speaker(ui.painter(), monitor.center(), 8.0, color, audible);
    ui.interact(monitor, id.with("monitor"), Sense::hover())
        .on_hover_text(match (audible, track.mute) {
            (true, _) => "This track can be heard",
            (false, true) => "Silent because it is muted",
            (false, false) => "Silent because another track is soloed",
        });
    request
}

fn plugin_chip(ui: &mut Ui, rect: Rect, id: Id, track: &Track) -> Option<Request> {
    let response = ui.interact(rect, id, Sense::click());
    let name = track.plugin.as_ref().map(|plugin| plugin.name.as_str());
    response.widget_info(|| {
        let label = format!("Plugin of {}: {}", track.name, name.unwrap_or("None"));
        WidgetInfo::labeled(Role::Button, true, label)
    });
    let (fill, text) = match name {
        Some(_) => (colors().raised, colors().strong_text),
        None => (colors().lane, colors().weak_text),
    };
    let stroke = if response.hovered() || response.has_focus() {
        Stroke::new(1.0, colors().accent)
    } else {
        Stroke::new(1.0, colors().raised)
    };
    let painter = ui.painter();
    painter.rect(rect, 6.0, fill, stroke, StrokeKind::Inside);
    let galley = painter.layout(
        name.unwrap_or("None").to_owned(),
        FontId::proportional(11.5),
        text,
        rect.width() - 10.0,
    );
    let position = Align2::CENTER_CENTER.anchor_size(rect.center(), galley.size());
    painter
        .with_clip_rect(rect.intersect(painter.clip_rect()))
        .galley(position.min, galley, text);
    response
        .on_hover_text("Choose a plugin for this track")
        .clicked()
        .then_some(Request::ShowPlugins)
}

/// Returns a new pan if the user changes it.
fn pan_slider(ui: &mut Ui, rect: Rect, id: Id, track: &Track) -> Option<f32> {
    let response = ui
        .interact(rect, id, Sense::click_and_drag())
        .on_hover_and_drag_cursor(CursorIcon::ResizeHorizontal);
    let name = format!("Pan of {}", track.name);
    response.widget_info(|| WidgetInfo::slider(true, track.pan.into(), &name));

    ui.painter().rect_filled(rect, 2.0, colors().display);
    let track_range = rect.x_range().shrink(4.0);
    let x = egui::lerp(track_range, (track.pan + 1.0) / 2.0);
    let marker = Rect::from_center_size(pos2(x, rect.center().y), vec2(3.0, rect.height() - 3.0));
    ui.painter().rect_filled(marker, 1.0, colors().fader_line);

    let new = dragged_to(&response).map(|pointer| {
        let pan = egui::remap(pointer.x, track_range, -1.0..=1.0).clamp(-1.0, 1.0);
        // Makes the centre easy to hit.
        if pan.abs() < 0.06 { 0.0 } else { pan }
    });
    let percent = (track.pan.abs() * 100.0).round();
    let position = match track.pan {
        pan if pan < 0.0 => format!("{percent}% left"),
        pan if pan > 0.0 => format!("{percent}% right"),
        _ => "centre".into(),
    };
    finish_slider(ui, response, &format!("Pan: {position}"), new, 0.0)
}

/// Returns a new gain if the user changes it.
pub(crate) fn gain_fader(ui: &mut Ui, rect: Rect, id: Id, name: &str, gain: f32) -> Option<f32> {
    let response = ui
        .interact(rect, id, Sense::click_and_drag())
        .on_hover_and_drag_cursor(CursorIcon::ResizeVertical);
    response.widget_info(|| WidgetInfo::slider(true, gain.into(), name));

    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, colors().display);
    let inside = rect.shrink(2.0);
    let y = egui::lerp(inside.bottom()..=inside.top(), fader_position(gain));
    painter.rect_filled(inside.with_min_y(y), 1.0, colors().fader_fill);
    painter.hline(
        inside.x_range(),
        y.max(inside.top() + 1.0),
        (2.0, colors().fader_line),
    );

    let new = dragged_to(&response).map(|pointer| {
        let position = egui::remap(pointer.y, inside.bottom()..=inside.top(), 0.0..=1.0);
        fader_gain(position)
    });
    finish_slider(ui, response, &format!("Gain: {}", decibels(gain)), new, 1.0)
}

/// Where the pointer is, if it is moving a slider.
fn dragged_to(response: &Response) -> Option<egui::Pos2> {
    (response.clicked() || response.dragged())
        .then(|| response.interact_pointer_pos())
        .flatten()
}

/// Adds what both sliders have in common: a tooltip, a reset by double click, and changes by
/// assistive technology.
fn finish_slider(
    ui: &Ui,
    response: Response,
    tooltip: &str,
    dragged: Option<f32>,
    default: f32,
) -> Option<f32> {
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.add_action(accesskit::Action::SetValue);
    });
    let requested = ui.input(|input| {
        input
            .accesskit_action_requests(response.id, accesskit::Action::SetValue)
            .filter_map(|request| match request.data {
                Some(accesskit::ActionData::NumericValue(value)) => Some(value as f32),
                _ => None,
            })
            .last()
    });
    let reset = response.double_clicked().then_some(default);
    if response.dragged() {
        response.show_tooltip_text(tooltip);
    } else {
        response.on_hover_text(format!("{tooltip}\nDouble-click to reset"));
    }
    requested.or(reset).or(dragged)
}

/// How far up the fader is for a gain. The curve leaves most of the way to the range that is
/// used the most: 0 dB is at 70%.
fn fader_position(gain: f32) -> f32 {
    (gain / MAX_GAIN).clamp(0.0, 1.0).sqrt()
}

/// The opposite of [`fader_position`].
fn fader_gain(position: f32) -> f32 {
    let gain = position.clamp(0.0, 1.0).powi(2) * MAX_GAIN;
    // Makes 0 dB easy to hit.
    if (gain - 1.0).abs() < 0.04 { 1.0 } else { gain }
}

pub(crate) fn decibels(gain: f32) -> String {
    if gain <= 0.0 {
        "silent".into()
    } else {
        format!("{:+.1} dB", 20.0 * gain.log10())
    }
}

/// Shows how loud the track is right now, on a scale in decibels.
pub(crate) fn paint_level(ui: &Ui, rect: Rect, level: f32) {
    const LOWEST: f32 = -60.0;
    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, colors().display);
    let inside = rect.shrink(2.0);
    let height = 1.0 - (20.0 * level.max(1e-6).log10() / LOWEST).clamp(0.0, 1.0);
    if height > 0.0 {
        let y = egui::lerp(inside.bottom()..=inside.top(), height);
        let color = if level >= 1.0 {
            colors().red
        } else {
            colors().green
        };
        painter.rect_filled(inside.with_min_y(y), 1.0, color);
    }
}

/// Returns whether it was clicked.
pub(crate) fn toggle(ui: &mut Ui, rect: Rect, id: Id, letter: &str, name: &str, on: bool) -> bool {
    let rect = rect.shrink2(vec2(0.0, 1.0));
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, on, name));
    let fill = match (on, response.hovered()) {
        (true, _) => colors().accent,
        (false, true) => colors().raised.lerp_to_gamma(colors().text, 0.15),
        (false, false) => colors().raised,
    };
    ui.painter().rect_filled(rect, 3.0, fill);
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        letter,
        FontId::proportional(if letter.len() > 1 { 11.0 } else { 13.0 }),
        if on { Color32::WHITE } else { colors().text },
    );
    response.on_hover_text(name).clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fader_positions_convert_both_ways() {
        for gain in [0.0, 0.1, 0.5, 1.0, 1.5, MAX_GAIN] {
            assert!((fader_gain(fader_position(gain)) - gain).abs() < 1e-5);
        }
        assert_eq!(fader_gain(-1.0), 0.0);
        assert_eq!(fader_gain(9.0), MAX_GAIN);
        // Close to 0 dB counts as 0 dB.
        assert_eq!(fader_gain(0.71), 1.0);
    }

    #[test]
    fn gains_are_shown_in_decibels() {
        assert_eq!(decibels(1.0), "+0.0 dB");
        assert_eq!(decibels(0.5), "-6.0 dB");
        assert_eq!(decibels(0.0), "silent");
    }
}
