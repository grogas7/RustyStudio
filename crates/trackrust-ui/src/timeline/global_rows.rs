//! The rows between the ruler and the first track. They belong to the whole arrangement:
//! markers, tempo and master.

use egui::{
    Align2, Color32, DragValue, FontId, Id, Rangef, Rect, Role, Sense, Ui, UiBuilder, WidgetInfo,
    pos2, vec2,
};
use trackrust_core::arrangement::{MAX_BPM, MIN_BPM};
use trackrust_core::edit::EditCommand;
use trackrust_core::message::AudioCommand;

use super::{COLOR_STRIP, ROW_SPACING, Scale, paint_grid};
use crate::app::ViewState;
use crate::theme::colors;
use crate::track_controls::{self, Columns};

const ROW_HEIGHT: f32 = 30.0;
pub(super) const HEIGHT: f32 = 3.0 * (ROW_HEIGHT + ROW_SPACING);

/// What counts as silence in the field for the gain, in decibels.
const SILENCE_DB: f64 = -60.0;
/// Twice the amplitude, which is [`MAX_GAIN`](trackrust_core::arrangement::MAX_GAIN).
const MAX_DB: f64 = 6.02;

/// `rect` goes from the names on the left to the controls on the right, which begin after
/// `lanes`.
pub(super) fn show(
    ui: &mut Ui,
    rect: Rect,
    lanes: Rangef,
    scale: &Scale,
    view: &ViewState,
    commands: &mut Vec<AudioCommand>,
) {
    let mut top = rect.top();
    let mut next = |ui: &Ui, name| {
        let row = Rect::from_x_y_ranges(rect.x_range(), top..=top + ROW_HEIGHT);
        top += ROW_HEIGHT + ROW_SPACING;
        paint_row(ui, row, lanes, scale, view, name);
        row
    };
    // There are no markers in 0.1. The row is there for the layout, and stays empty.
    next(ui, "Marker");
    let tempo = next(ui, "Tempo");
    show_tempo(ui, tempo, lanes, scale, view, commands);
    let master = next(ui, "Master");
    let controls = Rangef::new(lanes.max, master.right() - COLOR_STRIP);
    let controls = Rect::from_x_y_ranges(controls, master.y_range());
    show_master(ui, controls, view, commands);

    // Sets the tracks apart from all of this.
    let y = rect.bottom() - ROW_SPACING / 2.0;
    ui.painter().hline(rect.x_range(), y, (1.0, colors().text));
}

fn paint_row(ui: &Ui, row: Rect, lanes: Rangef, scale: &Scale, view: &ViewState, name: &str) {
    let painter = ui.painter();
    let lane = Rect::from_x_y_ranges(lanes, row.y_range());
    painter.rect_filled(row, 0.0, colors().global_header);
    painter.rect_filled(lane, 0.0, colors().global_lane);
    paint_grid(
        &painter.with_clip_rect(lane),
        lane,
        scale,
        &view.arrangement,
    );
    for x in [row.left(), row.right() - COLOR_STRIP] {
        let strip = Rect::from_min_size(pos2(x, row.top()), vec2(COLOR_STRIP - 1.0, row.height()));
        painter.rect_filled(strip, 1.0, colors().text);
    }
    painter.text(
        pos2(row.left() + COLOR_STRIP + 6.0, row.top() + 5.0),
        Align2::LEFT_TOP,
        name,
        FontId::proportional(13.0),
        colors().text,
    );
}

/// The tempo is the same everywhere, so its fields are at the first beat, or at the left edge
/// if that is out of view.
fn show_tempo(
    ui: &mut Ui,
    row: Rect,
    lanes: Rangef,
    scale: &Scale,
    view: &ViewState,
    commands: &mut Vec<AudioCommand>,
) {
    let arrangement = &view.arrangement;
    let lane = Rect::from_x_y_ranges(lanes, row.y_range());
    let start = scale.x(0.0).max(lanes.min);
    let line = Rangef::new(start, lanes.max);
    let painter = ui.painter_at(lane);
    painter.hline(
        line,
        row.center().y,
        (1.0, colors().green.gamma_multiply(0.6)),
    );
    painter.vline(start, row.y_range(), (1.0, colors().text));

    let field = Rect::from_min_size(pos2(start + 4.0, row.top() + 5.0), vec2(58.0, 20.0));
    let mut bpm = arrangement.bpm;
    let mut changed = false;
    ui.scope_builder(UiBuilder::new().max_rect(field), |ui| {
        ui.set_clip_rect(lane.intersect(ui.clip_rect()));
        ui.spacing_mut().interact_size = field.size();
        let value = DragValue::new(&mut bpm)
            .range(MIN_BPM..=MAX_BPM)
            .speed(0.25)
            .fixed_decimals(2);
        changed = ui
            .add_sized(field.size(), value)
            .accessible_name("Tempo in the tempo row")
            .on_hover_text("Beats per minute. Drag or click to change the tempo.")
            .changed();
    });
    if changed {
        commands.push(AudioCommand::Edit(EditCommand::SetBpm { bpm }));
    }

    let (count, note_value) = arrangement.time_sig;
    let text = format!("{count}/{note_value}");
    let position = pos2(field.right() + 8.0, row.center().y);
    let font = FontId::proportional(12.0);
    let behind = Rect::from_center_size(position + vec2(10.0, 0.0), vec2(26.0, 16.0));
    painter.rect_filled(behind, 0.0, colors().global_lane);
    let drawn = painter.text(position, Align2::LEFT_CENTER, &text, font, colors().text);
    // The grid of the timeline would have to follow, which it cannot do yet.
    ui.interact(drawn, Id::unique("time signature"), Sense::hover())
        .on_hover_text("The time signature cannot be changed yet")
        .widget_info(|| WidgetInfo::labeled(Role::Label, true, format!("Time signature {text}")));
}

/// Limiter, gain and levels, in the same columns as those of a track.
fn show_master(ui: &mut Ui, rect: Rect, view: &ViewState, commands: &mut Vec<AudioCommand>) {
    let master = view.arrangement.master;
    let telemetry = &view.telemetry;
    let columns = Columns::new(rect);

    let (limiter, reduction) = columns
        .plugin
        .split_left_right_at_x(columns.plugin.left() + 34.0);
    let id = Id::unique("master");
    let name = "Limiter of the master";
    if track_controls::toggle(ui, limiter, id.with("limiter"), "LIM", name, master.limiter) {
        commands.push(AudioCommand::SetLimiter(!master.limiter));
    }
    if master.limiter {
        show_reduction(ui, reduction, telemetry.gain_reduction_db);
    }

    let name = "Gain of Master";
    let fader = columns.fader;
    if let Some(gain) = track_controls::gain_fader(ui, fader, id.with("gain"), name, master.gain) {
        commands.push(AudioCommand::SetMasterGain(gain));
    }
    let (left, right) = columns.level.split_left_right_at_fraction(0.5);
    for (side, level) in [left, right].into_iter().zip(telemetry.master_levels) {
        track_controls::paint_level(ui, side.shrink2(vec2(0.5, 0.0)), level);
    }

    // The fader is small here, so there is a field for exact values as well.
    let field = columns.toggles.union(columns.monitor);
    let mut db = gain_to_db(master.gain);
    let mut changed = false;
    let value = DragValue::new(&mut db)
        .range(SILENCE_DB..=MAX_DB)
        .speed(0.1)
        .custom_formatter(|db, _| {
            if db <= SILENCE_DB {
                "silent".into()
            } else {
                format!("{db:+.1} dB")
            }
        })
        .custom_parser(|text| text.trim().trim_end_matches("dB").trim().parse().ok());
    ui.scope_builder(UiBuilder::new().max_rect(field), |ui| {
        ui.style_mut().override_font_id = Some(FontId::proportional(11.0));
        ui.spacing_mut().button_padding.x = 1.0;
        changed = ui
            .add_sized(field.size(), value)
            .accessible_name("Gain of Master in decibels")
            .on_hover_text("Drag or click to change the gain of the master")
            .changed();
    });
    if changed {
        commands.push(AudioCommand::SetMasterGain(db_to_gain(db)));
    }
}

/// By how much the limiter turns the sound down at the moment.
fn show_reduction(ui: &Ui, rect: Rect, db: f32) {
    let text = format!("GR {db:.1}");
    let color: Color32 = if db >= 0.05 {
        colors().red
    } else {
        colors().weak_text
    };
    let font = FontId::proportional(11.0);
    let drawn = ui
        .painter()
        .text(rect.center(), Align2::CENTER_CENTER, &text, font, color);
    ui.interact(drawn, Id::unique("gain reduction"), Sense::hover())
        .on_hover_text("Gain reduction: how many decibels the limiter takes away right now")
        .widget_info(|| WidgetInfo::labeled(Role::Label, true, format!("Gain reduction {db:.1}")));
}

fn gain_to_db(gain: f32) -> f64 {
    (20.0 * f64::from(gain).max(1e-9).log10()).max(SILENCE_DB)
}

fn db_to_gain(db: f64) -> f32 {
    if db <= SILENCE_DB {
        0.0
    } else {
        10.0_f64.powf(db / 20.0) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trackrust_core::arrangement::MAX_GAIN;

    #[test]
    fn gains_convert_to_decibels_and_back() {
        assert_eq!(gain_to_db(1.0), 0.0);
        assert!((gain_to_db(0.5) + 6.02).abs() < 0.01);
        assert_eq!(gain_to_db(0.0), SILENCE_DB);
        assert_eq!(db_to_gain(SILENCE_DB), 0.0);
        assert!((db_to_gain(MAX_DB) - MAX_GAIN).abs() < 0.001);
        for gain in [0.01, 0.3, 1.0, 1.7] {
            assert!((db_to_gain(gain_to_db(gain)) - gain).abs() < 1e-5);
        }
    }
}
