//! The rows between the ruler and the first track. They belong to the whole arrangement:
//! markers, tempo and master.

use egui::{
    Align2, DragValue, FontId, Id, Rangef, Rect, Role, Sense, Stroke, StrokeKind, Ui, UiBuilder,
    WidgetInfo, pos2, vec2,
};
use rustystudio_core::arrangement::{MAX_BPM, MIN_BPM};
use rustystudio_core::automation::AutomationTarget;
use rustystudio_core::edit::EditCommand;
use rustystudio_core::message::AudioCommand;

use super::{COLOR_STRIP, ROW_SPACING, Scale, paint_grid};
use crate::app::ViewState;
use crate::automation::{AutomationLanes, LANE_HEIGHT};
use crate::theme::colors;
use crate::track_controls::{self, Columns};

const ROW_HEIGHT: f32 = 30.0;
pub(super) const HEIGHT: f32 = 3.0 * (ROW_HEIGHT + ROW_SPACING);

/// The height of all rows, with the automation of the master if it is open.
pub(super) fn height(automation: &AutomationLanes) -> f32 {
    if automation.is_open(None) {
        HEIGHT + LANE_HEIGHT + ROW_SPACING
    } else {
        HEIGHT
    }
}

/// `rect` goes from the names on the left to the controls on the right, which begin after
/// `lanes`.
pub(super) fn show(
    ui: &mut Ui,
    rect: Rect,
    lanes: Rangef,
    scale: &Scale,
    view: &ViewState,
    automation: &mut AutomationLanes,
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
    if automation.is_open(None) {
        let top = master.bottom() + ROW_SPACING;
        let lane = Rect::from_x_y_ranges(rect.x_range(), top..=top + LANE_HEIGHT);
        let color = colors().text;
        automation.show(ui, lane, lanes, scale, view, None, color, commands);
    }
    if show_master(ui, controls, view, automation.is_open(None), commands) {
        automation.toggle(None);
    }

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

/// Limiter, gain and levels, in the same columns as those of a track. `automation` is whether
/// that of the master is open. Returns whether to change that.
fn show_master(
    ui: &mut Ui,
    rect: Rect,
    view: &ViewState,
    automation: bool,
    commands: &mut Vec<AudioCommand>,
) -> bool {
    let master = view.arrangement.master;
    let telemetry = &view.telemetry;
    let columns = Columns::new(rect);
    let id = Id::unique("master");
    let reduction = telemetry.gain_reduction_db;
    let limiter = track_controls::limiter(ui, columns.plugin, id, master.limiter, reduction);
    commands.extend(limiter.map(AudioCommand::SetLimiter));

    let name = "Gain of Master";
    let target = AutomationTarget::MasterGain;
    let gain = track_controls::gain_now(view, target, master.gain);
    let levels = telemetry.master_levels;
    let new =
        track_controls::gain_and_levels(ui, columns.gain, id.with("gain"), name, gain, levels);
    if view.is_automated(target) {
        track_controls::mark_automated(ui, columns.gain);
    }
    // The slider is small here, so there is a field for exact values as well.
    let field = columns.toggles.union(columns.more_toggles);
    let (field, button) = field.split_left_right_at_x(field.right() - 19.0);
    let field = field.with_max_x(field.right() - 2.0);
    let typed = track_controls::gain_field(ui, field, name, gain);
    new.or(typed)
        .send(target, AudioCommand::SetMasterGain, commands);
    let name = "Automation of Master";
    let clicked = track_controls::toggle(ui, button, id.with("automation"), "A", name, automation);
    // The row has almost the same colour as the button.
    let outline = Stroke::new(1.0, colors().button);
    let edge = button.shrink2(vec2(0.0, 1.0));
    ui.painter()
        .rect_stroke(edge, 3.0, outline, StrokeKind::Inside);
    clicked
}
