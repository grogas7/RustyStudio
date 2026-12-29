//! The timeline: a ruler, a row for each track with its clips, and the playhead.
//!
//! Rows scroll vertically with egui's scroll area. Time scrolls and zooms on its own, because
//! track names on the left and controls on the right have to stay where they are.

use std::ops::Range;

use egui::{
    Align2, CursorIcon, FontId, Id, Key, Painter, Rangef, Rect, Role, ScrollArea, Sense, Shape,
    Stroke, StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo, pos2, vec2,
};
use trackrust_core::arrangement::{Arrangement, Track, beats_to_samples, samples_to_beats};
use trackrust_core::message::AudioCommand;

use crate::app::ViewState;
use crate::{clip, theme, track_controls};

const RULER_HEIGHT: f32 = 26.0;
const ROW_HEIGHT: f32 = 52.0;
const ROW_SPACING: f32 = 2.0;
const HEADER_WIDTH: f32 = 96.0;
const COLOR_STRIP: f32 = 4.0;
const SCROLL_BAR_HEIGHT: f32 = 12.0;
/// For the vertical scroll bar.
const RIGHT_MARGIN: f32 = 12.0;

/// Space before the first beat, so that the playhead can be seen there.
const START_MARGIN: f32 = 12.0;

const MIN_PIXELS_PER_BEAT: f64 = 0.02;
const MAX_PIXELS_PER_BEAT: f64 = 4_000.0;
const ZOOM_STEP: f64 = 1.5;

/// What an empty arrangement shows with [`Zoom::Fit`], and how far it can be scrolled.
const EMPTY_BARS_FIT: f64 = 8.0;
const EMPTY_BARS_SCROLL: f64 = 64.0;

/// What the timeline asks for, apart from the commands.
pub(crate) enum Request {
    SelectTrack(u64),
    /// Select the track and choose a plugin for it.
    ShowPlugins(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Zoom {
    In,
    Out,
    /// To the whole arrangement.
    Fit,
}

/// Which part of the arrangement is in view.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Timeline {
    pixels_per_beat: f64,
    /// The beat at the left edge.
    scroll: f64,
    /// The width of the lanes when they were last drawn.
    width: f32,
}

impl Default for Timeline {
    fn default() -> Self {
        Self {
            pixels_per_beat: 32.0,
            scroll: 0.0,
            width: 800.0,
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

    fn beats(&self, x: Rangef) -> Range<f64> {
        self.beat(x.min).max(0.0)..self.beat(x.max)
    }
}

/// The areas of the timeline on the screen.
struct Areas {
    ruler: Rect,
    /// All rows, from the track names to the controls.
    rows: Rect,
    /// The part of the rows that shows clips.
    lanes: Rangef,
    scroll_bar: Rect,
}

impl Areas {
    fn new(rect: Rect) -> Self {
        let lanes = Rangef::new(
            rect.left() + HEADER_WIDTH,
            (rect.right() - RIGHT_MARGIN - track_controls::WIDTH).max(rect.left() + HEADER_WIDTH),
        );
        let (ruler, rest) = rect.split_top_bottom_at_y(rect.top() + RULER_HEIGHT);
        let (rows, scroll_bar) = rest.split_top_bottom_at_y(rest.bottom() - SCROLL_BAR_HEIGHT);
        Self {
            ruler: Rect::from_x_y_ranges(lanes, ruler.y_range()),
            rows,
            lanes,
            scroll_bar: Rect::from_x_y_ranges(lanes, scroll_bar.y_range()).shrink2(vec2(0.0, 3.0)),
        }
    }
}

impl Timeline {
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
        let areas = Areas::new(rect);
        ui.painter().rect_filled(rect, 0.0, theme::TIMELINE);
        self.width = areas.lanes.span();
        self.handle_input(ui, &areas, playhead);
        self.show_scroll_bar(ui, areas.scroll_bar, arrangement, playhead);
        let scale = self.scale(areas.lanes);

        let lanes = Rect::from_x_y_ranges(areas.lanes, areas.rows.y_range());
        paint_grid(&ui.painter_at(lanes), lanes, &scale, arrangement);
        let request = show_rows(ui, &areas, &scale, view, selected, commands);
        if let Some(beat) = show_ruler(ui, areas.ruler, &scale, view) {
            let sample = beats_to_samples(beat, arrangement.bpm, telemetry.sample_rate);
            commands.push(AudioCommand::Seek(sample as u64));
        }
        paint_playhead(ui, &areas, scale.x(playhead));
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

    fn scale(&self, lanes: Rangef) -> Scale {
        Scale {
            left: lanes.min + START_MARGIN,
            scroll: self.scroll,
            pixels_per_beat: self.pixels_per_beat,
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
        if let Some(pointer) = ui.input(|input| input.pointer.hover_pos())
            && ui.rect_contains_pointer(lanes)
        {
            let (zoom, scroll) =
                ui.input(|input| (input.zoom_delta(), input.smooth_scroll_delta()));
            if zoom != 1.0 {
                self.zoom_by(zoom.into(), self.scale(areas.lanes).beat(pointer.x));
            }
            self.scroll -= f64::from(scroll.x) / self.pixels_per_beat;
        }
        if !ui.ctx().egui_wants_keyboard_input() {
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
        // Large enough to be seen in very long arrangements.
        let width = ((self.visible_beats() * pixels_per_beat) as f32).clamp(24.0, rect.width());
        let thumb = Rect::from_min_size(
            pos2(left.min(rect.right() - width), rect.top()),
            vec2(width, rect.height()),
        );
        let color = if response.hovered() || response.dragged() {
            theme::WEAK_TEXT
        } else {
            theme::RAISED
        };
        ui.painter().rect_filled(rect, 3.0, theme::BACKGROUND);
        ui.painter().rect_filled(thumb, 3.0, color);
    }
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
fn multiples(range: Range<f64>, step: f64) -> impl Iterator<Item = f64> {
    let first = (range.start / step).ceil() as u64;
    (first..)
        .map(move |index| index as f64 * step)
        .take_while(move |beat| *beat <= range.end)
}

fn is_multiple(beat: f64, step: f64) -> bool {
    let ratio = beat / step;
    (ratio - ratio.round()).abs() < 1e-6
}

fn paint_grid(painter: &Painter, rect: Rect, scale: &Scale, arrangement: &Arrangement) {
    let bar = arrangement.beats_per_bar();
    let step = grid_step(scale.pixels_per_beat, bar, 24.0);
    for beat in multiples(scale.beats(rect.x_range()), step) {
        let color = if is_multiple(beat, bar) {
            theme::GRID_BAR
        } else {
            theme::GRID_BEAT
        };
        painter.vline(scale.x(beat), rect.y_range(), Stroke::new(1.0, color));
    }
}

/// Returns the beat that the user moves the playhead to.
fn show_ruler(ui: &Ui, rect: Rect, scale: &Scale, view: &ViewState) -> Option<f64> {
    let arrangement = &view.arrangement;
    let response = ui.interact(rect, ui.scope_id().with("ruler"), Sense::click_and_drag());
    let name = "Ruler, click to move the playhead";
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));

    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, theme::BACKGROUND);
    let range = scale.beats(rect.x_range());

    if view.telemetry.looping
        && let Some(range) = arrangement.effective_loop()
    {
        let x = scale.x(range.start)..=scale.x(range.end);
        let band = Rect::from_x_y_ranges(x, rect.top()..=rect.top() + 4.0);
        painter.rect_filled(band, 2.0, theme::ACCENT);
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
        painter.vline(scale.x(beat), y, Stroke::new(1.0, theme::WEAK_TEXT));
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
            theme::TEXT,
        );
    }

    let moved = response.dragged() && response.drag_delta() != Vec2::ZERO;
    if response.clicked() || moved {
        let pointer = response.interact_pointer_pos()?;
        return Some(scale.beat(pointer.x).max(0.0));
    }
    response.on_hover_cursor(CursorIcon::PointingHand);
    None
}

fn paint_playhead(ui: &Ui, areas: &Areas, x: f32) {
    if !areas.lanes.contains(x) {
        return;
    }
    let bottom = areas.rows.bottom();
    let painter = ui.painter();
    let line = Stroke::new(1.5, theme::PLAYHEAD);
    painter.vline(x, areas.ruler.bottom() - 9.0..=bottom, line);
    let tip = pos2(x, areas.ruler.bottom() - 1.0);
    let marker = vec![
        tip + vec2(-5.0, -10.0),
        tip + vec2(5.0, -10.0),
        tip + vec2(5.0, -4.0),
        tip,
        tip + vec2(-5.0, -4.0),
    ];
    painter.add(Shape::convex_polygon(marker, theme::GREEN, Stroke::NONE));
}

fn show_rows(
    ui: &mut Ui,
    areas: &Areas,
    scale: &Scale,
    view: &ViewState,
    selected: Option<u64>,
    commands: &mut Vec<AudioCommand>,
) -> Option<Request> {
    let mut request = None;
    ui.scope_builder(UiBuilder::new().max_rect(areas.rows), |ui| {
        ui.set_clip_rect(areas.rows.intersect(ui.clip_rect()));
        ui.spacing_mut().item_spacing.y = ROW_SPACING;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for (index, track) in view.arrangement.tracks.iter().enumerate() {
                let size = vec2(areas.rows.width() - RIGHT_MARGIN, ROW_HEIGHT);
                let (_, row) = ui.allocate_space(size);
                if ui.is_rect_visible(row) {
                    let is_selected = selected == Some(track.id);
                    let new = show_row(
                        ui,
                        row,
                        areas.lanes,
                        scale,
                        view,
                        index,
                        track,
                        is_selected,
                        commands,
                    );
                    request = new.or(request.take());
                }
            }
        });
    });
    request
}

#[expect(clippy::too_many_arguments, reason = "a row shows a bit of everything")]
fn show_row(
    ui: &mut Ui,
    row: Rect,
    lanes: Rangef,
    scale: &Scale,
    view: &ViewState,
    index: usize,
    track: &Track,
    selected: bool,
    commands: &mut Vec<AudioCommand>,
) -> Option<Request> {
    let arrangement = &view.arrangement;
    let color = theme::track_color(track.id);
    let header = row.with_max_x(lanes.min);
    let lane = Rect::from_x_y_ranges(lanes, row.y_range());
    let controls = row.with_min_x(lanes.max);

    // The clips do not react to anything yet, so all of this selects the track.
    let id = Id::unique("track").with(track.id);
    let response = ui.interact(row.with_max_x(lanes.max), id, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, &track.name));

    let painter = ui.painter_at(row);
    let header_color = if selected {
        theme::RAISED
    } else {
        theme::PANEL
    };
    painter.rect_filled(header, 0.0, header_color);
    painter.rect_filled(lane, 0.0, theme::LANE);
    paint_grid(&painter.with_clip_rect(lane), lane, scale, arrangement);
    for clip in &arrangement.clips {
        if clip.track_id == track.id {
            clip::paint(&painter, lane, scale, arrangement.bpm, clip, color);
        }
    }
    painter.with_clip_rect(header.shrink2(vec2(2.0, 0.0))).text(
        header.min + vec2(COLOR_STRIP + 6.0, 5.0),
        Align2::LEFT_TOP,
        &track.name,
        FontId::proportional(13.0),
        theme::TEXT,
    );
    if selected {
        let outline = row.with_max_x(lanes.max);
        let stroke = Stroke::new(1.0, theme::ACCENT);
        painter.rect_stroke(outline, 0.0, stroke, StrokeKind::Inside);
    }

    let (controls, right_strip) = controls.split_left_right_at_x(controls.right() - COLOR_STRIP);
    let level = view.telemetry.levels.get(index);
    let audible = arrangement.is_audible(track);
    let request = track_controls::show(ui, controls, track, audible, level, commands);
    let (left_strip, _) = header.split_left_right_at_x(header.left() + COLOR_STRIP);
    for strip in [left_strip, right_strip] {
        painter.rect_filled(strip, 1.0, color);
    }

    response.context_menu(|ui| {
        if ui.button("Remove Track").clicked() {
            commands.push(AudioCommand::RemoveTrack { track_id: track.id });
        }
    });
    match request {
        Some(track_controls::Request::ShowPlugins) => Some(Request::ShowPlugins(track.id)),
        None if response.clicked() || response.secondary_clicked() => {
            Some(Request::SelectTrack(track.id))
        }
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{
        CentralPanel, Context, Event, Frame, Modifiers, MouseWheelSource, MouseWheelUnit,
        PointerButton, RawInput, TouchPhase,
    };

    fn timeline(pixels_per_beat: f64, scroll: f64) -> Timeline {
        Timeline {
            pixels_per_beat,
            scroll,
            width: 1_000.0,
        }
    }

    #[test]
    fn positions_convert_both_ways() {
        let scale = timeline(50.0, 8.0).scale(Rangef::new(100.0, 1_100.0));
        assert_eq!(scale.x(8.0), 100.0 + START_MARGIN);
        assert_eq!(scale.x(10.0), 200.0 + START_MARGIN);
        assert_eq!(scale.beat(scale.x(9.5)), 9.5);
    }

    #[test]
    fn zooming_keeps_the_center_in_place() {
        let mut timeline = timeline(50.0, 8.0);
        let x = |timeline: &Timeline| timeline.scale(Rangef::new(0.0, 1_000.0)).x(12.0);
        let before = x(&timeline);
        timeline.zoom_by(2.0, 12.0);
        assert_eq!(timeline.pixels_per_beat, 100.0);
        assert!((x(&timeline) - before).abs() < 0.01);
        // It never goes beyond the start or the limits.
        timeline.zoom_by(1e-9, 12.0);
        assert_eq!(timeline.scroll, 0.0);
        assert_eq!(timeline.pixels_per_beat, MIN_PIXELS_PER_BEAT);
    }

    #[test]
    fn buttons_zoom_around_the_playhead_if_it_is_in_view() {
        let timeline = timeline(50.0, 8.0);
        assert_eq!(timeline.zoom_center(10.0), 10.0);
        assert_eq!(timeline.zoom_center(1.0), 18.0);
    }

    #[test]
    fn fits_the_arrangement_or_a_few_bars() {
        let mut timeline = timeline(50.0, 8.0);
        timeline.zoom(Zoom::Fit, &Arrangement::default(), 0.0);
        let beats = EMPTY_BARS_FIT * 4.0;
        let width = 1_000.0 - 2.0 * f64::from(START_MARGIN);
        assert_eq!(timeline.pixels_per_beat, width / beats);
        assert_eq!(timeline.scroll, 0.0);
    }

    #[test]
    fn the_grid_gets_coarser_when_zoomed_out() {
        let step = |pixels_per_beat| grid_step(pixels_per_beat, 4.0, 20.0);
        assert_eq!(step(400.0), 0.0625);
        assert_eq!(step(40.0), 0.5);
        assert_eq!(step(20.0), 1.0);
        assert_eq!(step(10.0), 4.0);
        assert_eq!(step(2.0), 16.0);
        // Three beats per bar.
        assert_eq!(grid_step(5.0, 3.0, 20.0), 6.0);
        assert!(grid_step(1e-12, 4.0, 20.0).is_infinite());
    }

    #[test]
    fn grid_lines_are_multiples_of_the_step() {
        let lines = |range, step| multiples(range, step).collect::<Vec<_>>();
        assert_eq!(lines(1.1..2.0, 0.25), [1.25, 1.5, 1.75, 2.0]);
        assert_eq!(lines(0.0..5.0, 4.0), [0.0, 4.0]);
        assert!(lines(0.0..5.0, f64::INFINITY).len() <= 1);
        assert!(is_multiple(12.0, 4.0) && !is_multiple(13.0, 4.0));
    }

    /// The timeline in egui, without a window. Uses the same input as a real one.
    struct Screen {
        ctx: Context,
        timeline: Timeline,
        view: ViewState,
        time: f64,
        commands: Vec<AudioCommand>,
        request: Option<Request>,
    }

    const SCREEN: Rect = Rect {
        min: pos2(0.0, 0.0),
        max: pos2(1_200.0, 400.0),
    };
    /// Where beat 0 is at first.
    const START: f32 = HEADER_WIDTH + START_MARGIN;

    impl Screen {
        fn new(tracks: u64) -> Self {
            let mut view = ViewState::default();
            view.telemetry.sample_rate = 48_000;
            for id in 1..=tracks {
                view.arrangement.add_track(id);
            }
            let mut screen = Self {
                ctx: Context::default(),
                timeline: Timeline::default(),
                view,
                time: 0.0,
                commands: Vec::new(),
                request: None,
            };
            screen.frame(Vec::new());
            screen
        }

        fn frame(&mut self, events: Vec<Event>) {
            self.time += 1.0 / 60.0;
            let input = RawInput {
                screen_rect: Some(SCREEN),
                time: Some(self.time),
                events,
                ..RawInput::default()
            };
            let (timeline, view, commands) = (&mut self.timeline, &self.view, &mut self.commands);
            let mut request = None;
            let mut output = self.ctx.run_ui(input, |ui| {
                CentralPanel::default().frame(Frame::new()).show(ui, |ui| {
                    request = timeline.show(ui, view, Some(1), commands);
                });
            });
            // There is nothing to draw them on.
            output.textures_delta.clear();
            self.request = request.or(self.request.take());
        }

        fn click(&mut self, x: f32, y: f32) {
            self.click_with(PointerButton::Primary, x, y);
        }

        fn click_with(&mut self, button: PointerButton, x: f32, y: f32) {
            let pos = pos2(x, y);
            self.frame(vec![Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                self.frame(vec![Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: Modifiers::NONE,
                }]);
            }
        }

        /// Turns the mouse wheel at a position, and waits for the movement to end.
        fn wheel(&mut self, x: f32, y: f32, lines: f32, modifiers: Modifiers) {
            self.frame(vec![Event::PointerMoved(pos2(x, y))]);
            self.frame(vec![Event::MouseWheel {
                unit: MouseWheelUnit::Line,
                delta: vec2(0.0, lines),
                phase: TouchPhase::Move,
                source: MouseWheelSource::Unknown,
                modifiers,
            }]);
            for _ in 0..60 {
                self.frame(Vec::new());
            }
        }

        fn scale(&self) -> Scale {
            self.timeline.scale(Areas::new(SCREEN).lanes)
        }
    }

    #[test]
    fn clicking_the_ruler_moves_the_playhead() {
        let mut screen = Screen::new(4);
        screen.click(START + 4.0 * 32.0, 15.0);
        // Four beats are two seconds.
        assert_eq!(screen.commands, [AudioCommand::Seek(96_000)]);
        // Not before the start.
        screen.click(HEADER_WIDTH + 2.0, 15.0);
        assert_eq!(screen.commands[1], AudioCommand::Seek(0));
    }

    #[test]
    fn ctrl_and_the_wheel_zoom_around_the_pointer() {
        let mut screen = Screen::new(4);
        let beat = screen.scale().beat(500.0);
        screen.wheel(500.0, 100.0, 3.0, Modifiers::CTRL | Modifiers::COMMAND);
        assert!(screen.timeline.pixels_per_beat > 33.0);
        assert!((screen.scale().beat(500.0) - beat).abs() < 0.01);
        let zoomed_in = screen.timeline.pixels_per_beat;
        screen.wheel(500.0, 100.0, -3.0, Modifiers::CTRL | Modifiers::COMMAND);
        assert!(screen.timeline.pixels_per_beat < zoomed_in);
        // Not over the controls on the right.
        let before = screen.timeline.clone();
        screen.wheel(1_100.0, 100.0, 3.0, Modifiers::CTRL | Modifiers::COMMAND);
        assert_eq!(screen.timeline, before);
    }

    #[test]
    fn the_wheel_scrolls_through_time_and_tracks() {
        let mut screen = Screen::new(20);
        screen.wheel(500.0, 100.0, -3.0, Modifiers::SHIFT);
        assert!(screen.timeline.scroll > 0.5);
        screen.wheel(500.0, 100.0, 9.0, Modifiers::SHIFT);
        assert_eq!(screen.timeline.scroll, 0.0);

        let first_row = RULER_HEIGHT + ROW_HEIGHT / 2.0;
        screen.click(500.0, first_row);
        assert!(matches!(screen.request, Some(Request::SelectTrack(1))));
        screen.wheel(500.0, 100.0, -6.0, Modifiers::NONE);
        screen.click(500.0, first_row);
        assert!(matches!(screen.request, Some(Request::SelectTrack(2..))));
        assert_eq!(screen.timeline.scroll, 0.0);
    }

    #[test]
    fn track_controls_send_commands_for_their_track() {
        let mut screen = Screen::new(4);
        let second_row = RULER_HEIGHT + ROW_HEIGHT + ROW_SPACING;
        let mute = second_row + ROW_HEIGHT * 0.25;
        let solo = second_row + ROW_HEIGHT * 0.75;
        screen.click(1_137.0, mute);
        screen.click(1_137.0, solo);
        // The top of the fader, and the left end of the pan above it.
        screen.click(1_080.0, second_row + 15.0);
        screen.click(1_060.0, second_row + 7.0);
        screen.click(1_010.0, solo);
        let track_id = 2;
        let gain = trackrust_core::arrangement::MAX_GAIN;
        let expected = [
            AudioCommand::SetTrackMute {
                track_id,
                mute: true,
            },
            AudioCommand::SetTrackSolo {
                track_id,
                solo: true,
            },
            AudioCommand::SetTrackGain { track_id, gain },
            AudioCommand::SetTrackPan {
                track_id,
                pan: -1.0,
            },
        ];
        assert_eq!(screen.commands, expected);
        assert!(matches!(screen.request, Some(Request::ShowPlugins(2))));
    }

    #[test]
    fn a_right_click_offers_to_remove_the_track() {
        let mut screen = Screen::new(4);
        let third_row = RULER_HEIGHT + 2.5 * (ROW_HEIGHT + ROW_SPACING);
        screen.click_with(PointerButton::Secondary, 40.0, third_row);
        assert!(matches!(screen.request, Some(Request::SelectTrack(3))));
        // The only entry of the menu is right below the pointer.
        screen.frame(Vec::new());
        screen.click(60.0, third_row + 14.0);
        assert_eq!(screen.commands, [AudioCommand::RemoveTrack { track_id: 3 }]);
    }
}
