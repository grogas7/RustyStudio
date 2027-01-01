use super::*;
use std::sync::Arc;

use egui::{CentralPanel, Context, Frame, MouseWheelSource, MouseWheelUnit, RawInput, TouchPhase};
use rustystudio_core::arrangement::{Clip, SnapGrid};
use rustystudio_core::instrument::InstrumentKind;
use rustystudio_core::midi::{MidiClip, MidiNote};
use rustystudio_core::undo::UndoStack;

fn timeline(pixels_per_beat: f64, scroll: f64) -> Timeline {
    Timeline {
        pixels_per_beat,
        scroll,
        width: 1_000.0,
        ..Timeline::default()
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
///
/// [`carry_out`](Self::carry_out) stands in for the control thread, with the same history.
struct Screen {
    ctx: Context,
    timeline: Timeline,
    view: ViewState,
    history: UndoStack,
    time: f64,
    modifiers: Modifiers,
    commands: Vec<AudioCommand>,
    request: Option<Request>,
}

const SCREEN: Rect = Rect {
    min: pos2(0.0, 0.0),
    max: pos2(1_200.0, 400.0),
};
/// Where the first track is.
const TRACKS_TOP: f32 = RULER_HEIGHT + global_rows::HEIGHT;
/// Where beat 0 is at first.
const START: f32 = HEADER_WIDTH + START_MARGIN;
/// The width of a beat at first.
const BEAT: f32 = 32.0;
const CTRL: Modifiers = Modifiers {
    ctrl: true,
    command: true,
    ..Modifiers::NONE
};

/// The position of a beat, and the middle of a track's row. Both at the initial scroll.
fn at(beat: f32, track: usize) -> (f32, f32) {
    let row = TRACKS_TOP + track as f32 * (ROW_HEIGHT + ROW_SPACING);
    (START + beat * BEAT, row + ROW_HEIGHT / 2.0)
}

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
            history: UndoStack::default(),
            time: 0.0,
            modifiers: Modifiers::NONE,
            commands: Vec::new(),
            request: None,
        };
        screen.frame(Vec::new());
        screen
    }

    /// Four tracks, and clips of 8 beats: 1 at beat 0 on the first track, 2 at beat 12 on the
    /// same, and 3 at beat 4 on the second.
    fn with_clips() -> Self {
        let mut screen = Self::new(4);
        for (id, track_id, start_beat) in [(1, 1, 0.0), (2, 1, 12.0), (3, 2, 4.0)] {
            screen.view.arrangement.clips.push(Clip {
                id,
                track_id,
                start_beat,
                length_beats: 8.0,
                source_path: format!("{id}.wav").into(),
                source_id: id,
                source_samples: 8 * 24_000,
                offset_samples: 0,
                sample_rate: 48_000,
                peak: Arc::new(vec![(-0.5, 0.5); 750]),
                missing: false,
            });
        }
        screen.frame(Vec::new());
        screen
    }

    fn frame(&mut self, mut events: Vec<Event>) {
        self.time += 1.0 / 60.0;
        events.insert(0, Event::ModifiersChanged(self.modifiers));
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

    fn move_to(&mut self, (x, y): (f32, f32)) {
        self.frame(vec![Event::PointerMoved(pos2(x, y))]);
    }

    fn button(&mut self, button: PointerButton, pressed: bool, (x, y): (f32, f32)) {
        self.frame(vec![Event::PointerButton {
            pos: pos2(x, y),
            button,
            pressed,
            modifiers: self.modifiers,
        }]);
    }

    fn click(&mut self, x: f32, y: f32) {
        self.click_with(PointerButton::Primary, x, y);
    }

    fn click_with(&mut self, button: PointerButton, x: f32, y: f32) {
        self.move_to((x, y));
        self.button(button, true, (x, y));
        self.button(button, false, (x, y));
        // So that the next one is not a double click.
        self.time += 1.0;
    }

    /// Clicks an entry of the context menu that is open.
    fn choose(&mut self, entry: &str) {
        // The menu is measured before it is placed.
        self.frame(Vec::new());
        let pos = self.text_position(entry);
        self.click(pos.x, pos.y);
    }

    /// Where a text is on the screen.
    fn text_position(&mut self, text: &str) -> Pos2 {
        let input = RawInput {
            screen_rect: Some(SCREEN),
            time: Some(self.time),
            ..RawInput::default()
        };
        let (timeline, view) = (&mut self.timeline, &self.view);
        let mut output = self.ctx.run_ui(input, |ui| {
            CentralPanel::default().frame(Frame::new()).show(ui, |ui| {
                timeline.show(ui, view, Some(1), &mut Vec::new());
            });
        });
        output.textures_delta.clear();
        let found = output.shapes.iter().find_map(|shape| match &shape.shape {
            Shape::Text(shape) if shape.galley.text() == text => {
                Some(shape.visual_bounding_rect().center())
            }
            _ => None,
        });
        found.unwrap_or_else(|| panic!("{text} is not shown"))
    }

    fn press(&mut self, from: (f32, f32), to: (f32, f32)) {
        self.move_to(from);
        self.button(PointerButton::Primary, true, from);
        // In several steps, like a real hand.
        for step in 1..=4 {
            let part = step as f32 / 4.0;
            let x = egui::lerp(from.0..=to.0, part);
            let y = egui::lerp(from.1..=to.1, part);
            self.move_to((x, y));
        }
    }

    fn drag(&mut self, from: (f32, f32), to: (f32, f32)) {
        self.press(from, to);
        self.button(PointerButton::Primary, false, to);
        self.time += 1.0;
    }

    fn with(&mut self, modifiers: Modifiers, action: impl FnOnce(&mut Self)) {
        self.modifiers = modifiers;
        action(self);
        self.modifiers = Modifiers::NONE;
    }

    fn key(&mut self, modifiers: Modifiers, key: Key) {
        let event = |pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        };
        self.with(modifiers, |screen| {
            screen.frame(vec![event(true)]);
            screen.frame(vec![event(false)]);
        });
    }

    /// Carries out all commands like the control thread, and returns them.
    fn carry_out(&mut self) -> Vec<AudioCommand> {
        let commands = std::mem::take(&mut self.commands);
        for command in &commands {
            let old = self.view.arrangement.clone();
            let arrangement = &mut self.view.arrangement;
            match command {
                AudioCommand::Edit(command) => {
                    self.history.push(command, arrangement).unwrap();
                }
                AudioCommand::Undo => {
                    self.history.undo(arrangement).unwrap();
                }
                AudioCommand::Redo => {
                    self.history.redo(arrangement).unwrap();
                }
                AudioCommand::SetTrackHeight { track_id, height } => {
                    arrangement
                        .track_mut(*track_id)
                        .unwrap()
                        .set_height(*height);
                }
                _ => {}
            }
            let editor = &mut self.timeline.editor;
            editor.arrangement_changed(&old, &self.view.arrangement);
        }
        self.frame(Vec::new());
        commands
    }

    /// The ID, track, start and length of every clip.
    fn clips(&mut self) -> Vec<(u64, u64, f64, f64)> {
        self.carry_out();
        let clips = self.view.arrangement.clips.iter();
        clips
            .map(|c| (c.id, c.track_id, c.start_beat, c.length_beats))
            .collect()
    }

    fn selection(&self) -> Vec<u64> {
        let ids = self.view.arrangement.all_clips().map(ClipRef::id);
        ids.filter(|id| self.timeline.editor.is_selected(*id))
            .collect()
    }

    /// Turns the mouse wheel at a position, and waits for the movement to end.
    fn wheel(&mut self, x: f32, y: f32, lines: f32, modifiers: Modifiers) {
        self.move_to((x, y));
        self.with(modifiers, |screen| {
            screen.frame(vec![Event::MouseWheel {
                unit: MouseWheelUnit::Line,
                delta: vec2(0.0, lines),
                phase: TouchPhase::Move,
                source: MouseWheelSource::Unknown,
                modifiers,
            }]);
        });
        for _ in 0..60 {
            self.frame(Vec::new());
        }
    }

    fn scale(&self) -> Scale {
        self.timeline
            .scale(Areas::new(SCREEN, global_rows::HEIGHT).lanes)
    }

    fn view(&self) -> (f64, f64) {
        (self.timeline.pixels_per_beat, self.timeline.scroll)
    }
}

const FIRST: (u64, u64, f64, f64) = (1, 1, 0.0, 8.0);
const SECOND: (u64, u64, f64, f64) = (2, 1, 12.0, 8.0);
const THIRD: (u64, u64, f64, f64) = (3, 2, 4.0, 8.0);

#[test]
fn clicking_the_ruler_moves_the_playhead() {
    let mut screen = Screen::new(4);
    screen.click(START + 4.0 * 32.0, 15.0);
    // Four beats are two seconds.
    assert_eq!(screen.commands, [AudioCommand::Seek(96_000)]);
    // Not before the start.
    screen.click(HEADER_WIDTH + 2.0, 15.0);
    assert_eq!(screen.commands[1], AudioCommand::Seek(0));
    assert_eq!(screen.timeline.editor.time_selection, None);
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
    let before = screen.view();
    screen.wheel(1_100.0, 100.0, 3.0, Modifiers::CTRL | Modifiers::COMMAND);
    assert_eq!(screen.view(), before);
}

#[test]
fn the_wheel_scrolls_through_time_and_tracks() {
    let mut screen = Screen::new(20);
    screen.wheel(500.0, 100.0, -3.0, Modifiers::SHIFT);
    assert!(screen.timeline.scroll > 0.5);
    screen.wheel(500.0, 100.0, 9.0, Modifiers::SHIFT);
    assert_eq!(screen.timeline.scroll, 0.0);

    let first_row = TRACKS_TOP + ROW_HEIGHT / 2.0;
    screen.click(500.0, first_row);
    assert!(matches!(screen.request, Some(Request::SelectTrack(1))));
    screen.wheel(500.0, 200.0, -6.0, Modifiers::NONE);
    // Not on the edge between two tracks, which does something else.
    let offset = screen.timeline.rows.offset % (ROW_HEIGHT + ROW_SPACING);
    screen.click(
        500.0,
        TRACKS_TOP + 1.5 * (ROW_HEIGHT + ROW_SPACING) - offset,
    );
    assert!(matches!(screen.request, Some(Request::SelectTrack(2..))));
    assert_eq!(screen.timeline.scroll, 0.0);
}

#[test]
fn track_controls_send_commands_for_their_track() {
    let mut screen = Screen::new(4);
    let second_row = TRACKS_TOP + ROW_HEIGHT + ROW_SPACING;
    let mute = second_row + ROW_HEIGHT * 0.25;
    let solo = second_row + ROW_HEIGHT * 0.75;
    screen.click(1_125.0, mute);
    screen.click(1_125.0, solo);
    // The right end of the gain, and the left end of the pan above it.
    screen.click(1_105.0, second_row + 26.0);
    screen.click(1_016.0, second_row + 7.0);
    // The button to arm the track is below its name.
    screen.click(19.0, second_row + 32.0);
    // The plugin is above the instrument.
    screen.click(978.0, solo);
    screen.choose("RustyStudio Synth");
    screen.click(978.0, mute);
    let track_id = 2;
    let gain = rustystudio_core::arrangement::MAX_GAIN;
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
        AudioCommand::SetTrackArmed {
            track_id,
            armed: true,
        },
        AudioCommand::SetTrackInstrument {
            track_id,
            instrument: Some(InstrumentKind::Synth),
        },
    ];
    assert_eq!(screen.commands, expected);
    let select = Action::Select(StripId::Track(2));
    assert!(matches!(screen.request, Some(Request::Do(action)) if action == select));
}

#[test]
fn a_right_click_offers_to_remove_the_track() {
    let mut screen = Screen::new(4);
    let third_row = TRACKS_TOP + 2.5 * (ROW_HEIGHT + ROW_SPACING);
    // On the buttons for the input, on their edge, and on the name.
    for (x, y) in [(19.0, 0.0), (60.0, 4.0), (40.0, -14.0)] {
        screen.request = None;
        screen.click_with(PointerButton::Secondary, x, third_row + y);
        assert!(matches!(screen.request, Some(Request::SelectTrack(3))));
        if y >= 0.0 {
            screen.text_position("Remove Track");
            screen.key(Modifiers::NONE, Key::Escape);
        }
    }
    assert!(screen.commands.is_empty());
    screen.choose("Remove Track");
    let remove = EditCommand::RemoveTrack { track_id: 3 };
    assert_eq!(screen.carry_out(), [AudioCommand::Edit(remove)]);
    screen.key(CTRL, Key::Z);
    screen.carry_out();
    assert_eq!(screen.view.arrangement.track_index(3), Some(2));
}

#[test]
fn clicks_select_clips() {
    let mut screen = Screen::with_clips();
    let click = |screen: &mut Screen, (x, y): (f32, f32)| screen.click(x, y);
    click(&mut screen, at(2.0, 0));
    assert_eq!(screen.selection(), [1]);
    assert!(matches!(screen.request, Some(Request::SelectTrack(1))));
    click(&mut screen, at(6.0, 1));
    assert_eq!(screen.selection(), [3]);
    assert!(matches!(screen.request, Some(Request::SelectTrack(2))));
    // Ctrl and Shift add clips, and take them away again.
    screen.with(CTRL, |screen| click(screen, at(2.0, 0)));
    screen.with(Modifiers::SHIFT, |screen| click(screen, at(14.0, 0)));
    assert_eq!(screen.selection(), [1, 2, 3]);
    screen.with(CTRL, |screen| click(screen, at(6.0, 1)));
    assert_eq!(screen.selection(), [1, 2]);
    // Letting go of the key at once after the button is not too early.
    let (x, y) = at(6.0, 1);
    screen.move_to((x, y));
    for pressed in [true, false] {
        screen.frame(vec![
            Event::ModifiersChanged(CTRL),
            Event::PointerButton {
                pos: pos2(x, y),
                button: PointerButton::Primary,
                pressed,
                modifiers: CTRL,
            },
            Event::ModifiersChanged(Modifiers::NONE),
        ]);
    }
    screen.time += 1.0;
    assert_eq!(screen.selection(), [1, 2, 3]);
    // One of the selected clips alone.
    click(&mut screen, at(14.0, 0));
    assert_eq!(screen.selection(), [2]);
    click(&mut screen, at(10.0, 0));
    assert!(screen.selection().is_empty());
    assert!(screen.commands.is_empty());
}

#[test]
fn a_rectangle_selects_the_clips_that_it_touches() {
    let mut screen = Screen::with_clips();
    // From an empty track up to the end of clip 3, but not as far as clip 1.
    screen.drag(at(14.0, 2), at(11.0, 1));
    assert_eq!(screen.selection(), [3]);
    screen.with(CTRL, |screen| screen.drag(at(10.0, 0), at(12.5, 0)));
    assert_eq!(screen.selection(), [2, 3]);
    screen.drag(at(20.0, 3), at(5.0, 0));
    assert_eq!(screen.selection(), [1, 2, 3]);
    screen.drag(at(5.0, 3), at(9.0, 2));
    assert!(screen.selection().is_empty());
    assert!(!screen.timeline.editor.is_dragging() && screen.commands.is_empty());
}

#[test]
fn dragging_moves_a_clip_onto_the_grid_and_other_tracks() {
    let mut screen = Screen::with_clips();
    // 2.8 beats to the right, and two tracks down.
    screen.drag(at(3.0, 0), at(5.8, 2));
    let command = EditCommand::MoveClip {
        clip_id: 1,
        track_id: 3,
        start_beat: 3.0,
    };
    assert_eq!(screen.carry_out(), [AudioCommand::Edit(command)]);
    assert_eq!(screen.selection(), [1]);
    assert_eq!(screen.clips(), [(1, 3, 3.0, 8.0), SECOND, THIRD]);

    // Exactly where the pointer is without the grid.
    screen.view.arrangement.snap.enabled = false;
    screen.drag(at(4.0, 2), at(4.75, 2));
    assert_eq!(screen.clips()[0], (1, 3, 3.75, 8.0));
    // Straight down, it keeps its place in time even if that is not on the grid.
    screen.view.arrangement.snap.enabled = true;
    screen.drag(at(5.0, 2), at(5.1, 3));
    assert_eq!(screen.clips()[0], (1, 4, 3.75, 8.0));
    // Not further than the first beat and the last track.
    screen.drag(at(6.0, 3), (START - 5.0, 390.0));
    assert_eq!(screen.clips()[0], (1, 4, 0.0, 8.0));

    // A drag that ends where it began is nothing to undo.
    screen.drag(at(2.0, 3), at(2.3, 3));
    assert!(screen.commands.is_empty());
    for _ in 0..4 {
        screen.key(CTRL, Key::Z);
    }
    assert_eq!(screen.clips(), [FIRST, SECOND, THIRD]);
}

#[test]
fn selected_clips_move_together_in_one_step() {
    let mut screen = Screen::with_clips();
    screen.with(CTRL, |screen| {
        for (x, y) in [at(14.0, 0), at(6.0, 1)] {
            screen.click(x, y);
        }
    });
    screen.drag(at(14.0, 0), at(16.0, 1));
    assert_eq!(screen.commands.len(), 1);
    let moved = [FIRST, (2, 2, 14.0, 8.0), (3, 3, 6.0, 8.0)];
    assert_eq!(screen.clips(), moved);
    // Upwards, the topmost clip is the limit. To the left, the first one.
    screen.drag(at(15.0, 1), at(1.0, 0));
    assert_eq!(screen.clips(), [FIRST, (2, 1, 8.0, 8.0), (3, 2, 0.0, 8.0)]);
    screen.key(CTRL, Key::Z);
    assert_eq!(screen.clips(), moved);
    // Grabbing a clip that is not selected moves only this one.
    screen.drag(at(2.0, 0), at(3.0, 0));
    assert_eq!(screen.clips(), [(1, 1, 1.0, 8.0), moved[1], moved[2]]);
}

#[test]
fn a_drag_shows_a_preview_and_escape_cancels_it() {
    let mut screen = Screen::with_clips();
    screen.press(at(3.0, 0), at(5.0, 2));
    assert!(screen.timeline.editor.is_lifted(1) && !screen.timeline.editor.is_lifted(2));
    assert!(screen.commands.is_empty());
    let preview = |screen: &mut Screen| {
        let pointer = Place {
            beat: 5.0,
            row: 2.5,
        };
        let editor = &mut screen.timeline.editor;
        editor.update_drag(&screen.view, pointer, false, &mut Vec::new())
    };
    let clips = preview(&mut screen);
    let clip = clips[0].as_ref();
    assert_eq!((clip.track_id(), clip.start_beat()), (3, 2.0));
    // Other shortcuts have to wait.
    screen.key(Modifiers::NONE, Key::Delete);
    screen.key(Modifiers::NONE, Key::Escape);
    screen.button(PointerButton::Primary, false, at(5.0, 2));
    assert!(preview(&mut screen).is_empty() && screen.commands.is_empty());
    assert_eq!(screen.clips(), [FIRST, SECOND, THIRD]);
}

#[test]
fn dragging_an_edge_trims_the_clip() {
    let mut screen = Screen::with_clips();
    let (left, right) = (4.0 + 3.0 / BEAT, 12.0 - 3.0 / BEAT);
    screen.drag(at(left, 1), at(left + 2.2, 1));
    let command = EditCommand::TrimClipLeft {
        clip_id: 3,
        new_start_beat: 6.0,
    };
    assert_eq!(screen.carry_out(), [AudioCommand::Edit(command)]);
    assert_eq!(screen.view.arrangement.clips[2].offset_samples, 48_000);
    screen.drag(at(right, 1), at(right - 2.8, 1));
    let command = EditCommand::TrimClipRight {
        clip_id: 3,
        new_length_beats: 3.0,
    };
    assert_eq!(screen.carry_out(), [AudioCommand::Edit(command)]);
    assert_eq!(screen.clips(), [FIRST, SECOND, (3, 2, 6.0, 3.0)]);

    // Pulling the edges out again brings everything back, but not more than the file has.
    screen.drag(at(6.0 + 3.0 / BEAT, 1), at(1.0, 1));
    screen.carry_out();
    screen.drag(at(9.0 - 3.0 / BEAT, 1), at(25.0, 1));
    assert_eq!(screen.clips(), [FIRST, SECOND, THIRD]);
    screen.drag(at(right, 1), at(25.0, 1));
    assert!(screen.commands.is_empty());

    for _ in 0..2 {
        screen.key(CTRL, Key::Z);
    }
    assert_eq!(screen.clips()[2], (3, 2, 6.0, 3.0));
    assert_eq!(screen.selection(), [3]);
}

#[test]
fn the_s_key_splits_under_the_pointer_or_at_the_playhead() {
    let mut screen = Screen::with_clips();
    screen.move_to(at(5.4, 0));
    screen.key(Modifiers::NONE, Key::S);
    let split = |clip_id, at_beat| AudioCommand::Edit(EditCommand::SplitClip { clip_id, at_beat });
    assert_eq!(screen.carry_out(), [split(1, 5.0)]);
    let halves = [(1, 1, 0.0, 5.0), SECOND, THIRD, (4, 1, 5.0, 3.0)];
    assert_eq!(screen.clips(), halves);
    // The new half is selected, so that Delete removes what comes after the split.
    assert_eq!(screen.selection(), [4]);

    // Six beats are three seconds. Away from the clips, the selected ones are split there.
    screen.view.telemetry.position = 6 * 24_000;
    screen.move_to(at(2.0, 3));
    screen.key(Modifiers::NONE, Key::S);
    assert_eq!(screen.carry_out(), [split(4, 6.0)]);
    // Without a selection there, those on the selected track, which is the first one.
    screen.key(Modifiers::NONE, Key::Escape);
    screen.view.telemetry.position = 2 * 24_000;
    screen.key(Modifiers::NONE, Key::S);
    assert_eq!(screen.carry_out(), [split(1, 2.0)]);
    // Nothing to split.
    screen.view.telemetry.position = 100 * 24_000;
    screen.key(Modifiers::NONE, Key::S);
    assert!(screen.commands.is_empty());
}

#[test]
fn shortcuts_delete_duplicate_and_undo() {
    let mut screen = Screen::with_clips();
    screen.click(at(2.0, 0).0, at(2.0, 0).1);
    screen.key(CTRL, Key::D);
    let duplicated = [FIRST, SECOND, THIRD, (4, 1, 8.0, 8.0)];
    assert_eq!(screen.clips(), duplicated);
    // The duplicate is selected, so that the next one follows it.
    assert_eq!(screen.selection(), [4]);
    screen.key(CTRL, Key::D);
    assert_eq!(screen.clips()[4], (5, 1, 16.0, 8.0));

    screen.key(Modifiers::NONE, Key::Delete);
    assert_eq!(screen.clips(), duplicated);
    // Nothing is selected any more.
    screen.key(Modifiers::NONE, Key::Backspace);
    assert!(screen.commands.is_empty());

    screen.key(CTRL, Key::Z);
    assert_eq!(screen.clips()[4], (5, 1, 16.0, 8.0));
    screen.key(CTRL, Key::Z);
    screen.key(CTRL, Key::Z);
    assert_eq!(screen.clips(), [FIRST, SECOND, THIRD]);
    screen.key(CTRL | Modifiers::SHIFT, Key::Z);
    assert_eq!(screen.clips(), duplicated);
    screen.key(CTRL, Key::Y);
    screen.key(CTRL, Key::Y);
    assert_eq!(screen.clips(), duplicated);
    screen.key(Modifiers::NONE, Key::Backspace);
    assert_eq!(screen.clips(), duplicated);
}

#[test]
fn copies_cuts_and_pastes_at_the_playhead() {
    let mut screen = Screen::with_clips();
    let paste = || Event::Paste("whatever".into());
    // Nothing has been copied yet.
    screen.frame(vec![paste()]);
    screen.frame(vec![Event::Copy]);
    screen.frame(vec![paste()]);
    assert!(screen.commands.is_empty());

    // Onto the first track, which is the selected one, and on the grid.
    screen.click(at(6.0, 1).0, at(6.0, 1).1);
    screen.frame(vec![Event::Copy]);
    screen.view.telemetry.position = 21 * 24_000 + 2_000;
    screen.frame(vec![paste()]);
    assert_eq!(screen.clips(), [FIRST, SECOND, THIRD, (4, 1, 21.0, 8.0)]);
    assert_eq!(screen.selection(), [4]);

    screen.frame(vec![Event::Cut]);
    assert_eq!(screen.clips(), [FIRST, SECOND, THIRD]);
    screen.view.telemetry.position = 0;
    screen.frame(vec![paste()]);
    screen.frame(vec![paste()]);
    let pasted = [(5, 1, 0.0, 8.0), (6, 1, 0.0, 8.0)];
    assert_eq!(screen.clips()[3..], pasted);
    screen.key(CTRL, Key::Z);
    assert_eq!(screen.clips()[3..], pasted[..1]);
}

#[test]
fn a_right_click_on_a_clip_opens_its_menu() {
    let mut screen = Screen::with_clips();
    let open = |screen: &mut Screen, (x, y): (f32, f32)| {
        screen.click_with(PointerButton::Secondary, x, y);
    };
    open(&mut screen, at(3.2, 0));
    assert_eq!(screen.selection(), [1]);
    screen.choose("Split");
    assert_eq!(screen.clips()[3], (4, 1, 3.0, 5.0));

    open(&mut screen, at(6.0, 1));
    screen.choose("Duplicate");
    assert_eq!(screen.clips()[4], (5, 2, 12.0, 8.0));

    // A menu is for the whole selection if it belongs to one of its clips.
    screen.with(CTRL, |screen| screen.click(at(6.0, 1).0, at(6.0, 1).1));
    open(&mut screen, at(14.0, 1));
    assert_eq!(screen.selection(), [3, 5]);
    screen.choose("Copy");
    open(&mut screen, at(14.0, 1));
    screen.choose("Delete");
    assert_eq!(screen.clips().len(), 3);

    // On an empty part of a lane, copied clips can be placed at the pointer.
    open(&mut screen, at(21.1, 2));
    assert!(matches!(screen.request, Some(Request::SelectTrack(3))));
    screen.choose("Paste Here");
    assert_eq!(screen.clips()[3..], [(6, 3, 21.0, 8.0), (7, 3, 29.0, 8.0)]);
}

#[test]
fn the_grid_can_be_changed() {
    let mut screen = Screen::with_clips();
    screen.view.arrangement.snap.grid = SnapGrid::Bar;
    screen.drag(at(2.0, 0), at(5.0, 2));
    assert_eq!(screen.clips()[0], (1, 3, 4.0, 8.0));
    screen.view.arrangement.snap.grid = SnapGrid::Eighth;
    screen.drag(at(5.0, 2), at(5.6, 2));
    assert_eq!(screen.clips()[0], (1, 3, 4.5, 8.0));
}

#[test]
fn dragging_in_the_ruler_selects_time() {
    let mut screen = Screen::with_clips();
    let ruler = |beat: f32| (START + beat * BEAT, 12.0);
    screen.drag(ruler(9.3), ruler(3.8));
    let range = |start, end| Some(TimeSelection { start, end });
    let selected = |screen: &Screen| screen.timeline.editor.time_selection;
    assert_eq!(selected(&screen), range(4.0, 9.0));
    // The playhead does not move, and nothing loops yet.
    assert!(screen.commands.is_empty());

    // While looping, another selection is what is repeated from now on.
    screen.view.telemetry.looping = true;
    screen.drag(ruler(1.0), ruler(3.0));
    let set = EditCommand::SetLoopRange {
        start: 1.0,
        end: 3.0,
    };
    assert_eq!(screen.carry_out(), [AudioCommand::Edit(set)]);
    assert_eq!(screen.view.arrangement.loop_range, range(1.0, 3.0));

    // Clicking inside keeps the selection. Clicking outside or Escape removes it.
    screen.click(ruler(2.0).0, 12.0);
    assert_eq!(selected(&screen), range(1.0, 3.0));
    screen.click(ruler(5.0).0, 12.0);
    assert_eq!(selected(&screen), None);
    screen.drag(ruler(1.0), ruler(3.0));
    screen.key(Modifiers::NONE, Key::Escape);
    assert_eq!(selected(&screen), None);
}

#[test]
fn clicking_the_timeline_makes_the_shortcuts_work_again() {
    let mut screen = Screen::with_clips();
    let button = Id::unique("a button that was reached with the tab key");
    screen.ctx.memory_mut(|memory| memory.request_focus(button));
    screen.key(Modifiers::NONE, Key::S);
    assert!(screen.commands.is_empty());
    screen.ctx.memory_mut(|memory| memory.request_focus(button));
    screen.click(at(2.0, 0).0, at(2.0, 0).1);
    screen.key(Modifiers::NONE, Key::S);
    assert_eq!(screen.commands.len(), 1);
}

#[test]
fn space_plays_and_pauses() {
    let mut screen = Screen::new(1);
    screen.key(Modifiers::NONE, Key::Space);
    screen.view.telemetry.playing = true;
    screen.key(Modifiers::NONE, Key::Space);
    assert_eq!(screen.commands, [AudioCommand::Play, AudioCommand::Pause]);
}

#[test]
fn the_view_follows_the_playhead_while_playing() {
    let mut screen = Screen::with_clips();
    let visible = |screen: &Screen, beat: f64| {
        Areas::new(SCREEN, global_rows::HEIGHT)
            .lanes
            .contains(screen.scale().x(beat))
    };
    let play_at = |screen: &mut Screen, beat: usize, playing| {
        screen.view.telemetry.position = beat * 24_000;
        screen.view.telemetry.playing = playing;
        screen.frame(Vec::new());
    };
    play_at(&mut screen, 10, true);
    assert_eq!(screen.timeline.scroll, 0.0);
    play_at(&mut screen, 60, true);
    assert!(visible(&screen, 60.0) && !visible(&screen, 10.0));
    let page = screen.timeline.scroll;
    play_at(&mut screen, 70, true);
    assert_eq!(screen.timeline.scroll, page);
    // Back to the start of a loop.
    play_at(&mut screen, 8, true);
    assert!(visible(&screen, 8.0));

    // While stopped, the user can look wherever they want.
    play_at(&mut screen, 60, false);
    assert!(!visible(&screen, 60.0));
    screen.wheel(500.0, 100.0, -3.0, Modifiers::SHIFT);
    let scrolled = screen.timeline.scroll;
    assert!(scrolled > 0.5);
    // And with the switch off, also while playing.
    screen.timeline.follow = false;
    play_at(&mut screen, 200, true);
    assert_eq!(screen.timeline.scroll, scrolled);
}

#[test]
fn dragging_to_the_edge_scrolls() {
    let mut screen = Screen::with_clips();
    let right = Areas::new(SCREEN, global_rows::HEIGHT).lanes.max - 4.0;
    screen.press(at(2.0, 0), (right, at(0.0, 0).1));
    for _ in 0..30 {
        screen.frame(Vec::new());
    }
    let scroll = screen.timeline.scroll;
    assert!(scroll > 1.0);
    let expected = screen.scale().beat(right) - 2.0;
    screen.button(PointerButton::Primary, false, (right, at(0.0, 0).1));
    // The clip went along.
    let start = screen.clips()[0].2;
    assert!((start - expected).abs() <= 0.6, "{start} is not {expected}");
    let after = screen.timeline.scroll;
    screen.frame(Vec::new());
    assert_eq!(screen.timeline.scroll, after);
}

impl Screen {
    /// Adds clip 4 with notes, from beat 16 to 24 on the third track.
    fn add_notes(&mut self) {
        let note = |pitch, start_beat| MidiNote {
            pitch,
            velocity: 100,
            start_beat,
            length_beats: 1.0,
            channel: 0,
        };
        self.view.arrangement.midi_clips.push(MidiClip {
            id: 4,
            track_id: 3,
            start_beat: 16.0,
            length_beats: 8.0,
            name: "Melody".into(),
            notes: vec![note(60, 0.0), note(64, 3.5), note(67, 6.0)],
        });
        self.frame(Vec::new());
    }

    /// The ID, track, start, length and number of notes of every clip with notes.
    fn midi_clips(&mut self) -> Vec<(u64, u64, f64, f64, usize)> {
        self.carry_out();
        let clips = self.view.arrangement.midi_clips.iter();
        clips
            .map(|c| {
                (
                    c.id,
                    c.track_id,
                    c.start_beat,
                    c.length_beats,
                    c.notes.len(),
                )
            })
            .collect()
    }
}

/// Everything that can be done with a clip with audio works for one with notes, too.
#[test]
fn clips_with_notes_are_edited_like_others() {
    let mut screen = Screen::with_clips();
    screen.add_notes();
    let original = (4, 3, 16.0, 8.0, 3);
    // To another track, together with a clip that has audio.
    screen.click(at(6.0, 1).0, at(6.0, 1).1);
    screen.with(CTRL, |screen| screen.click(at(18.0, 2).0, at(18.0, 2).1));
    assert_eq!(screen.selection(), [3, 4]);
    screen.drag(at(18.0, 2), at(20.0, 3));
    assert_eq!(screen.midi_clips(), [(4, 4, 18.0, 8.0, 3)]);
    assert_eq!(screen.clips()[2], (3, 3, 6.0, 8.0));
    screen.key(CTRL, Key::Z);
    assert_eq!(screen.midi_clips(), [original]);

    // Trimming hides notes but keeps them.
    screen.click(at(28.0, 3).0, at(28.0, 3).1);
    let edge = |beat, by: f32| {
        let (x, y) = at(beat, 2);
        (x + by, y)
    };
    screen.drag(edge(16.0, 2.0), edge(18.0, 2.0));
    assert_eq!(screen.midi_clips(), [(4, 3, 18.0, 6.0, 3)]);
    screen.drag(edge(24.0, -2.0), edge(25.0, -2.0));
    assert_eq!(screen.midi_clips(), [(4, 3, 18.0, 7.0, 3)]);
    screen.key(CTRL, Key::Z);
    screen.key(CTRL, Key::Z);
    assert_eq!(screen.midi_clips(), [original]);

    // The second note goes across the split.
    screen.move_to(at(20.1, 2));
    screen.key(Modifiers::NONE, Key::S);
    let halves = [(4, 3, 16.0, 4.0, 2), (5, 3, 20.0, 4.0, 2)];
    assert_eq!(screen.midi_clips(), halves);
    screen.key(CTRL, Key::Z);
    screen.midi_clips();

    screen.click(at(18.0, 2).0, at(18.0, 2).1);
    screen.key(CTRL, Key::D);
    assert_eq!(screen.midi_clips()[1..], [(6, 3, 24.0, 8.0, 3)]);
    // The new one is selected.
    assert_eq!(screen.selection(), [6]);
    screen.key(Modifiers::NONE, Key::Delete);
    assert_eq!(screen.midi_clips(), [original]);
    screen.click(at(18.0, 2).0, at(18.0, 2).1);
    screen.frame(vec![Event::Copy]);
    screen.view.telemetry.position = 24_000 * 30;
    screen.frame(vec![Event::Paste("Melody".into())]);
    // On the selected track.
    assert_eq!(screen.midi_clips()[1..], [(7, 1, 30.0, 8.0, 3)]);
}

#[test]
fn a_double_click_opens_the_notes_of_a_clip() {
    let mut screen = Screen::with_clips();
    screen.add_notes();
    let double_click = |screen: &mut Screen, (x, y): (f32, f32)| {
        screen.request = None;
        screen.click(x, y);
        screen.time -= 1.0;
        screen.click(x, y);
        screen.request.take()
    };
    let request = double_click(&mut screen, at(18.0, 2));
    let expected = (3, 4);
    assert!(matches!(
        request,
        Some(Request::EditNotes { track_id, clip_id }) if (track_id, clip_id) == expected
    ));
    // Clips with audio have no notes.
    let request = double_click(&mut screen, at(6.0, 1));
    assert!(matches!(request, Some(Request::SelectTrack(2))));
    screen.request = None;
    let (x, y) = at(18.0, 2);
    screen.click_with(PointerButton::Secondary, x, y);
    screen.choose("Edit Notes");
    assert!(matches!(screen.request, Some(Request::EditNotes { .. })));
}

#[test]
fn rows_make_room_for_automation() {
    let scale = timeline(50.0, 0.0).scale(Rangef::new(0.0, 1_000.0));
    let rows = Rows::new(
        100.0,
        [false, true, false]
            .map(|is_open| (ROW_HEIGHT, is_open))
            .into_iter(),
        scale,
        Rangef::EVERYTHING,
    );
    let row = |y: f32| rows.place(pos2(0.0, y)).row;
    let below = LANE_HEIGHT + ROW_SPACING;
    let tops = [100.0, 154.0, 208.0 + below, 262.0 + below];
    for (index, top) in tops.into_iter().enumerate() {
        assert_eq!(row(top), index as f32);
        assert_eq!(rows.lane(index).top(), top);
    }
    // The automation belongs to the track above it.
    assert_eq!(row(208.0 + 40.0).floor(), 1.0);
    assert_eq!(row(207.0 + below).floor(), 1.0);
    // Above the first and below the last track.
    assert_eq!((row(46.0), row(316.0 + below)), (-1.0, 4.0));
    for y in [30.0, 100.0, 120.0, 153.0, 180.0, 207.0, 240.0, 290.0, 500.0] {
        let place = rows.place(pos2(77.0, y));
        assert!((rows.pos(place) - pos2(77.0, y)).length() < 0.01, "{y}");
    }
}

#[test]
fn clips_can_be_moved_past_an_open_lane() {
    let mut screen = Screen::with_clips();
    let owner = Some(StripId::Track(1));
    screen.timeline.automation.toggle(owner);
    screen.frame(Vec::new());
    let below = LANE_HEIGHT + ROW_SPACING;
    let lower = |(x, y): (f32, f32)| (x, y + below);
    // Onto the second track, which is further down now.
    screen.drag(at(2.0, 0), lower(at(3.0, 1)));
    assert_eq!(screen.clips()[0], (1, 2, 1.0, 8.0));
    // Dropped on the lane, it belongs to the track above that.
    let (x, y) = at(1.0, 0);
    screen.drag(lower(at(2.0, 1)), (x, y + ROW_HEIGHT));
    assert_eq!(screen.clips()[0], (1, 1, 0.0, 8.0));
    // A rectangle around the second track only.
    let (left, top) = lower(at(3.0, 1));
    let (right, bottom) = lower(at(14.0, 1));
    screen.drag((left, top - 20.0), (right, bottom + 20.0));
    assert_eq!(screen.selection(), [3]);
}

impl Screen {
    /// Drags with the middle button, and leaves it pressed.
    fn begin_pan(&mut self, from: (f32, f32), to: (f32, f32)) {
        self.move_to(from);
        self.button(PointerButton::Middle, true, from);
        for step in 1..=4 {
            let part = step as f32 / 4.0;
            let x = egui::lerp(from.0..=to.0, part);
            self.move_to((x, egui::lerp(from.1..=to.1, part)));
        }
    }

    fn pan(&mut self, from: (f32, f32), to: (f32, f32)) {
        self.begin_pan(from, to);
        self.button(PointerButton::Middle, false, to);
        self.time += 1.0;
    }

    /// Asserts that nothing has happened apart from scrolling.
    #[track_caller]
    fn assert_untouched(&mut self) {
        assert!(self.commands.is_empty(), "{:?}", self.commands);
        assert!(self.request.is_none() && self.selection().is_empty());
        assert!(!self.timeline.is_dragging());
        assert_eq!(self.timeline.editor.time_selection, None);
        assert!(!self.history.can_undo());
    }
}

#[test]
fn dragging_with_the_middle_button_moves_the_view() {
    let mut screen = Screen::with_clips();
    for id in 5..=20 {
        screen.view.arrangement.add_track(id);
    }
    screen.frame(Vec::new());
    screen.request = None;
    let limit = screen.timeline.rows.limit;
    assert!(limit > 300.0);

    // On a clip, along with the pointer in both directions.
    screen.pan((700.0, 350.0), (700.0 - 10.0 * BEAT, 250.0));
    assert!((screen.timeline.scroll - 10.0).abs() < 1e-3);
    assert_eq!(screen.timeline.rows.offset, 100.0);
    screen.assert_untouched();
    // It has ended, so nothing follows the pointer any more.
    screen.move_to((100.0, 100.0));
    screen.move_to((900.0, 390.0));
    assert!((screen.timeline.scroll - 10.0).abs() < 1e-3);
    assert_eq!(screen.timeline.rows.offset, 100.0);

    // Back again, from the ruler. It does not go on before the start.
    screen.pan((300.0, 12.0), (300.0 + 4.0 * BEAT, 42.0));
    assert!((screen.timeline.scroll - 6.0).abs() < 1e-3);
    assert_eq!(screen.timeline.rows.offset, 70.0);
    screen.pan((200.0, 200.0), (1_190.0, 399.0));
    assert_eq!(
        (screen.timeline.scroll, screen.timeline.rows.offset),
        (0.0, 0.0)
    );
    // Nor beyond the last track.
    for _ in 0..8 {
        screen.pan((500.0, 380.0), (500.0, 130.0));
    }
    assert_eq!(screen.timeline.rows.offset, limit);
    screen.assert_untouched();
}

#[test]
fn moving_the_view_leaves_everything_else_alone() {
    let mut screen = Screen::with_clips();
    screen.request = None;
    // A click without moving, on a clip, on an empty lane, and on the ruler.
    for (x, y) in [at(2.0, 0), at(20.0, 3), (START + 3.0 * BEAT, 12.0)] {
        screen.click_with(PointerButton::Middle, x, y);
    }
    // On a clip and its edge.
    screen.pan(at(3.0, 0), at(3.0, 2));
    screen.pan(at(8.0 - 3.0 / BEAT, 0), at(8.0, 0));
    assert_eq!(screen.view(), (32.0, 0.0));
    screen.assert_untouched();
    assert_eq!(screen.clips(), [FIRST, SECOND, THIRD]);

    // Not from the names and the controls.
    screen.pan((40.0, 200.0), (10.0, 200.0));
    screen.pan((1_060.0, 200.0), (700.0, 200.0));
    assert_eq!(screen.timeline.scroll, 0.0);

    // A drag with the other button goes on, and the view stays.
    screen.press(at(3.0, 0), at(5.0, 1));
    screen.begin_pan(at(5.0, 1), at(6.0, 1));
    assert_eq!(screen.timeline.scroll, 0.0);
    screen.button(PointerButton::Middle, false, at(6.0, 1));
    screen.button(PointerButton::Primary, false, at(6.0, 1));
    assert_eq!(screen.clips()[0], (1, 2, 3.0, 8.0));

    // Following the playhead waits until the button is released.
    screen.view.telemetry.playing = true;
    screen.begin_pan(at(20.0, 3), at(8.0, 3));
    assert!((screen.timeline.scroll - 12.0).abs() < 1e-3);
    screen.button(PointerButton::Middle, false, at(8.0, 3));
    screen.frame(Vec::new());
    assert_eq!(screen.timeline.scroll, 0.0);
}

#[test]
fn the_plain_wheel_scrolls_in_time_if_all_tracks_are_in_view() {
    let mut screen = Screen::new(4);
    assert_eq!(screen.timeline.rows.limit, 0.0);
    for y in [12.0, 200.0] {
        screen.wheel(500.0, y, -3.0, Modifiers::NONE);
        assert!(screen.timeline.scroll > 0.5);
        screen.wheel(500.0, y, 9.0, Modifiers::NONE);
        assert_eq!(screen.view(), (32.0, 0.0));
    }

    // With more of them, the wheel scrolls through the tracks, over the ruler as well.
    let mut screen = Screen::new(20);
    screen.wheel(500.0, 12.0, -3.0, Modifiers::NONE);
    let offset = screen.timeline.rows.offset;
    assert!(offset > 20.0);
    screen.wheel(500.0, 200.0, -3.0, Modifiers::NONE);
    assert!((screen.timeline.rows.offset - 2.0 * offset).abs() < 1.0);
    assert_eq!(screen.view(), (32.0, 0.0));
    // The keys still mean the same.
    screen.wheel(500.0, 200.0, -3.0, Modifiers::SHIFT);
    assert!(screen.timeline.scroll > 0.5);
    let (zoom, _) = screen.view();
    screen.wheel(500.0, 200.0, 3.0, CTRL);
    assert!(screen.view().0 > zoom);
    assert!((screen.timeline.rows.offset - 2.0 * offset).abs() < 1.0);
}

#[test]
fn rows_have_different_heights() {
    let scale = timeline(50.0, 0.0).scale(Rangef::new(0.0, 1_000.0));
    let tracks = [(30.0, false), (200.0, true), (30.0, true), (100.0, false)];
    let rows = Rows::new(100.0, tracks.into_iter(), scale, Rangef::EVERYTHING);
    // The automation is as high as the track, but never lower than usual.
    let tops = [100.0, 132.0, 536.0, 568.0 + LANE_HEIGHT + 2.0];
    for (index, (top, (height, _))) in tops.into_iter().zip(tracks).enumerate() {
        let lane = rows.lane(index);
        assert_eq!((lane.top(), lane.height()), (top, height));
        let row = |y: f32| rows.place(pos2(0.0, y)).row.floor();
        assert_eq!((row(top), row(top + height)), (index as f32, index as f32));
    }
    for y in (0..900).map(|y| y as f32 + 0.5) {
        let place = rows.place(pos2(77.0, y));
        assert!((rows.pos(place) - pos2(77.0, y)).length() < 0.01, "{y}");
    }
}

impl Screen {
    /// The lower edge of a track.
    fn edge(&self, index: usize) -> f32 {
        let tracks = &self.view.arrangement.tracks[..=index];
        let rows = tracks.iter().map(|track| row_height(track) + ROW_SPACING);
        TRACKS_TOP + rows.sum::<f32>() - ROW_SPACING - 1.0
    }

    /// Drags the lower edge of a track step by step, with the control thread keeping up.
    fn resize(&mut self, index: usize, x: f32, by: f32) {
        let y = self.edge(index);
        self.move_to((x, y));
        self.button(PointerButton::Primary, true, (x, y));
        for step in 1..=5 {
            self.move_to((x, y + by * step as f32 / 5.0));
            self.carry_out();
        }
        self.button(PointerButton::Primary, false, (x, y + by));
        self.carry_out();
        self.time += 1.0;
    }

    fn heights(&self) -> Vec<f32> {
        let tracks = self.view.arrangement.tracks.iter();
        tracks.map(row_height).collect()
    }
}

#[test]
fn dragging_the_lower_edge_of_a_track_changes_its_height() {
    let mut screen = Screen::with_clips();
    screen.request = None;
    // From the name, a clip, and the controls.
    screen.resize(0, 40.0, 60.0);
    assert_eq!(screen.heights(), [112.0, 52.0, 52.0, 52.0]);
    screen.resize(1, START + 6.0 * BEAT, 20.0);
    screen.resize(1, 1_000.0, -30.0);
    assert_eq!(screen.heights(), [112.0, 42.0, 52.0, 52.0]);
    // It stays within limits, and does not jump when the pointer returns.
    screen.resize(1, 40.0, -200.0);
    assert_eq!(screen.heights()[1], MIN_TRACK_HEIGHT);
    screen.resize(1, 40.0, 100.0);
    screen.resize(1, 40.0, 250.0);
    assert_eq!(screen.heights()[1], MAX_TRACK_HEIGHT);
    // Nothing else has happened, and there is nothing to undo.
    screen.assert_untouched();
    assert_eq!(screen.clips(), [FIRST, SECOND, THIRD]);

    // A double click brings the usual height back. If a track has that, there is no command.
    screen.view.arrangement.tracks[1].set_height(Some(90.0));
    screen.frame(Vec::new());
    let y = screen.edge(1);
    screen.click(40.0, y);
    screen.time -= 1.0;
    screen.click(40.0, y);
    let reset = AudioCommand::SetTrackHeight {
        track_id: 2,
        height: None,
    };
    assert_eq!(screen.carry_out(), [reset]);
    screen.click(40.0, screen.edge(1));
    screen.time -= 1.0;
    screen.click(40.0, screen.edge(1));
    assert!(screen.commands.is_empty());
    // As does dragging it there.
    screen.resize(0, 40.0, -60.0);
    assert_eq!(screen.view.arrangement.tracks[0].height, None);
}

/// Clips, the pointer and the controls all go by the height of the row.
#[test]
fn everything_fits_into_rows_of_any_height() {
    for height in [MIN_TRACK_HEIGHT, 140.0] {
        let mut screen = Screen::with_clips();
        screen.view.arrangement.tracks[0].set_height(Some(height));
        screen.frame(Vec::new());
        let below = height - ROW_HEIGHT;
        let lower = |(x, y): (f32, f32)| (x, y + below);
        screen.drag((at(3.0, 0).0, TRACKS_TOP + height - 8.0), lower(at(5.0, 1)));
        assert_eq!(screen.clips()[0], (1, 2, 2.0, 8.0));
        screen.drag(lower(at(12.0, 2)), lower(at(5.0, 1)));
        assert_eq!(screen.selection(), [1, 3]);
        screen.commands.clear();

        // Mute, solo and automation of the first two tracks.
        let controls = height.min(76.0);
        for (track, top, height) in [
            (1, TRACKS_TOP, controls),
            (2, TRACKS_TOP + height + ROW_SPACING, ROW_HEIGHT),
        ] {
            screen.click(1_125.0, top + height * 0.3);
            screen.click(1_125.0, top + height * 0.7);
            // Below the name, which is where it always is in higher rows.
            let arm = if height < ROW_HEIGHT { 20.0 } else { 32.0 };
            screen.click(19.0, top + arm);
            let sent = std::mem::take(&mut screen.commands);
            let expected = [
                AudioCommand::SetTrackMute {
                    track_id: track,
                    mute: true,
                },
                AudioCommand::SetTrackSolo {
                    track_id: track,
                    solo: true,
                },
                AudioCommand::SetTrackArmed {
                    track_id: track,
                    armed: true,
                },
            ];
            assert_eq!(sent, expected);
        }
    }
}
