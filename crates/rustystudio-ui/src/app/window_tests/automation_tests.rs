//! Tests of the automation lanes in the window.

use egui::pos2;
use rustystudio_core::arrangement::beats_to_samples;
use rustystudio_core::automation::AutomationMode::{self, Latch, Off, Read, Touch, Write};
use rustystudio_core::automation::AutomationTarget::{self, MasterGain, TrackGain, TrackPan};
use rustystudio_core::automation::{AutomationLane, AutomationPoint};

use super::*;
use crate::automation::LANE_HEIGHT;

const HINT: &str = "Double-click to add a point";
/// The same for a lane that can be written.
const RECORD_HINT: &str = "Play and move the control to record it";

impl Window {
    /// Opens the lane of the master (0) or of a track, counted from 1, with its button in the
    /// timeline.
    fn press_a(&mut self, row: usize) {
        let pos = self.places("A")[row];
        self.click_at(pos);
    }

    /// Where a beat is on the screen, before scrolling and zooming.
    pub(super) fn x(&self, beat: f32) -> f32 {
        const PER_BEAT: f32 = 32.0;
        // The label of the first bar is right next to its line.
        let (_, label) = self.texts.iter().find(|(text, _)| text == "Bar 1").unwrap();
        label.left() - 3.0 + beat * PER_BEAT
    }

    /// The points that are visible, from the left to the right.
    fn points(&self) -> Vec<Pos2> {
        let circles = self.circles.iter();
        let points = circles.filter(|(color, center)| {
            (358.0..1_140.0).contains(&center.x)
                && [
                    colors().accent,
                    colors().strong_text,
                    colors().weak_text,
                ]
                .contains(color)
                // Not the marks on the controls at the right.
                && center.x < 1_152.0 - crate::track_controls::WIDTH - 12.0
        });
        let mut points: Vec<Pos2> = points.map(|(_, center)| *center).collect();
        points.sort_by(|a, b| a.x.total_cmp(&b.x));
        points
    }

    /// The dots on controls that follow automation, in the part of the window from `top` on.
    fn marks(&self, top: f32) -> Vec<Pos2> {
        let points = self.points();
        let circles = self.circles.iter();
        circles
            .filter(|(color, center)| {
                *color == colors().accent && center.y > top && !points.contains(center)
            })
            .map(|(_, center)| *center)
            .collect()
    }

    fn lane(&self, target: AutomationTarget) -> Vec<(f64, f64)> {
        let lane = self.app.view.arrangement.lane(target);
        let points = lane.map_or(&[][..], |lane| &lane.points).iter();
        points.map(|point| (point.beat, point.value)).collect()
    }

    /// Chooses another mode with the button in front of the only lane that is open.
    #[track_caller]
    fn choose_mode(&mut self, current: AutomationMode, next: AutomationMode) {
        let button = format!("{} {}", current.label(), crate::widgets::icon::OPEN);
        self.click(&button);
        // The one in the menu is below the button.
        let top = self.find(&button).y;
        let mut entries = self.places(next.label()).into_iter();
        let entry = entries.find(|pos| pos.y > top).expect("a menu");
        self.click_at(entry);
    }

    /// What is red: outlines of controls, and dots on them. The button for recording always has one.
    fn red(&self) -> (usize, usize) {
        let red = colors().red;
        let strokes = self.strokes.iter().filter(|(color, _)| *color == red);
        let circles = self.circles.iter().filter(|(color, _)| *color == red);
        (strokes.count(), circles.count() - 1)
    }

    /// Tells the window what is being written.
    fn written(&mut self, lanes: Vec<AutomationLane>) {
        let written = AudioEvent::AutomationWritten(lanes);
        self.events.send(written).unwrap();
        self.frame(Vec::new());
    }

    /// Plays at a beat.
    fn play_at(&mut self, beat: f64, playing: bool) {
        self.telemetry.write(Telemetry {
            sample_rate: 48_000,
            playing,
            position: beats_to_samples(beat, 120.0, 48_000),
            ..Telemetry::default()
        });
        self.frame(Vec::new());
    }
}

/// The only edit that was sent. Selecting a track does not count.
#[track_caller]
pub(super) fn edit(mut commands: Vec<AudioCommand>) -> EditCommand {
    commands.retain(|command| !matches!(command, AudioCommand::SelectPlugin { .. }));
    match &commands[..] {
        [AudioCommand::Edit(edit)] => edit.clone(),
        _ => panic!("{commands:?}"),
    }
}

#[test]
fn the_a_button_shows_and_hides_the_lane() {
    let mut window = Window::new();
    let track_2 = window.find("Track 2");
    assert!(!window.shows(HINT));
    // The master is above the tracks.
    window.press_a(1);
    assert!(window.shows(HINT));
    let moved = window.find("Track 2");
    assert_eq!(moved.y - track_2.y, LANE_HEIGHT + 2.0);
    let lane = window.find(HINT).y;
    assert!(track_2.y < lane && lane < moved.y);
    window.press_a(1);
    assert!(!window.shows(HINT));
    assert_eq!(window.find("Track 2"), track_2);

    // The menu of the track does the same.
    window.click_with(PointerButton::Secondary, track_2);
    window.click("Show Automation");
    assert!(window.shows(HINT));
    let track_3 = window.find("Track 3");
    window.click_with(PointerButton::Secondary, track_2);
    window.click("Automate");
    window.click("Pan");
    // It still is the same lane, but for another parameter.
    assert!(window.shows("centre") && window.shows("100% left"));
    assert_eq!(window.find("Track 3"), track_3);
    window.click_with(PointerButton::Secondary, track_2);
    window.click("Hide Automation");
    assert!(!window.shows(HINT));
    // All of this only matters to the UI, apart from the selected track.
    let is_selection =
        |command: &AudioCommand| matches!(command, AudioCommand::SelectPlugin { .. });
    assert!(window.carry_out().iter().all(is_selection));
}

#[test]
fn points_can_be_added_moved_and_deleted() {
    let mut window = Window::new();
    window.press_a(1);
    let middle = window.find(HINT).y;
    // Close to beat 6, and so exactly on it.
    let pos = pos2(window.x(6.2), middle);
    window.double_click_at(pos);
    let EditCommand::AddAutomationPoint {
        target,
        beat,
        value,
    } = edit(window.carry_out())
    else {
        panic!("no point added");
    };
    assert_eq!((target, beat), (TrackGain(1), 6.0));
    // Half way between silence and 6 dB.
    assert!((value + 27.0).abs() < 1.5, "{value}");
    assert_eq!(window.points(), [pos2(window.x(6.0), window.points()[0].y)]);
    assert!((window.points()[0].y - middle).abs() < 1.0);
    assert!(!window.shows(HINT));

    // Two to the right and up. Only the end of the movement becomes an edit.
    let from = window.points()[0];
    let press = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    window.frame(vec![Event::PointerMoved(from)]);
    window.frame(vec![press(from, true)]);
    let to = from + vec2(65.0, -20.0);
    for part in [0.3, 0.7, 1.0] {
        window.frame(vec![Event::PointerMoved(from + (to - from) * part)]);
    }
    window.frame(Vec::new());
    assert!(window.commands.try_iter().next().is_none());
    // It is shown in its new place already, with the value next to it.
    assert!((window.points()[0] - pos2(window.x(8.0), to.y)).length() < 1.0);
    let shows_value = |window: &Window| {
        let mut texts = window.texts.iter();
        texts.any(|(text, _)| text.starts_with("Bar 3.1, -") && text.ends_with(" dB"))
    };
    assert!(shows_value(&window), "{:?}", window.texts);
    window.frame(vec![press(to, false)]);
    let EditCommand::MoveAutomationPoint {
        index: 0,
        beat,
        value: moved,
        ..
    } = edit(window.carry_out())
    else {
        panic!("not moved");
    };
    assert!(beat == 8.0 && moved > value + 15.0, "{moved}");
    assert_eq!(window.lane(TrackGain(1)), [(8.0, moved)]);
    window.time += 1.0;

    // A second point, and the first one deleted by a right click.
    window.double_click_at(pos2(window.x(4.0), middle));
    window.carry_out();
    assert_eq!(window.points().len(), 2);
    let second = window.points()[1];
    window.click_with(PointerButton::Secondary, second);
    let expected = EditCommand::DeleteAutomationPoint {
        target: TrackGain(1),
        index: 1,
    };
    assert_eq!(edit(window.carry_out()), expected);
    let left = window.lane(TrackGain(1));
    assert_eq!((left.len(), left[0].0), (1, 4.0));

    // All of that is part of the history.
    let mut states = vec![left];
    for _ in 0..4 {
        window.key(CTRL, Key::Z);
        window.carry_out();
        states.push(window.lane(TrackGain(1)));
    }
    let lengths: Vec<usize> = states.iter().map(Vec::len).collect();
    assert_eq!(lengths, [1, 2, 1, 1, 0]);
    assert_eq!(states[3], [(6.0, value)]);
    assert!(window.shows(HINT));
    for state in states.iter().rev().skip(1) {
        let redo = Modifiers {
            shift: true,
            ..CTRL
        };
        window.key(redo, Key::Z);
        window.carry_out();
        assert_eq!(window.lane(TrackGain(1)), *state);
    }
}

#[test]
fn a_drag_stays_between_its_neighbours_and_can_be_cancelled() {
    let mut window = Window::new();
    let target = TrackPan(1);
    for (beat, value) in [(4.0, -1.0), (8.0, 0.0), (12.0, 1.0)] {
        let add = EditCommand::AddAutomationPoint {
            target,
            beat,
            value,
        };
        add.apply(&mut window.arrangement).unwrap();
    }
    window.report();
    window.frame(Vec::new());
    // The lane shows what is automated.
    window.press_a(1);
    let points = window.points();
    assert_eq!(points.len(), 3);
    window.drag(points[1], vec2(400.0, 0.0));
    let expected = EditCommand::MoveAutomationPoint {
        target,
        index: 1,
        beat: 12.0,
        value: 0.0,
    };
    assert_eq!(edit(window.carry_out()), expected);

    let from = window.points()[0];
    let button = |pressed| Event::PointerButton {
        pos: from,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    window.frame(vec![Event::PointerMoved(from)]);
    window.frame(vec![button(true)]);
    window.frame(vec![Event::PointerMoved(from + vec2(-80.0, -20.0))]);
    window.frame(Vec::new());
    assert_ne!(window.points()[0], from);
    window.key(Modifiers::NONE, Key::Escape);
    assert_eq!(window.points()[0], from);
    window.frame(vec![button(false)]);
    assert!(window.carry_out().is_empty());
    // A click alone changes nothing either.
    window.click_at(from);
    assert!(window.carry_out().is_empty());
}

#[test]
fn lanes_can_be_turned_off_and_cleared() {
    let mut window = Window::new();
    window.press_a(1);
    assert!(!window.shows("Clear"));
    let middle = window.find(HINT);
    window.double_click_at(middle);
    window.carry_out();
    let accent = |window: &Window| {
        let points = window.points();
        let circle = window.circles.iter().find(|(_, c)| *c == points[0]);
        circle.unwrap().0 == colors().accent
    };
    // Away from the point, which is lit otherwise.
    window.frame(vec![Event::PointerMoved(Pos2::ZERO)]);
    assert!(accent(&window) && !window.marks(0.0).is_empty());
    window.choose_mode(Read, Off);
    let expected = EditCommand::SetAutomationMode {
        target: TrackGain(1),
        mode: Off,
    };
    assert_eq!(edit(window.carry_out()), expected);
    assert!(!accent(&window) && window.marks(0.0).is_empty());
    window.choose_mode(Off, Read);
    window.carry_out();
    window.frame(vec![Event::PointerMoved(Pos2::ZERO)]);
    assert!(accent(&window));
    window.click("Clear");
    let expected = EditCommand::ClearAutomationLane {
        target: TrackGain(1),
    };
    assert_eq!(edit(window.carry_out()), expected);
    assert!(window.shows(HINT) && window.points().is_empty());
}

/// Dots on the fader in the timeline and in the mixer, which both follow the curve while
/// playing and return to the manual value afterwards.
#[test]
fn automated_controls_are_marked_and_follow_the_curve() {
    let mut window = Window::new();
    window.key(Modifiers::NONE, Key::M);
    let mixer = SIZE.y - transport::HEIGHT - 284.0;
    assert!(window.marks(0.0).is_empty());
    for (target, points) in [
        (TrackGain(1), [(0.0, -60.0), (8.0, 0.0)]),
        (MasterGain, [(0.0, -20.0), (8.0, -20.0)]),
    ] {
        for (beat, value) in points {
            let add = EditCommand::AddAutomationPoint {
                target,
                beat,
                value,
            };
            add.apply(&mut window.arrangement).unwrap();
        }
    }
    window.arrangement.tracks[0].set_gain(0.5);
    window.report();
    window.frame(Vec::new());
    assert_eq!(window.marks(0.0).len(), 4);
    assert_eq!(window.marks(mixer).len(), 2);

    let shown = |window: &Window, text: &str| window.places(text).len();
    // The number below the fader in the mixer.
    assert_eq!(shown(&window, "-6.0 dB"), 1);
    window.play_at(4.0, true);
    assert_eq!(shown(&window, "-30.0 dB"), 1);
    // The field in the row of the master, and that in the mixer.
    assert_eq!(shown(&window, "-20.0 dB"), 2);
    window.play_at(8.0, true);
    assert_eq!(shown(&window, "+0.0 dB"), 4);
    window.play_at(4.0, false);
    assert_eq!(shown(&window, "-6.0 dB"), 1);
    assert_eq!(shown(&window, "-20.0 dB"), 0);
    // Nothing of that has changed the value set by hand.
    assert_eq!(window.app.view.arrangement.tracks[0].gain, 0.5);
    assert!(window.commands.try_iter().next().is_none());
}

#[test]
fn every_parameter_can_be_chosen() {
    let mut window = Window::new();
    let plugins = window.scan();
    let arrangement = &mut window.arrangement;
    arrangement.add_bus(1, "Reverb").unwrap();
    arrangement.add_send(1, 1).unwrap();
    arrangement
        .add_effect(StripId::Track(1), plugins[0].clone())
        .unwrap();
    window.report();
    let param = |id, name: &str, max, stepped| ParamInfo {
        id,
        name: name.into(),
        min: 0.0,
        max,
        default: 0.0,
        current: 0.25,
        stepped,
    };
    window
        .events
        .send(AudioEvent::PluginLoaded {
            place: StripId::Track(1).into(),
            descriptor: plugins[0].clone(),
            params: vec![
                param(7, "Drive", 1.0, false),
                param(9, "Amp model", 3.0, true),
            ],
            editor: EditorState::Closed,
            latency: Some(7),
        })
        .unwrap();
    window.frame(Vec::new());
    window.press_a(1);
    let choose = |window: &mut Window, current: &str, next: &str| {
        // The button in front of the lane has the name of the parameter, and an arrow.
        let button = format!("{current} {}", crate::widgets::icon::OPEN);
        window.click(&button);
        window.click(next);
        window.frame(Vec::new());
    };
    choose(&mut window, "Gain", "Send to Reverb");
    let middle = window.find(HINT);
    window.double_click_at(middle);
    let command = edit(window.carry_out());
    let send = AutomationTarget::TrackSendLevel {
        track_id: 1,
        bus_id: 1,
    };
    assert!(
        matches!(command, EditCommand::AddAutomationPoint { target, .. } if target == send),
        "{command:?}"
    );

    choose(&mut window, "Send to Reverb", "Drive");
    assert!(window.shows("0.250") && window.shows("1.000"));
    window.double_click_at(middle);
    let drive = AutomationTarget::param(StripId::Track(1), 7);
    let EditCommand::AddAutomationPoint { target, value, .. } = edit(window.carry_out()) else {
        panic!("no point added");
    };
    assert!(target == drive && (value - 0.5).abs() < 0.02);
    // The plugin has a mark now.
    assert_eq!(window.marks(0.0).len(), 1);

    // Only whole numbers.
    choose(&mut window, "Drive", "Amp model");
    window.double_click_at(middle - vec2(0.0, 5.0));
    let EditCommand::AddAutomationPoint { value, .. } = edit(window.carry_out()) else {
        panic!("no point added");
    };
    assert_eq!(value, 2.0);

    // The window of the plugin leads to the lane as well.
    window.press_a(1);
    window.app.show_plugin_params(StripId::Track(1).into());
    window.frame(Vec::new());
    window.frame(Vec::new());
    let drive_row = window.find("Drive").y;
    let mut buttons = window.places("A").into_iter();
    let button = buttons.find(|pos| (pos.y - drive_row).abs() < 3.0).unwrap();
    window.click_at(button);
    let automation = &window.app.timeline.automation;
    let owner = Some(StripId::Track(1));
    assert!(automation.is_open(owner));
    assert_eq!(automation.target(owner, &window.arrangement), drive);
}

#[test]
fn the_master_and_buses_have_lanes_too() {
    let mut window = Window::new();
    window.press_a(0);
    let middle = window.find(HINT);
    assert!(middle.y < window.find("Track 1").y);
    window.double_click_at(middle);
    let command = edit(window.carry_out());
    assert!(matches!(
        command,
        EditCommand::AddAutomationPoint {
            target: MasterGain,
            ..
        }
    ));
    window.press_a(0);
    assert!(window.points().is_empty());

    // That of a bus is below all tracks. Its button is in the mixer.
    window.arrangement.add_bus(1, "Reverb").unwrap();
    window.report();
    window.key(Modifiers::NONE, Key::M);
    window.key(Modifiers::NONE, Key::B);
    let in_mixer = |window: &Window| {
        let left = window.places("Reverb")[0].x;
        let mut buttons = window.places("A").into_iter();
        buttons
            .find(|pos| pos.y > 520.0 && (left..left + 70.0).contains(&pos.x))
            .unwrap()
    };
    let button = in_mixer(&window);
    window.click_at(button);
    let bus = AutomationTarget::gain(StripId::Bus(1));
    let automation = &window.app.timeline.automation;
    assert!(automation.is_open(bus.strip()));
    // There is hardly any room, so the timeline has to scroll. Without the mixer it does not.
    window.key(Modifiers::NONE, Key::M);
    let middle = window.find(HINT);
    assert!(middle.y > window.find("Track 4").y);
    window.double_click_at(middle);
    let command = edit(window.carry_out());
    assert!(
        matches!(command, EditCommand::AddAutomationPoint { target, .. } if target == bus),
        "{command:?}"
    );
}

fn lane_with(
    target: AutomationTarget,
    mode: AutomationMode,
    points: &[(f64, f64)],
) -> AutomationLane {
    let points = points.iter();
    AutomationLane {
        points: points
            .map(|(beat, value)| AutomationPoint {
                beat: *beat,
                value: *value,
            })
            .collect(),
        mode,
        ..AutomationLane::new(target)
    }
}

/// Every lane has its own mode, also before there is anything in it.
#[test]
fn the_mode_of_a_lane_can_be_chosen() {
    let mut window = Window::new();
    window.press_a(1);
    let target = TrackGain(1);
    let mut current = Read;
    for mode in [Touch, Latch, Write, Off, Read, Touch] {
        window.choose_mode(current, mode);
        let expected = EditCommand::SetAutomationMode { target, mode };
        assert_eq!(edit(window.carry_out()), expected);
        assert_eq!(window.app.view.mode_of(target), mode);
        current = mode;
    }
    // It is still empty, and points do not change the mode.
    let middle = window.find(RECORD_HINT);
    window.double_click_at(middle);
    let command = edit(window.carry_out());
    assert!(matches!(command, EditCommand::AddAutomationPoint { .. }));
    assert_eq!(window.arrangement.lane(target).unwrap().mode, Touch);
    // Clearing it leaves it ready to be written again, and a second time it is gone.
    window.click("Clear");
    let command = edit(window.carry_out());
    assert_eq!(
        command,
        EditCommand::PutAutomationLane {
            lane: lane_with(target, Touch, &[])
        }
    );
    window.click("Clear");
    window.carry_out();
    assert!(window.arrangement.automation.is_empty() && !window.shows("Clear"));
    // All of it can be undone.
    for _ in 0..3 {
        window.key(CTRL, Key::Z);
        window.carry_out();
    }
    let lane = window.arrangement.lane(target).unwrap();
    assert_eq!((lane.mode, lane.points.len()), (Touch, 0));
}

/// The one next to the position is for everything that has no lane yet.
#[test]
fn new_lanes_get_the_mode_that_was_chosen_for_all() {
    let mut window = Window::new();
    // Next to the position, without covering it, and in the smallest window as well.
    for size in [vec2(960.0, 480.0), SIZE] {
        window.size = size;
        window.frame(Vec::new());
        window.frame(Vec::new());
        let place = |window: &Window, text: &str| {
            let mut texts = window.texts.iter();
            texts.find(|(shown, _)| shown == text).unwrap().1
        };
        let label = place(&window, "Automation");
        assert!(place(&window, "00:00.000").right() + 10.0 < label.left());
        assert!(label.right() + 80.0 < size.x && label.center().y > size.y - 40.0);
    }
    window.press_a(1);
    let combo = window.find("Automation") + vec2(70.0, 0.0);
    window.click_at(combo);
    // Every one of them is explained.
    let entries: Vec<&str> = ["Off", "Read", "Touch", "Latch", "Write"]
        .into_iter()
        .filter(|name| window.shows(name))
        .collect();
    assert_eq!(entries.len(), 5);
    window.click("Latch");
    let commands = window.sent_commands();
    assert!(commands.contains(&AudioCommand::SetAutomationMode(Latch)));
    assert_eq!(window.app.view.automation_mode, Latch);
    // It is no part of the project.
    assert!(!window.title.ends_with('*'));
    let latch = format!("Latch {}", crate::widgets::icon::OPEN);
    assert!(window.shows(&latch));
    let middle = window.find(RECORD_HINT);
    window.double_click_at(middle);
    let EditCommand::PutAutomationLane { lane } = edit(window.carry_out()) else {
        panic!("no lane");
    };
    assert_eq!(
        (lane.target, lane.mode, lane.points.len()),
        (TrackGain(1), Latch, 1)
    );
    // An existing one keeps its own.
    let button = window.find(&latch);
    window.choose_mode(Latch, Read);
    window.carry_out();
    assert!(!window.places(&latch).contains(&button));
    assert_eq!(window.app.view.mode_of(TrackGain(1)), Read);
    assert_eq!(window.app.view.mode_of(TrackGain(2)), Latch);
}

/// What is being written is red, and comes from the control thread until the arrangement has it.
#[test]
fn lanes_that_are_written_are_red() {
    let mut window = Window::new();
    let target = TrackGain(1);
    let old = lane_with(target, Touch, &[(0.0, -30.0), (8.0, -30.0)]);
    window.arrangement.automation = vec![old.clone()];
    window.arrangement.tracks[0].set_gain(0.5);
    window.report();
    window.key(Modifiers::NONE, Key::M);
    window.press_a(1);
    window.play_at(4.0, true);
    let shown = |window: &Window, text: &str| window.places(text).len();
    // The curve has the faders.
    assert!(shown(&window, "-30.0 dB") >= 1 && shown(&window, "-6.0 dB") == 0);
    assert_eq!(window.red(), (0, 0));
    assert!(!window.shows("Writing") && window.shows("Clear"));
    let count = window.points().len();
    assert_eq!(count, 2);

    let new = lane_with(
        target,
        Touch,
        &[(0.0, -30.0), (2.0, -30.0), (4.0, -6.0), (4.0, -30.0)],
    );
    window.written(vec![new.clone()]);
    // The fader in the row, and the one in the mixer.
    assert!(shown(&window, "-6.0 dB") >= 1);
    assert_eq!(window.red(), (2, 3), "two controls, and the lane");
    assert!(window.shows("Writing") && !window.shows("Clear"));
    // There are no points to work on.
    assert!(window.points().is_empty());
    let pos = pos2(window.x(6.0), window.find("Writing").y);
    window.double_click_at(pos);
    window.click_with(PointerButton::Secondary, pos);
    assert!(window.commands.try_iter().next().is_none());

    window.arrangement.automation = vec![new];
    window.report();
    window.written(Vec::new());
    assert_eq!(window.red(), (0, 0));
    assert!(window.points().len() == 4 && window.shows("Clear"));
}

/// The fader is the user's as soon as they touch it, even before the control thread says so.
#[test]
fn a_touched_control_does_not_follow_the_curve() {
    for (mode, writes) in [
        (Read, false),
        (Off, false),
        (Touch, true),
        (Latch, true),
        (Write, true),
    ] {
        let mut window = Window::new();
        let target = TrackGain(2);
        window.arrangement.automation = vec![lane_with(target, mode, &[(0.0, -60.0)])];
        window.report();
        window.key(Modifiers::NONE, Key::M);
        window.play_at(4.0, true);
        let row = window.find("Track 2").y;
        let arrows = window.arrows().into_iter();
        let fader = arrows.min_by(|a, b| {
            let distance = |rect: &Rect| (rect.center().y - row).abs();
            distance(a).total_cmp(&distance(b))
        });
        // The only one that is at its lowest value has nothing to fill.
        let from = fader.unwrap().left_center();
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        window.frame(vec![Event::PointerMoved(from)]);
        window.frame(vec![button(from, true)]);
        for step in 1..=4 {
            let pos = from + vec2(10.0 * step as f32, 0.0);
            window.frame(vec![Event::PointerMoved(pos)]);
        }
        window.frame(Vec::new());
        assert_eq!(window.app.view.touched, Some(target));
        assert_eq!(window.red().0 > 0, writes, "{mode:?}");
        let follows = window.app.view.automated_value(target).is_some();
        assert_eq!(follows, mode == Read);
        window.frame(vec![button(from, false)]);
        window.frame(Vec::new());
        assert_eq!(window.red(), (0, 0));
    }
}
