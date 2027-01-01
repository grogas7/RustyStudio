//! The timeline: a ruler, a row for each track with its clips, and the playhead.
//!
//! Rows scroll vertically with egui's scroll area. Time scrolls and zooms on its own, because
//! track names on the left and controls on the right have to stay where they are. Dragging with the
//! middle button of the mouse moves both at once, and never does anything else.
//!
//! This is where the pointer meets the clips. What it does to them is up to the
//! [editor](crate::editor).

mod global_rows;

use std::ops::Range;

use egui::style::ScrollAnimation;
use egui::{
    Align2, Button, CursorIcon, Event, FontId, Id, Key, Modifiers, Painter, PointerButton, Pos2,
    Rangef, Rect, Response, Role, ScrollArea, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder,
    WidgetInfo, pos2, vec2,
};
use rustystudio_core::arrangement::{
    Arrangement, ClipRef, MAX_TRACK_HEIGHT, MIN_TRACK_HEIGHT, TimeSelection, Track,
    beats_to_samples, samples_to_beats,
};
use rustystudio_core::edit::EditCommand;
use rustystudio_core::message::AudioCommand;
use rustystudio_core::mixer::StripId;

use crate::action::Action;
use crate::action::keys_are_free;
use crate::app::ViewState;
use crate::automation::{self, AutomationLanes, LANE_HEIGHT};
use crate::editor::{Editor, Place, split_at};
use crate::theme::colors;
use crate::{clip, track_controls};

const RULER_HEIGHT: f32 = 26.0;
/// Unless the user has chosen another one, see [`Track::height`], or there are many effects.
const ROW_HEIGHT: f32 = 52.0;
const ROW_SPACING: f32 = 2.0;
/// How much of a row belongs to its lower edge, which can be dragged. The space below it does as well.
const ROW_EDGE: f32 = 3.0;
pub(crate) const HEADER_WIDTH: f32 = 96.0;
/// How red the lane of a track is while something is recorded to it.
pub(crate) const RECORDED_LANE: f32 = 0.12;
pub(crate) const COLOR_STRIP: f32 = 4.0;
const SCROLL_BAR_HEIGHT: f32 = 12.0;
/// For the vertical scroll bar.
pub(crate) const RIGHT_MARGIN: f32 = 12.0;

/// Space before the first beat, so that the playhead can be seen there.
const START_MARGIN: f32 = 12.0;

const MIN_PIXELS_PER_BEAT: f64 = 0.02;
const MAX_PIXELS_PER_BEAT: f64 = 4_000.0;
const ZOOM_STEP: f64 = 1.5;

/// How close to the edge of the timeline a drag scrolls it, and how fast at most, in points
/// and points per second.
const DRAG_SCROLL_MARGIN: f32 = 16.0;
const DRAG_SCROLL_SPEED: f32 = 900.0;

/// How opaque a clip is while it is being dragged: at its old place, and at the new one.
const LIFTED_OPACITY: f32 = 0.35;
const PREVIEW_OPACITY: f32 = 0.7;

/// What an empty arrangement shows with [`Zoom::Fit`], and how far it can be scrolled.
const EMPTY_BARS_FIT: f64 = 8.0;
const EMPTY_BARS_SCROLL: f64 = 64.0;

/// How to get around, for the ruler and the scroll bar.
const NAVIGATION: &str = "Wheel: scroll through the tracks, or in time if all of them are in view\n\
    Shift+wheel: scroll in time\n\
    Ctrl+wheel: zoom around the pointer\n\
    Drag with the middle button: move the view";

/// What the timeline asks for, apart from the commands.
pub(crate) enum Request {
    SelectTrack(u64),
    /// Something about the plugin of a track.
    Do(Action),
    /// Select the track and show the parameters of its instrument.
    ShowInstrument(u64),
    /// Select the track and edit the notes of one of its clips.
    EditNotes {
        track_id: u64,
        clip_id: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Zoom {
    In,
    Out,
    /// To the whole arrangement.
    Fit,
}

/// Which part of the arrangement is in view, and what is being done to it.
pub(crate) struct Timeline {
    pixels_per_beat: f64,
    /// The beat at the left edge.
    scroll: f64,
    /// The width of the lanes when they were last drawn.
    width: f32,
    rows: RowScroll,
    /// Where the pointer was in the last frame, while the middle button moves the view.
    pan: Option<Pos2>,
    /// Whether to keep the playhead in view while it moves.
    pub follow: bool,
    pub editor: Editor,
    pub automation: AutomationLanes,
}

/// How far the rows of the tracks are scrolled. That is up to the scroll area, unless the user does it
/// somewhere else.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct RowScroll {
    /// How much is out of view at the top, in points.
    offset: f32,
    /// The most that this can be. Zero if there is room for all rows.
    limit: f32,
    /// Whether the scroll area has yet to go to `offset`.
    moved: bool,
}

impl RowScroll {
    fn scroll_by(&mut self, distance: f32) {
        let offset = (self.offset + distance).clamp(0.0, self.limit);
        self.moved |= offset != self.offset;
        self.offset = offset;
    }

    /// Whether any row is out of view.
    fn is_possible(&self) -> bool {
        self.limit > 0.5
    }
}

impl Default for Timeline {
    fn default() -> Self {
        Self {
            pixels_per_beat: 32.0,
            scroll: 0.0,
            width: 800.0,
            rows: RowScroll::default(),
            pan: None,
            follow: true,
            editor: Editor::default(),
            automation: AutomationLanes::default(),
        }
    }
}

/// Converts between beats and positions on the screen.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Scale {
    /// Where `scroll` is.
    left: f32,
    scroll: f64,
    pixels_per_beat: f64,
}

impl Scale {
    pub fn x(&self, beat: f64) -> f32 {
        self.left + ((beat - self.scroll) * self.pixels_per_beat) as f32
    }

    pub fn beat(&self, x: f32) -> f64 {
        self.scroll + f64::from(x - self.left) / self.pixels_per_beat
    }

    pub fn beats(&self, x: Rangef) -> Range<f64> {
        self.beat(x.min).max(0.0)..self.beat(x.max)
    }
}

/// The areas of the timeline on the screen.
struct Areas {
    ruler: Rect,
    /// The rows that are not tracks, see [`global_rows`].
    globals: Rect,
    /// All rows, from the track names to the controls.
    rows: Rect,
    /// The part of the rows that shows clips.
    lanes: Rangef,
    scroll_bar: Rect,
}

impl Areas {
    /// `globals` is the height of the rows that are not tracks.
    fn new(rect: Rect, globals: f32) -> Self {
        let lanes = Rangef::new(
            rect.left() + HEADER_WIDTH,
            (rect.right() - RIGHT_MARGIN - track_controls::WIDTH).max(rect.left() + HEADER_WIDTH),
        );
        let (ruler, rest) = rect.split_top_bottom_at_y(rect.top() + RULER_HEIGHT);
        let (globals, rest) = rest.split_top_bottom_at_y(rest.top() + globals);
        let (rows, scroll_bar) = rest.split_top_bottom_at_y(rest.bottom() - SCROLL_BAR_HEIGHT);
        Self {
            ruler: Rect::from_x_y_ranges(lanes, ruler.y_range()),
            globals: globals.with_max_x(globals.right() - RIGHT_MARGIN),
            rows,
            lanes,
            scroll_bar: Rect::from_x_y_ranges(lanes, scroll_bar.y_range()).shrink2(vec2(0.0, 3.0)),
        }
    }
}

impl Timeline {
    /// Goes back to the start, because another project has been opened. What was copied can still
    /// be pasted.
    pub fn forget_project(&mut self) {
        *self = Self {
            width: self.width,
            follow: self.follow,
            editor: self.editor.with_same_clipboard(),
            ..Self::default()
        };
    }

    /// `selected` is the track that gets imported files.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        view: &ViewState,
        selected: Option<u64>,
        commands: &mut Vec<AudioCommand>,
    ) -> Option<Request> {
        let arrangement = &view.arrangement;
        let telemetry = &view.telemetry;
        let playhead = samples_to_beats(telemetry.position, arrangement.bpm, telemetry.sample_rate);

        let rect = ui.available_rect_before_wrap();
        let areas = Areas::new(rect, global_rows::height(&self.automation));
        ui.painter().rect_filled(rect, 0.0, colors().timeline);
        self.width = areas.lanes.span();
        if take_keyboard(ui, rect) {
            self.editor.keys_are_for_notes = false;
        }
        self.handle_input(ui, &areas, playhead);
        if telemetry.playing && self.follow {
            self.follow_playhead(playhead);
        }
        self.show_scroll_bar(ui, areas.scroll_bar, arrangement, playhead);
        let scale = self.scale(areas.lanes);
        self.editor
            .handle_keys(ui, view, selected, playhead, commands);

        let lanes = Rect::from_x_y_ranges(areas.lanes, areas.rows.y_range());
        paint_grid(&ui.painter_at(lanes), lanes, &scale, arrangement);
        if ui.input(|input| input.key_pressed(Key::Escape)) {
            self.automation.cancel_drag();
        }
        let editor = &mut self.editor;
        let automation = &mut self.automation;
        let scroll = &mut self.rows;
        let request = show_rows(
            ui, &areas, &scale, scroll, view, selected, editor, automation, commands,
        );
        let (globals, lanes) = (areas.globals, areas.lanes);
        global_rows::show(ui, globals, lanes, &scale, view, automation, commands);
        if view.settings.loop_over_tracks {
            paint_loop_over_tracks(ui, &areas, &scale, view);
        }
        if let Some(beat) = show_ruler(ui, areas.ruler, &scale, view, editor) {
            let sample = beats_to_samples(beat, arrangement.bpm, telemetry.sample_rate);
            commands.push(AudioCommand::Seek(sample as u64));
        }
        paint_time_selection(ui, &areas, &scale, editor);
        paint_playhead(ui, &areas, scale.x(playhead));
        self.scroll_with_drag(ui, areas.lanes);
        if self.pan.is_some() {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        }
        ui.allocate_rect(rect, Sense::hover());
        request
    }

    pub fn zoom(&mut self, zoom: Zoom, arrangement: &Arrangement, playhead: f64) {
        match zoom {
            Zoom::In => self.zoom_by(ZOOM_STEP, self.zoom_center(playhead)),
            Zoom::Out => self.zoom_by(1.0 / ZOOM_STEP, self.zoom_center(playhead)),
            Zoom::Fit => {
                let beats = match arrangement.end_beat() {
                    end if end > 0.0 => end,
                    _ => arrangement.beats_per_bar() * EMPTY_BARS_FIT,
                };
                let width = f64::from((self.width - 2.0 * START_MARGIN).max(1.0));
                self.pixels_per_beat =
                    (width / beats).clamp(MIN_PIXELS_PER_BEAT, MAX_PIXELS_PER_BEAT);
                self.scroll = 0.0;
            }
        }
    }

    /// Moves the playhead to the start of the selected clips, or to their end. Without any
    /// selected, to that of the arrangement. Returns the command for it.
    pub fn jump(&mut self, view: &ViewState, to_end: bool) -> AudioCommand {
        let arrangement = &view.arrangement;
        let beat = match (self.editor.selected_time(arrangement), to_end) {
            (Some(selected), false) => selected.start,
            (Some(selected), true) => selected.end,
            (None, false) => 0.0,
            (None, true) => arrangement.end_beat(),
        };
        self.reveal(beat);
        let sample = beats_to_samples(beat, arrangement.bpm, view.telemetry.sample_rate);
        AudioCommand::Seek(sample as u64)
    }

    /// Scrolls so that a beat is in view, if it is not.
    pub fn reveal(&mut self, beat: f64) {
        let visible = self.visible_beats();
        if !(self.scroll..self.scroll + visible * 0.95).contains(&beat) {
            self.scroll = (beat - visible / 2.0).max(0.0);
        }
    }

    /// How time is shown in lanes at this place. The piano roll uses the same, so that its lines
    /// are right below those of the timeline.
    pub fn scale(&self, lanes: Rangef) -> Scale {
        Scale {
            left: lanes.min + START_MARGIN,
            scroll: self.scroll,
            pixels_per_beat: self.pixels_per_beat,
        }
    }

    /// Turns the page when the playhead reaches the right edge, or if it is somewhere else
    /// altogether. Not during a drag, which would lose its place, or while the user moves the view.
    fn follow_playhead(&mut self, playhead: f64) {
        let visible = self.visible_beats();
        let page = self.scroll..self.scroll + visible * 0.95;
        if !page.contains(&playhead) && !self.is_dragging() && self.pan.is_none() {
            self.scroll = (playhead - visible * 0.05).max(0.0);
        }
    }

    fn is_dragging(&self) -> bool {
        self.editor.is_dragging() || self.automation.is_dragging()
    }

    /// Scrolls in time while something is dragged to the left or right edge.
    fn scroll_with_drag(&mut self, ui: &Ui, lanes: Rangef) {
        if self.is_dragging()
            && let Some(pointer) = ui.input(|input| input.pointer.latest_pos())
            && let Some(speed) = drag_scroll_speed(pointer.x, lanes)
        {
            let points = speed * ui.input(|input| input.stable_dt).min(0.1);
            self.scroll = (self.scroll + f64::from(points) / self.pixels_per_beat).max(0.0);
            ui.ctx().request_repaint();
        }
    }

    fn visible_beats(&self) -> f64 {
        f64::from(self.width) / self.pixels_per_beat
    }

    /// The buttons and keys zoom around the playhead, if it is in view.
    fn zoom_center(&self, playhead: f64) -> f64 {
        let visible = self.scroll..self.scroll + self.visible_beats();
        if visible.contains(&playhead) {
            playhead
        } else {
            self.scroll + self.visible_beats() / 2.0
        }
    }

    /// Changes the zoom so that `center` stays where it is on the screen.
    fn zoom_by(&mut self, factor: f64, center: f64) {
        let old = self.pixels_per_beat;
        self.pixels_per_beat = (old * factor).clamp(MIN_PIXELS_PER_BEAT, MAX_PIXELS_PER_BEAT);
        self.scroll = center - (center - self.scroll) * old / self.pixels_per_beat;
        self.scroll = self.scroll.max(0.0);
    }

    /// Ctrl and the mouse wheel zoom around the pointer. Shift and the wheel, or a touchpad,
    /// scroll in time. The keys + and - zoom as well.
    fn handle_input(&mut self, ui: &Ui, areas: &Areas, playhead: f64) {
        let lanes = Rect::from_x_y_ranges(areas.lanes, areas.ruler.top()..=areas.rows.bottom());
        self.handle_pan(ui, lanes);
        self.handle_wheel(ui, lanes);
        self.handle_plain_wheel(ui, lanes, areas.rows);
        if keys_are_free(ui) {
            let pressed =
                |keys: &[Key]| ui.input(|input| keys.iter().any(|key| input.key_pressed(*key)));
            if pressed(&[Key::Plus, Key::Equals]) {
                self.zoom_by(ZOOM_STEP, self.zoom_center(playhead));
            }
            if pressed(&[Key::Minus]) {
                self.zoom_by(1.0 / ZOOM_STEP, self.zoom_center(playhead));
            }
        }
    }

    /// Moves the view along with the pointer while the middle button is down, if that was pressed over
    /// `lanes`. What is there does not notice: it only cares about the other buttons.
    fn handle_pan(&mut self, ui: &Ui, lanes: Rect) {
        const BUTTON: PointerButton = PointerButton::Middle;
        let (pressed, down, pointer) = ui.input(|input| {
            let pointer = &input.pointer;
            (
                pointer.button_pressed(BUTTON),
                pointer.button_down(BUTTON),
                pointer.latest_pos(),
            )
        });
        if pressed && !self.is_dragging() && ui.rect_contains_pointer(lanes) {
            // The pointer may have moved on since then.
            let pressed_at = ui.input(|input| {
                input.events.iter().find_map(|event| match event {
                    Event::PointerButton { pos, button, .. } if *button == BUTTON => Some(*pos),
                    _ => None,
                })
            });
            self.pan = pressed_at.or(pointer);
        }
        if let (Some(last), Some(pointer)) = (self.pan, pointer) {
            let moved = pointer - last;
            self.scroll = (self.scroll - f64::from(moved.x) / self.pixels_per_beat).max(0.0);
            self.rows.scroll_by(-moved.y);
        }
        self.pan = pointer.filter(|_| down && self.pan.is_some());
    }

    /// The wheel without any key goes through the tracks. The scroll area does that by itself while the
    /// pointer is over the `rows`. If all of them are in view, the wheel scrolls in time.
    fn handle_plain_wheel(&mut self, ui: &Ui, lanes: Rect, rows: Rect) {
        if !ui.rect_contains_pointer(lanes) {
            return;
        }
        let scroll = ui.input(|input| input.smooth_scroll_delta().y);
        if scroll == 0.0 {
            return;
        }
        if !self.rows.is_possible() {
            self.scroll = (self.scroll - f64::from(scroll) / self.pixels_per_beat).max(0.0);
        } else if !ui.rect_contains_pointer(rows) {
            self.rows.scroll_by(-scroll);
        }
        ui.ctx().request_repaint();
    }

    /// Zooms and scrolls in time while the pointer is over `lanes`.
    pub fn handle_wheel(&mut self, ui: &Ui, lanes: Rect) {
        if let Some(pointer) = ui.input(|input| input.pointer.hover_pos())
            && ui.rect_contains_pointer(lanes)
        {
            let (zoom, scroll) =
                ui.input(|input| (input.zoom_delta(), input.smooth_scroll_delta()));
            if zoom != 1.0 {
                self.zoom_by(zoom.into(), self.scale(lanes.x_range()).beat(pointer.x));
            }
            self.scroll = (self.scroll - f64::from(scroll.x) / self.pixels_per_beat).max(0.0);
            if zoom != 1.0 || scroll.x != 0.0 {
                // What has been drawn already has to follow.
                ui.ctx().request_repaint();
            }
        }
    }

    /// Shows which part of the arrangement is in view, and keeps it within limits.
    fn show_scroll_bar(&mut self, ui: &Ui, rect: Rect, arrangement: &Arrangement, playhead: f64) {
        let furthest = arrangement
            .end_beat()
            .max(playhead)
            .max(arrangement.beats_per_bar() * EMPTY_BARS_SCROLL);
        let total = furthest + self.visible_beats();
        let pixels_per_beat = f64::from(rect.width()) / total;

        let response = ui.interact(
            rect,
            ui.scope_id().with("scroll bar"),
            Sense::click_and_drag(),
        );
        self.scroll += f64::from(response.drag_delta().x) / pixels_per_beat;
        if response.clicked()
            && let Some(pointer) = response.interact_pointer_pos()
        {
            let beat = f64::from(pointer.x - rect.left()) / pixels_per_beat;
            self.scroll = beat - self.visible_beats() / 2.0;
        }
        self.scroll = self.scroll.clamp(0.0, furthest);

        let left = rect.left() + (self.scroll * pixels_per_beat) as f32;
        // Large enough to be seen in very long arrangements. In a very narrow window, there may
        // be no room at all.
        let width = (self.visible_beats() * pixels_per_beat) as f32;
        let width = width.max(24.0).min(rect.width());
        let thumb = Rect::from_min_size(
            pos2(left.min(rect.right() - width), rect.top()),
            vec2(width, rect.height()),
        );
        let color = if response.hovered() || response.dragged() {
            colors().weak_text
        } else {
            colors().raised
        };
        ui.painter().rect_filled(rect, 3.0, colors().background);
        ui.painter().rect_filled(thumb, 3.0, color);
        response.on_hover_text(NAVIGATION);
    }
}

/// Clicking the timeline takes the keyboard away from whatever has it, such as a button that
/// was reached with the tab key. Otherwise, the shortcuts would not work. Returns whether that
/// has happened.
pub(crate) fn take_keyboard(ui: &Ui, rect: Rect) -> bool {
    let pressed = ui.input(|input| input.pointer.any_pressed()) && ui.rect_contains_pointer(rect);
    if pressed {
        ui.memory_mut(|memory| {
            if let Some(focused) = memory.focused() {
                memory.surrender_focus(focused);
            }
        });
    }
    pressed
}

/// How fast to scroll while something is dragged to `position`, which has to be close to
/// either end of `range`.
fn drag_scroll_speed(position: f32, range: Rangef) -> Option<f32> {
    let inside = range.shrink(DRAG_SCROLL_MARGIN);
    let beyond = position - position.clamp(inside.min.min(inside.max), inside.max);
    let speed = beyond / (3.0 * DRAG_SCROLL_MARGIN) * DRAG_SCROLL_SPEED;
    (beyond != 0.0).then(|| speed.clamp(-DRAG_SCROLL_SPEED, DRAG_SCROLL_SPEED))
}

/// The distance of grid lines in beats: the finest one that leaves `min_pixels` in between.
/// Goes from fractions of a beat over beats and bars to ever more bars.
fn grid_step(pixels_per_beat: f64, beats_per_bar: f64, min_pixels: f64) -> f64 {
    let fits = |step: &f64| step * pixels_per_beat >= min_pixels;
    [0.0625, 0.125, 0.25, 0.5, 1.0]
        .into_iter()
        .filter(|step| *step < beats_per_bar)
        .chain((0..32).map(|power| beats_per_bar * f64::from(1_u32 << power)))
        .find(fits)
        .unwrap_or(f64::INFINITY)
}

/// The multiples of `step` in a range of beats.
pub(crate) fn multiples(range: Range<f64>, step: f64) -> impl Iterator<Item = f64> {
    let first = (range.start / step).ceil() as u64;
    (first..)
        .map(move |index| index as f64 * step)
        .take_while(move |beat| *beat <= range.end)
}

fn is_multiple(beat: f64, step: f64) -> bool {
    let ratio = beat / step;
    (ratio - ratio.round()).abs() < 1e-6
}

pub(crate) fn paint_grid(painter: &Painter, rect: Rect, scale: &Scale, arrangement: &Arrangement) {
    let bar = arrangement.beats_per_bar();
    let step = grid_step(scale.pixels_per_beat, bar, 24.0);
    for beat in multiples(scale.beats(rect.x_range()), step) {
        let color = if is_multiple(beat, bar) {
            colors().grid_bar
        } else {
            colors().grid_beat
        };
        painter.vline(scale.x(beat), rect.y_range(), Stroke::new(1.0, color));
    }
}

/// Returns the beat that the user moves the playhead to with a click. Dragging selects time.
fn show_ruler(
    ui: &Ui,
    rect: Rect,
    scale: &Scale,
    view: &ViewState,
    editor: &mut Editor,
) -> Option<f64> {
    let arrangement = &view.arrangement;
    let response = ui.interact(rect, ui.scope_id().with("ruler"), Sense::click_and_drag());
    let name = "Ruler, click to move the playhead, drag to select time";
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));

    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, colors().background);
    let range = scale.beats(rect.x_range());

    // While looping, this is what is repeated. If the loop is off, it shows the range faintly.
    let looping = view.telemetry.looping;
    if let Some(range) = visible_loop(view) {
        let x = scale.x(range.start)..=scale.x(range.end);
        let band = Rect::from_x_y_ranges(x, rect.y_range());
        let (tint, line) = if looping {
            (colors().accent_tint, colors().accent)
        } else {
            (colors().accent_tint.gamma_multiply(0.4), colors().raised)
        };
        painter.rect_filled(band, 0.0, tint);
        painter.rect_filled(band.with_max_y(rect.top() + 4.0), 2.0, line);
    }

    let bar = arrangement.beats_per_bar();
    for beat in multiples(range.clone(), grid_step(scale.pixels_per_beat, bar, 12.0)) {
        let height = if is_multiple(beat, bar) {
            10.0
        } else if is_multiple(beat, 1.0) {
            7.0
        } else {
            4.0
        };
        let y = rect.bottom() - height..=rect.bottom();
        painter.vline(scale.x(beat), y, Stroke::new(1.0, colors().weak_text));
    }
    let label_step = grid_step(scale.pixels_per_beat, bar, 64.0).max(bar);
    // Starts one step earlier, in case a label reaches into view from the left.
    let labels = (range.start - label_step).max(0.0)..range.end;
    for beat in multiples(labels, label_step) {
        painter.text(
            pos2(scale.x(beat) + 3.0, rect.top() + 5.0),
            Align2::LEFT_TOP,
            format!("Bar {}", (beat / bar).round() as u64 + 1),
            FontId::proportional(11.0),
            colors().text,
        );
    }

    if let Some(origin) = drag_origin(ui, &response) {
        editor.begin_time_selection(scale.beat(origin.x));
    }
    if response.clicked() {
        let beat = scale.beat(response.interact_pointer_pos()?.x).max(0.0);
        let inside = |range: &TimeSelection| (range.start..range.end).contains(&beat);
        editor.time_selection = editor.time_selection.filter(inside);
        return Some(beat);
    }
    response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(format!(
            "Click: move the playhead\nDrag: select time\n{NAVIGATION}"
        ));
    None
}

/// The range of the loop, if there is anything to show.
pub(crate) fn visible_loop(view: &ViewState) -> Option<TimeSelection> {
    if view.telemetry.looping {
        view.arrangement.effective_loop()
    } else {
        view.arrangement.loop_range
    }
}

fn paint_loop_over_tracks(ui: &Ui, areas: &Areas, scale: &Scale, view: &ViewState) {
    let Some(range) = visible_loop(view) else {
        return;
    };
    let faint = if view.telemetry.looping { 0.35 } else { 0.15 };
    let x = Rangef::new(scale.x(range.start), scale.x(range.end));
    let area = Rect::from_x_y_ranges(areas.lanes, areas.globals.top()..=areas.rows.bottom());
    let painter = ui.painter_at(area);
    let band = Rect::from_x_y_ranges(x, area.y_range());
    painter.rect_filled(band, 0.0, colors().accent_tint.gamma_multiply(faint));
    for x in [x.min, x.max] {
        let color = colors().accent.gamma_multiply(2.0 * faint);
        painter.vline(x, area.y_range(), Stroke::new(1.0, color));
    }
}

/// The modifier keys at the time of the last click. They may have been released again since
/// then, even if that was in the same frame.
pub(crate) fn modifiers(ui: &Ui) -> Modifiers {
    ui.input(|input| {
        let clicked = input.events.iter().rev().find_map(|event| match event {
            Event::PointerButton { modifiers, .. } => Some(*modifiers),
            _ => None,
        });
        clicked.unwrap_or(input.modifiers)
    })
}

/// Where the primary button was pressed, if a drag begins now.
pub(crate) fn drag_origin(ui: &Ui, response: &Response) -> Option<Pos2> {
    let started = response.drag_started_by(PointerButton::Primary);
    started
        .then(|| ui.input(|input| input.pointer.press_origin()))
        .flatten()
}

fn paint_time_selection(ui: &Ui, areas: &Areas, scale: &Scale, editor: &Editor) {
    let Some(range) = editor.time_selection else {
        return;
    };
    let x = Rangef::new(scale.x(range.start), scale.x(range.end));
    let area = Rect::from_x_y_ranges(areas.lanes, areas.ruler.top()..=areas.rows.bottom());
    let painter = ui.painter_at(area);
    let selection = Rect::from_x_y_ranges(x, area.y_range());
    painter.rect_filled(selection, 0.0, colors().selection_tint);
    for x in [x.min, x.max] {
        painter.vline(x, area.y_range(), Stroke::new(1.0, colors().weak_text));
    }
}

fn paint_playhead(ui: &Ui, areas: &Areas, x: f32) {
    if !areas.lanes.contains(x) {
        return;
    }
    let bottom = areas.rows.bottom();
    let painter = ui.painter();
    let line = Stroke::new(1.5, colors().playhead);
    painter.vline(x, areas.ruler.bottom() - 9.0..=bottom, line);
    let tip = pos2(x, areas.ruler.bottom() - 1.0);
    let marker = vec![
        tip + vec2(-5.0, -10.0),
        tip + vec2(5.0, -10.0),
        tip + vec2(5.0, -4.0),
        tip,
        tip + vec2(-5.0, -4.0),
    ];
    painter.add(Shape::convex_polygon(marker, colors().green, Stroke::NONE));
}

#[expect(
    clippy::too_many_arguments,
    reason = "the rows show a bit of everything"
)]
fn show_rows(
    ui: &mut Ui,
    areas: &Areas,
    scale: &Scale,
    scroll: &mut RowScroll,
    view: &ViewState,
    selected: Option<u64>,
    editor: &mut Editor,
    automation: &mut AutomationLanes,
    commands: &mut Vec<AudioCommand>,
) -> Option<Request> {
    let mut request = None;
    editor.hovered = None;
    ui.scope_builder(UiBuilder::new().max_rect(areas.rows), |ui| {
        ui.set_clip_rect(areas.rows.intersect(ui.clip_rect()));
        ui.spacing_mut().item_spacing.y = ROW_SPACING;
        let mut area = ScrollArea::vertical().auto_shrink(false);
        if std::mem::take(&mut scroll.moved) {
            area = area.vertical_scroll_offset(scroll.offset);
        }
        let shown = area.show(ui, |ui| {
            let arrangement = &view.arrangement;
            let tracks = arrangement.tracks.iter().map(|track| {
                let is_open = automation.is_open(Some(StripId::Track(track.id)));
                (row_height(track), is_open)
            });
            let rows = Rows::new(ui.cursor().top(), tracks, *scale, areas.lanes);
            let width = areas.rows.width() - RIGHT_MARGIN;
            for (index, track) in arrangement.tracks.iter().enumerate() {
                let (_, row) = ui.allocate_space(vec2(width, row_height(track)));
                if ui.is_rect_visible(row) {
                    let is_selected = selected == Some(track.id);
                    let new = show_row(
                        ui,
                        row,
                        &rows,
                        view,
                        index,
                        track,
                        is_selected,
                        editor,
                        automation,
                        commands,
                    );
                    request = new.or(request.take());
                    show_edge(ui, row, track, commands);
                }
                let owner = Some(StripId::Track(track.id));
                if automation.is_open(owner) {
                    let height = lane_height(row_height(track));
                    let (_, lane) = ui.allocate_space(vec2(width, height));
                    let color = view.track_colors.get(track.id);
                    let (scale, lanes) = (&rows.scale, rows.lanes);
                    if ui.is_rect_visible(lane)
                        && automation.show(ui, lane, lanes, scale, view, owner, color, commands)
                    {
                        request = Some(Request::SelectTrack(track.id));
                    }
                }
            }
            // Buses have no rows of their own, only their automation.
            for bus in &arrangement.buses {
                let owner = Some(StripId::Bus(bus.id));
                if automation.is_open(owner) {
                    let (_, lane) = ui.allocate_space(vec2(width, LANE_HEIGHT));
                    let (color, scale, lanes) = (colors().accent, &rows.scale, rows.lanes);
                    if ui.is_rect_visible(lane) {
                        automation.show(ui, lane, lanes, scale, view, owner, color, commands);
                    }
                }
            }
            show_drag(ui, areas.rows, &rows, view, editor, commands);
        });
        scroll.offset = shown.state.clamped_offset().y;
        scroll.limit = (shown.content_size.y - shown.inner_rect.height()).max(0.0);
    });
    request
}

/// How high the row of a track is, without its automation.
fn row_height(track: &Track) -> f32 {
    track.height.unwrap_or(usual_height(track))
}

/// The same if the user has not chosen anything. All effects can be seen then.
fn usual_height(track: &Track) -> f32 {
    ROW_HEIGHT.max(track_controls::height_for_effects(track).round())
}

/// How high the automation below a row is. High tracks have more room for it, and low ones as much as
/// ever, because there would not be enough for its controls.
fn lane_height(row: f32) -> f32 {
    LANE_HEIGHT.max(row)
}

/// The lower edge of a row, which changes the height of the track when it is dragged. A double click
/// brings the usual height back.
fn show_edge(ui: &Ui, row: Rect, track: &Track, commands: &mut Vec<AudioCommand>) {
    let y = row.bottom() - ROW_EDGE..=row.bottom() + ROW_SPACING;
    let id = Id::unique("row edge").with(track.id);
    let response = ui
        .interact(
            Rect::from_x_y_ranges(row.x_range(), y),
            id,
            Sense::click_and_drag(),
        )
        .on_hover_and_drag_cursor(CursorIcon::ResizeVertical);
    response.widget_info(|| {
        let name = format!("Height of {}", track.name);
        WidgetInfo::slider(true, row.height().into(), name)
    });

    // How far above the edge it was grabbed, so that it does not jump to the pointer.
    if let Some(origin) = drag_origin(ui, &response) {
        ui.data_mut(|data| data.insert_temp(id, row.bottom() - origin.y));
    }
    let mut height = track.height;
    if response.dragged_by(PointerButton::Primary)
        && let Some(pointer) = response.interact_pointer_pos()
        && let Some(grabbed) = ui.data(|data| data.get_temp::<f32>(id))
    {
        let new = (pointer.y + grabbed - row.top())
            .round()
            .clamp(MIN_TRACK_HEIGHT, MAX_TRACK_HEIGHT);
        height = (new != usual_height(track)).then_some(new);
    }
    if response.double_clicked() {
        height = None;
    }
    if height != track.height {
        let track_id = track.id;
        commands.push(AudioCommand::SetTrackHeight { track_id, height });
    }

    let is_dragged = response.dragged_by(PointerButton::Primary);
    if is_dragged || response.hovered() {
        let color = colors()
            .accent
            .gamma_multiply(if is_dragged { 1.0 } else { 0.6 });
        let y = row.bottom() - 0.5;
        ui.painter().hline(row.x_range(), y, (1.0, color));
        let grip = pos2(row.left() + HEADER_WIDTH / 2.0, y);
        let grip = Rect::from_center_size(grip, vec2(28.0, 3.0));
        ui.painter().rect_filled(grip, 1.5, color);
    }
    if !is_dragged {
        response.on_hover_text("Drag to change the height of this track, double-click to reset it");
    }
}

/// Where the rows of the tracks are on the screen.
struct Rows {
    /// The upper end of each one, which may be out of view, and the end of the last one. A row
    /// is higher if the automation of its track is below it.
    tops: Vec<f32>,
    /// How high each track is, without its automation.
    heights: Vec<f32>,
    scale: Scale,
    lanes: Rangef,
}

/// One of the [`Rows`].
struct Row {
    top: f32,
    /// Of the track itself.
    track: f32,
    /// From the top to the next row.
    distance: f32,
}

impl Rows {
    /// The part of a row that is the track itself, and not what follows below it, as far as
    /// [`Place::row`] is concerned. How high they really are does not matter there.
    const TRACK: f32 = 0.9;

    /// `tracks` tells for each track how high it is, and whether its automation is visible.
    fn new(
        top: f32,
        tracks: impl Iterator<Item = (f32, bool)>,
        scale: Scale,
        lanes: Rangef,
    ) -> Self {
        let (mut tops, mut heights) = (vec![top], Vec::new());
        let mut end = top;
        for (height, is_open) in tracks {
            end += height + ROW_SPACING;
            if is_open {
                end += lane_height(height) + ROW_SPACING;
            }
            tops.push(end);
            heights.push(height);
        }
        Self {
            tops,
            heights,
            scale,
            lanes,
        }
    }

    /// Before the first and after the last track, it goes on with rows of the usual height.
    fn row(&self, index: i64) -> Row {
        const DISTANCE: f32 = ROW_HEIGHT + ROW_SPACING;
        let known = usize::try_from(index)
            .ok()
            .and_then(|index| Some((index, *self.heights.get(index)?)));
        if let Some((index, track)) = known {
            let top = self.tops[index];
            return Row {
                top,
                track,
                distance: self.tops[index + 1] - top,
            };
        }
        let nearest = index.clamp(0, self.heights.len() as i64);
        Row {
            top: self.tops[nearest as usize] + (index - nearest) as f32 * DISTANCE,
            track: ROW_HEIGHT,
            distance: DISTANCE,
        }
    }

    fn place(&self, pos: Pos2) -> Place {
        let last = self.heights.len() as i64;
        let index = match self.tops.partition_point(|top| *top <= pos.y) as i64 - 1 {
            // Above or below all tracks.
            index if index < 0 || index == last => {
                let Row { top, distance, .. } = self.row(last);
                let (known, top) = match index {
                    ..0 => (0, self.tops[0]),
                    _ => (last, top),
                };
                known + ((pos.y - top) / distance).floor() as i64
            }
            index => index,
        };
        let Row {
            top,
            track,
            distance,
        } = self.row(index);
        let y = pos.y - top;
        let part = if y < track {
            y / track * Self::TRACK
        } else {
            egui::remap(y, track..=distance, Self::TRACK..=1.0)
        };
        Place {
            beat: self.scale.beat(pos.x),
            row: index as f32 + part,
        }
    }

    /// The opposite of [`place`](Self::place).
    fn pos(&self, place: Place) -> Pos2 {
        let Row {
            top,
            track,
            distance,
        } = self.row(place.row.floor() as i64);
        let part = place.row - place.row.floor();
        let y = if part < Self::TRACK {
            part / Self::TRACK * track
        } else {
            egui::remap(part, Self::TRACK..=1.0, track..=distance)
        };
        pos2(self.scale.x(place.beat), top + y)
    }

    fn lane(&self, index: usize) -> Rect {
        let row = self.row(index as i64);
        Rect::from_x_y_ranges(self.lanes, row.top..=row.top + row.track)
    }
}

/// Continues what the pointer is dragging, and shows the result before it is final.
fn show_drag(
    ui: &Ui,
    visible: Rect,
    rows: &Rows,
    view: &ViewState,
    editor: &mut Editor,
    commands: &mut Vec<AudioCommand>,
) {
    let (pointer, released) = ui.input(|input| {
        let pointer = &input.pointer;
        (pointer.latest_pos(), !pointer.primary_down())
    });
    let Some(pointer) = pointer.filter(|_| editor.is_dragging()) else {
        return;
    };
    let across_tracks = editor.is_dragging_across_tracks();
    let edge = editor.dragged_edge();
    let painter = ui.painter_at(Rect::from_x_y_ranges(rows.lanes, visible.y_range()));
    if let Some(from) = editor.marquee() {
        let area = Rect::from_two_pos(rows.pos(from), pointer);
        let stroke = Stroke::new(1.0, colors().accent);
        painter.rect(
            area,
            0.0,
            colors().selection_tint,
            stroke,
            StrokeKind::Inside,
        );
    }

    let arrangement = &view.arrangement;
    for clip in editor.update_drag(view, rows.place(pointer), released, commands) {
        let clip = clip.as_ref();
        let Some(index) = arrangement.track_index(clip.track_id()) else {
            continue;
        };
        let look = clip::Look {
            selected: true,
            hovered: true,
            edge: edge.map(|(_, edge)| edge),
            opacity: PREVIEW_OPACITY,
            ..clip::Look::new(&view.settings)
        };
        let color = view.clip_color(clip.track_id());
        let (lane, bpm) = (rows.lane(index), arrangement.bpm);
        clip::paint(&painter, lane, &rows.scale, bpm, clip, color, look);
    }
    if edge.is_some() {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
    } else if across_tracks {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    }
    if across_tracks && let Some(speed) = drag_scroll_speed(pointer.y, visible.y_range()) {
        let points = speed * ui.input(|input| input.stable_dt).min(0.1);
        ui.scroll_with_delta_animation(vec2(0.0, -points), ScrollAnimation::none());
        ui.ctx().request_repaint();
    }
}

#[expect(clippy::too_many_arguments, reason = "a row shows a bit of everything")]
fn show_row(
    ui: &mut Ui,
    row: Rect,
    rows: &Rows,
    view: &ViewState,
    index: usize,
    track: &Track,
    selected: bool,
    editor: &mut Editor,
    automation: &mut AutomationLanes,
    commands: &mut Vec<AudioCommand>,
) -> Option<Request> {
    let arrangement = &view.arrangement;
    let owner = Some(StripId::Track(track.id));
    let lanes = rows.lanes;
    let color = view.track_colors.get(track.id);
    let header = row.with_max_x(lanes.min);
    let lane = Rect::from_x_y_ranges(lanes, row.y_range());
    let controls = row.with_min_x(lanes.max);

    let id = Id::unique("track").with(track.id);
    let header_response = ui.interact(header, id, Sense::click());
    header_response.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, &track.name));
    let painter = ui.painter_at(row);
    let header_color = if selected {
        colors().raised
    } else {
        colors().header
    };
    let (header_color, lane_color) = if view.is_recorded(track) {
        // Nobody should have to look for the buttons to find out where the recording goes.
        let red = |color: egui::Color32, amount| color.lerp_to_gamma(colors().red, amount);
        (
            red(header_color, 0.4),
            red(view.lane_color(track.id), RECORDED_LANE),
        )
    } else {
        (header_color, view.lane_color(track.id))
    };
    painter.rect_filled(header, 0.0, header_color);
    painter.rect_filled(lane, 0.0, lane_color);
    paint_grid(
        &painter.with_clip_rect(lane),
        lane,
        &rows.scale,
        arrangement,
    );
    let mut touched = show_lane(ui, lane, rows, arrangement, track, editor, commands);
    let mut edit_notes = None;
    for clip in arrangement.all_clips() {
        if clip.track_id() == track.id {
            let (clicked, edit) = show_clip(ui, lane, rows, view, clip, editor, commands);
            touched |= clicked;
            if edit {
                edit_notes = Some(clip.id());
            }
        }
    }
    let name_and_input = header.with_min_x(header.left() + COLOR_STRIP + 4.0);
    track_controls::show_name_and_input(ui, name_and_input, ROW_HEIGHT, view, track, commands);
    // The buttons take up most of the header, so a right click on them is one on the track as well.
    let buttons = track_controls::input_buttons(track.id);
    let buttons = buttons.map(|button| ui.ctx().read_response(button));
    let whole_header = buttons
        .into_iter()
        .flatten()
        .fold(header_response.clone(), |all, button| all.union(button));
    whole_header.context_menu(|ui| {
        let is_open = automation.is_open(owner);
        let verb = if is_open { "Hide" } else { "Show" };
        if ui.button(format!("{verb} Automation")).clicked() {
            automation.toggle(owner);
        }
        ui.menu_button("Automate", |ui| {
            let shown = is_open.then(|| automation.target(owner, arrangement));
            if let Some(target) = automation::show_parameters(ui, view, owner, shown) {
                automation.open(target);
            }
        });
        ui.separator();
        if ui.button("Remove Track").clicked() {
            let track_id = track.id;
            let command = EditCommand::RemoveTrack { track_id };
            commands.push(AudioCommand::Edit(command));
        }
    });
    if selected {
        let outline = row.with_max_x(lanes.max);
        let stroke = Stroke::new(1.0, colors().accent);
        painter.rect_stroke(outline, 0.0, stroke, StrokeKind::Inside);
    }

    let (controls, right_strip) = controls.split_left_right_at_x(controls.right() - COLOR_STRIP);
    let levels = view.telemetry.levels.get(index);
    let is_open = automation.is_open(owner);
    let request = track_controls::show(ui, controls, view, track, levels, is_open, commands);
    let (left_strip, _) = header.split_left_right_at_x(header.left() + COLOR_STRIP);
    for strip in [left_strip, right_strip] {
        painter.rect_filled(strip, 1.0, color);
    }

    touched |= header_response.clicked() || whole_header.secondary_clicked();
    match request {
        Some(track_controls::Request::Do(action)) => return Some(Request::Do(action)),
        Some(track_controls::Request::ShowInstrument) => {
            return Some(Request::ShowInstrument(track.id));
        }
        Some(track_controls::Request::ToggleAutomation) => automation.toggle(owner),
        None => {}
    }
    if let Some(clip_id) = edit_notes {
        let track_id = track.id;
        return Some(Request::EditNotes { track_id, clip_id });
    }
    touched.then_some(Request::SelectTrack(track.id))
}

/// The part of a lane without clips. Returns whether the user has clicked it.
fn show_lane(
    ui: &Ui,
    lane: Rect,
    rows: &Rows,
    arrangement: &Arrangement,
    track: &Track,
    editor: &mut Editor,
    commands: &mut Vec<AudioCommand>,
) -> bool {
    let id = Id::unique("lane").with(track.id);
    let response = ui.interact(lane, id, Sense::click_and_drag());
    let name = format!("Clips on {}", track.name);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
    let modifiers = modifiers(ui);

    if let Some(origin) = drag_origin(ui, &response) {
        editor.begin_marquee(rows.place(origin), modifiers);
    }
    if response.clicked() {
        editor.click_lane(modifiers);
    }
    if response.secondary_clicked()
        && let Some(pointer) = response.interact_pointer_pos()
    {
        editor.menu_beat = rows.scale.beat(pointer.x).max(0.0);
    }
    response.context_menu(|ui| {
        let paste = Button::new("Paste Here");
        if ui.add_enabled(editor.has_clipboard(), paste).clicked() {
            commands.extend(editor.paste(arrangement, track.id, editor.menu_beat));
        }
    });
    response.clicked() || response.secondary_clicked()
}

/// Returns whether the user has clicked or grabbed the clip, and whether to edit its notes.
fn show_clip(
    ui: &Ui,
    lane: Rect,
    rows: &Rows,
    view: &ViewState,
    clip: ClipRef,
    editor: &mut Editor,
    commands: &mut Vec<AudioCommand>,
) -> (bool, bool) {
    let arrangement = &view.arrangement;
    let rect = clip::rect(lane, &rows.scale, clip);
    let visible = rect.intersect(lane);
    if !visible.is_positive() {
        return (false, false);
    }
    let clip_id = clip.id();
    let id = Id::unique("clip").with(clip_id);
    let response = ui.interact(visible, id, Sense::click_and_drag());
    let selected = editor.is_selected(clip_id);
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, clip.name()));
    let modifiers = modifiers(ui);

    let mut edge = None;
    if let Some(pointer) = response.hover_pos()
        && !editor.is_dragging()
    {
        edge = clip::edge_at(rect, pointer.x);
        editor.hovered = Some((clip_id, rows.scale.beat(pointer.x)));
    }
    let grabbed = drag_origin(ui, &response);
    if let Some(origin) = grabbed {
        let beat = rows.scale.beat(origin.x);
        match clip::edge_at(rect, origin.x) {
            Some(edge) => editor.grab_edge(clip_id, edge, beat),
            None => editor.grab(clip_id, beat, modifiers),
        }
    }
    if response.clicked() {
        editor.click_clip(clip_id, modifiers);
    }
    if response.secondary_clicked()
        && let Some(pointer) = response.interact_pointer_pos()
    {
        editor.open_clip_menu(clip_id, rows.scale.beat(pointer.x));
    }

    let look = clip::Look {
        selected: editor.is_selected(clip_id),
        hovered: response.hovered(),
        edge,
        opacity: if editor.is_lifted(clip_id) {
            LIFTED_OPACITY
        } else {
            1.0
        },
        ..clip::Look::new(&view.settings)
    };
    let (scale, bpm) = (&rows.scale, arrangement.bpm);
    let color = view.clip_color(clip.track_id());
    clip::paint(ui.painter(), lane, scale, bpm, clip, color, look);

    let has_notes = matches!(clip, ClipRef::Midi(_));
    let mut edit_notes = has_notes && response.double_clicked();
    response.context_menu(|ui| {
        if has_notes && ui.button("Edit Notes").clicked() {
            edit_notes = true;
        }
        clip_menu(ui, arrangement, clip_id, editor, commands);
    });
    let touched = response.clicked() || response.secondary_clicked() || grabbed.is_some();
    if edge.is_some() {
        response.on_hover_cursor(CursorIcon::ResizeHorizontal);
    }
    (touched, edit_notes)
}

fn clip_menu(
    ui: &mut Ui,
    arrangement: &Arrangement,
    clip_id: u64,
    editor: &mut Editor,
    commands: &mut Vec<AudioCommand>,
) {
    let split = split_at(arrangement, clip_id, editor.menu_beat);
    let button = Button::new("Split").shortcut_text("S");
    if ui.add_enabled(split.is_some(), button).clicked() {
        commands.extend(split);
    }
    let mut item = |name, keys| ui.add(Button::new(name).shortcut_text(keys)).clicked();
    if item("Duplicate", "Ctrl+D") {
        commands.extend(editor.duplicate(arrangement));
    }
    let copy = item("Copy", "Ctrl+C");
    if item("Delete", "Del") {
        commands.extend(editor.delete(arrangement));
    }
    if copy {
        editor.copy(ui, arrangement);
    }
}

#[cfg(test)]
mod tests;
