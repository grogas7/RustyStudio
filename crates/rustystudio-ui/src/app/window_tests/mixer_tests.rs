//! Tests of the mixer in the window.

use egui::{MouseWheelSource, MouseWheelUnit, TouchPhase, pos2};
use rustystudio_core::message::{BusLevels, TrackLevels};
use rustystudio_core::mixer::{MAX_BUSES, MAX_TRACKS, Send};

use super::*;

impl Window {
    /// A window with the mixer open.
    fn with_mixer() -> Self {
        let mut window = Self::new();
        window.key(Modifiers::NONE, Key::M);
        assert!(window.app.shell.mixer);
        window
    }

    /// Where the mixer begins.
    fn mixer_top(&self) -> f32 {
        // Its label is only there once, above the buses that can be added.
        self.find("Buses").y - 16.0
    }

    /// The left end of the strip of a track, a bus or the master.
    #[track_caller]
    fn strip(&self, name: &str) -> f32 {
        let top = self.mixer_top();
        let is_name = |(text, rect): &&(String, Rect)| {
            text == name && (top..top + 30.0).contains(&rect.center().y)
        };
        let name_rect = self.texts.iter().find(is_name);
        let (_, rect) = name_rect.unwrap_or_else(|| panic!("no strip for {name}"));
        rect.left() - 6.0
    }

    fn has_strip(&self, name: &str) -> bool {
        let top = self.mixer_top();
        self.places(name)
            .iter()
            .any(|pos| (top..top + 30.0).contains(&pos.y))
    }

    /// Where a text is in a strip.
    #[track_caller]
    fn in_strip(&self, strip: &str, text: &str) -> Pos2 {
        let (left, top) = (self.strip(strip), self.mixer_top());
        let places = self.places(text).into_iter();
        let mut places = places.filter(|p| (left..left + 94.0).contains(&p.x) && p.y > top);
        places
            .next()
            .unwrap_or_else(|| panic!("no {text} in the strip of {strip}"))
    }

    #[track_caller]
    fn click_in_strip(&mut self, strip: &str, text: &str) {
        let pos = self.in_strip(strip, text);
        self.click_at(pos);
    }

    /// The filled parts of the faders and sends in a strip, from the top to the bottom.
    fn faders(&self, strip: &str) -> Vec<Rect> {
        let (left, top) = (self.strip(strip), self.mixer_top());
        let fills = self.fills.iter().filter(|(color, rect)| {
            *color == colors().fader_fill
                && (left..left + 94.0).contains(&rect.center().x)
                && rect.top() > top
        });
        let mut faders: Vec<Rect> = fills.map(|(_, rect)| *rect).collect();
        faders.sort_by(|a, b| a.top().total_cmp(&b.top()));
        faders
    }

    /// The fader of a track or bus, which is below its sends.
    #[track_caller]
    fn fader(&self, strip: &str) -> Rect {
        *self.faders(strip).last().expect("a fader")
    }

    fn add_bus(&mut self) {
        self.click("+ Bus");
        let commands = self.carry_out();
        assert!(matches!(commands[..], [AudioCommand::AddBus { .. }]));
    }
}

#[test]
fn the_mixer_opens_by_key_menu_and_panel() {
    let mut window = Window::new();
    let shows_mixer = |window: &Window| window.shows("+ Bus");
    assert!(!shows_mixer(&window));
    let timeline_tracks = |window: &Window| window.places("Track 1")[0];
    let track = timeline_tracks(&window);
    window.key(Modifiers::NONE, Key::M);
    assert!(shows_mixer(&window));
    // One strip per track, in order, and the master at the right end.
    let lefts = ["Track 1", "Track 2", "Track 3", "Track 4", "Master"].map(|n| window.strip(n));
    assert!(lefts.is_sorted() && lefts[4] > SIZE.x - 120.0);
    // It is right above the transport bar and takes its room from the timeline.
    let top = window.mixer_top();
    let bottom = SIZE.y - transport::HEIGHT;
    assert!((290.0..=315.0).contains(&(bottom - top)), "{top}");
    assert_eq!(timeline_tracks(&window), track);
    let visible = |window: &Window| window.places("clip1.wav").len();
    assert_eq!(visible(&window), 1);

    window.menu("View", "Hide Mixer");
    assert!(!shows_mixer(&window));
    window.menu("View", "Show Mixer");
    assert!(shows_mixer(&window));
    window.click("Show or hide Mixer");
    assert!(!shows_mixer(&window));
    // Only the tab of the edit has a mixer.
    window.key(Modifiers::NONE, Key::M);
    window.click("Settings");
    assert!(!shows_mixer(&window));
    window.key(Modifiers::NONE, Key::M);
    window.click("Edit 1");
    assert!(shows_mixer(&window));
    // None of this is any business of the control thread.
    assert!(window.carry_out().is_empty());
}

#[test]
fn faders_change_the_same_gain_as_the_timeline() {
    let mut window = Window::with_mixer();
    let fader = window.fader("Track 2");
    // It is at 0 dB, so there is room above.
    window.drag(fader.center_top(), vec2(0.0, 30.0));
    let gain = window.app.view.arrangement.tracks[1].gain;
    assert!((0.2..0.9).contains(&gain), "{gain}");
    let commands = dragged(AutomationTarget::TrackGain(2), window.carry_out());
    // One for every step of the pointer, but none while it rests.
    assert!((1..=4).contains(&commands.len()), "{commands:?}");
    let expected = AudioCommand::SetTrackGain { track_id: 2, gain };
    assert_eq!(commands.last(), Some(&expected));
    assert_eq!(window.arrangement.tracks[1].gain, gain);
    assert_eq!(window.arrangement.tracks[0].gain, 1.0);
    // All of it is one step.
    window.key(CTRL, Key::Z);
    window.carry_out();
    assert_eq!(window.app.view.arrangement.tracks[1].gain, 1.0);
    assert!(!window.app.view.can_undo && window.app.view.can_redo);
    window.key(CTRL, Key::Y);
    window.carry_out();
    assert_eq!(window.app.view.arrangement.tracks[1].gain, gain);
    // The fader follows, and the value is below it.
    let moved = window.fader("Track 2");
    assert!((moved.top() - fader.top() - 30.0).abs() < 1.0);
    let db = format!("{:+.1} dB", 20.0 * gain.log10());
    window.in_strip("Track 2", &db);

    // The row of the timeline shows the same.
    let widths = |window: &Window| -> Vec<f32> {
        let mut arrows = window.arrows();
        arrows.sort_by(|a, b| a.top().total_cmp(&b.top()));
        arrows.iter().map(Rect::width).collect()
    };
    // The master, and then the tracks from the top.
    let before = widths(&window);
    assert_eq!(before.len(), 5);
    assert!(before[2] < before[1] && before[1] == before[3]);
    window.arrangement.tracks[1].gain = 2.0;
    window.report();
    window.frame(Vec::new());
    assert!(widths(&window)[2] > before[1]);
    assert!(window.fader("Track 2").top() < fader.top());
    window.in_strip("Track 2", "+6.0 dB");

    // Exact values can be typed.
    window.click_in_strip("Track 2", "+6.0 dB");
    window.key(CTRL, Key::A);
    window.type_text("-20");
    window.key(Modifiers::NONE, Key::Enter);
    let commands = window.carry_out();
    let Some(AudioCommand::SetTrackGain { track_id: 2, gain }) = commands.last() else {
        panic!("{commands:?}");
    };
    assert!((gain - 0.1).abs() < 1e-5);
}

#[test]
fn the_gain_slider_of_a_row_goes_from_left_to_right() {
    let mut window = Window::with_mixer();
    let arrow = |window: &Window| {
        let mut arrows = window.arrows();
        arrows.sort_by(|a, b| a.top().total_cmp(&b.top()));
        arrows[2]
    };
    let start = arrow(&window);
    assert!(start.width() > 2.0 * start.height());
    // At 0 dB, so there is room to the right.
    window.drag(start.right_center(), vec2(20.0, 0.0));
    let commands = dragged(AutomationTarget::TrackGain(2), window.carry_out());
    let Some(AudioCommand::SetTrackGain { track_id: 2, gain }) = commands.last() else {
        panic!("{commands:?}");
    };
    assert!(*gain > 1.2 && arrow(&window).width() > start.width());
    let db = |window: &Window| {
        let gain = window.app.view.arrangement.tracks[1].gain;
        format!("{:+.1} dB", 20.0 * gain.log10())
    };
    // The strip in the mixer has the same value below its fader.
    window.in_strip("Track 2", &db(&window));
    let louder = window.fader("Track 2");

    // Up and down does nothing. To the left end is silence.
    window.drag(start.center(), vec2(-200.0, 0.0));
    window.carry_out();
    assert_eq!(window.app.view.arrangement.tracks[1].gain, 0.0);
    window.drag(start.center(), vec2(0.0, 40.0));
    window.carry_out();
    let gain = window.app.view.arrangement.tracks[1].gain;
    assert!((0.2..0.3).contains(&gain), "{gain}");
    assert!(window.fader("Track 2").top() > louder.top());

    // The value is shown at the pointer.
    window.frame(vec![Event::PointerMoved(start.center())]);
    for _ in 0..90 {
        window.frame(Vec::new());
    }
    let hint = format!("Gain: {}\nDouble-click to reset", db(&window));
    assert!(window.shows(&hint));
    window.double_click_at(start.left_center() + vec2(3.0, 0.0));
    let reset = AudioCommand::SetTrackGain {
        track_id: 2,
        gain: 1.0,
    };
    assert!(window.carry_out().contains(&reset));
    assert_eq!(arrow(&window), start);
}

#[test]
fn rows_have_a_level_for_each_side() {
    let mut window = Window::new();
    let meters = |window: &Window| -> Vec<Rect> {
        let shown = [colors().green, colors().red];
        let fills = window.fills.iter();
        // The button for playing has the same colour, and is much higher.
        let bars = fills.filter(|(color, rect)| shown.contains(color) && rect.height() < 5.0);
        bars.map(|(_, rect)| *rect).collect()
    };
    assert!(meters(&window).is_empty());
    let mut write = |levels| {
        window.telemetry.write(Telemetry {
            sample_rate: 48_000,
            levels: TrackLevels::new([[0.0; 2], levels]),
            ..Telemetry::default()
        });
        window.frame(Vec::new());
        meters(&window)
    };
    let quiet = write([0.5, 0.1]);
    let [left, right] = quiet[..] else {
        panic!("{quiet:?}");
    };
    assert!(left.width() > right.width() && left.bottom() <= right.top());
    let loud = write([0.9, 1.2]);
    assert!(loud[0].width() > left.width() && loud[1].width() > loud[0].width());
    // Below the slider of the track.
    assert!((left.top() - window.find("Track 2").y).abs() < 45.0);
}

#[test]
fn a_fader_that_rests_sends_nothing_and_does_not_jump_back() {
    let mut window = Window::with_mixer();
    window.add_bus();
    let press = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    for strip in ["Track 1", "Bus 1"] {
        let from = window.fader(strip).center_top();
        window.frame(vec![Event::PointerMoved(from)]);
        window.frame(vec![press(from, true)]);
        let to = from + vec2(0.0, 25.0);
        window.frame(vec![Event::PointerMoved(from + vec2(0.0, 12.0))]);
        // The control thread is slow: it only confirms the previous value now.
        let old = window.arrangement.clone();
        window.frame(vec![Event::PointerMoved(to)]);
        window
            .events
            .send(AudioEvent::ArrangementChanged(old))
            .unwrap();
        window.frame(Vec::new());
        assert!(
            (window.fader(strip).top() - to.y).abs() < 1.5,
            "it is where the pointer is"
        );
        window.carry_out();
        for _ in 0..5 {
            window.frame(Vec::new());
        }
        assert!(window.commands.try_iter().next().is_none());
        window.frame(vec![press(to, false)]);
        window.frame(Vec::new());
    }
}

#[test]
fn mute_and_solo_agree_in_the_mixer_and_the_timeline() {
    let mut window = Window::with_mixer();
    let state = |window: &Window| {
        let track = &window.app.view.arrangement.tracks[2];
        (track.mute, track.solo)
    };
    // Both show an accent behind the letter if it is on.
    let lit = |window: &Window| {
        let top = window.mixer_top();
        let on = window.fills.iter().filter(|(color, rect)| {
            *color == colors().accent && rect.width() > 15.0 && rect.height() > 10.0
        });
        let tops: Vec<f32> = on.map(|(_, rect)| rect.top()).collect();
        let in_mixer = tops.iter().filter(|y| **y > top).count();
        (tops.len() - in_mixer, in_mixer)
    };
    assert_eq!(lit(&window), (0, 0));
    window.click_in_strip("Track 3", "M");
    let mute = |mute| AudioCommand::SetTrackMute { track_id: 3, mute };
    assert_eq!(window.carry_out(), [mute(true)]);
    assert_eq!((state(&window), lit(&window)), ((true, false), (1, 1)));

    // The third of those in the timeline, from the top.
    let in_timeline = |window: &Window, letter: &str| window.places(letter)[2];
    let pos = in_timeline(&window, "M");
    window.click_at(pos);
    assert_eq!(window.carry_out(), [mute(false)]);
    assert_eq!((state(&window), lit(&window)), ((false, false), (0, 0)));
    let pos = in_timeline(&window, "S");
    window.click_at(pos);
    let solo = |solo| AudioCommand::SetTrackSolo { track_id: 3, solo };
    assert_eq!(window.carry_out(), [solo(true)]);
    assert_eq!((state(&window), lit(&window)), ((false, true), (1, 1)));
    window.click_in_strip("Track 3", "S");
    assert_eq!(window.carry_out(), [solo(false)]);
    assert_eq!(lit(&window), (0, 0));
}

#[test]
fn buses_get_strips_with_everything_that_tracks_have() {
    let mut window = Window::with_mixer();
    assert!(window.shows("0 of 16") && !window.has_strip("Bus 1"));
    window.add_bus();
    assert!(window.has_strip("Bus 1") && window.shows("1 of 16"));
    assert!(window.strip("Track 4") < window.strip("Bus 1"));
    window.in_strip("Bus 1", "no sends yet");

    let fader = window.fader("Bus 1");
    window.drag(fader.center_top(), vec2(0.0, 40.0));
    let commands = dragged(AutomationTarget::BusGain(1), window.carry_out());
    let Some(AudioCommand::SetBusGain { bus_id: 1, gain_db }) = commands.last() else {
        panic!("{commands:?}");
    };
    assert!((-30.0..-1.0).contains(gain_db), "{gain_db}");
    assert_eq!(window.app.view.arrangement.buses[0].gain_db, *gain_db);
    window.in_strip("Bus 1", &format!("{gain_db:+.1} dB"));

    window.click_in_strip("Bus 1", "M");
    window.click_in_strip("Bus 1", "S");
    let expected = [
        AudioCommand::SetBusMute {
            bus_id: 1,
            mute: true,
        },
        AudioCommand::SetBusSolo {
            bus_id: 1,
            solo: true,
        },
    ];
    assert_eq!(window.carry_out(), expected);
    // The pan is right above the fader. It has nothing to show but a marker.
    let pan = pos2(window.strip("Bus 1") + 80.0, fader_area_top(&window) - 9.0);
    window.click_at(pan);
    let commands = window.carry_out();
    let Some(AudioCommand::SetBusPan { bus_id: 1, pan }) = commands.last() else {
        panic!("{commands:?}");
    };
    assert!((0.5..=1.0).contains(pan));
}

/// All faders begin at the same height, which is the lower end of the pan.
fn fader_area_top(window: &Window) -> f32 {
    let displays = window.fills.iter().filter(|(color, rect)| {
        *color == colors().display && rect.top() > window.mixer_top() && rect.height() > 50.0
    });
    displays
        .map(|(_, rect)| rect.top())
        .fold(f32::INFINITY, f32::min)
}

#[test]
fn sends_can_be_added_changed_and_removed() {
    let mut window = Window::with_mixer();
    // Without any bus, the menu offers to add one.
    window.click_in_strip("Track 2", "+ Send");
    assert!(window.shows("There is no bus yet"));
    window.click("Add Bus");
    window.carry_out();
    window.key(Modifiers::NONE, Key::Escape);
    window.add_bus();
    assert!(window.has_strip("Bus 1") && window.has_strip("Bus 2"));

    let add = |window: &mut Window, bus: &str| {
        window.click_in_strip("Track 2", "+ Send");
        // The entry of the menu is the only one of its size that is not the name of a strip.
        let top = window.mixer_top();
        let strip = window.strip("Track 2");
        let entries = window.places(bus).into_iter();
        let mut entries = entries.filter(|pos| {
            (strip..strip + 110.0).contains(&pos.x) && !(top..top + 30.0).contains(&pos.y)
        });
        // Above the sends that are there already, or below them.
        let entry = entries.next_back().unwrap();
        window.click_at(entry);
    };
    add(&mut window, "Bus 1");
    let expected = AudioCommand::AddSend {
        track_id: 2,
        bus_id: 1,
    };
    assert_eq!(window.carry_out(), [expected]);
    assert_eq!(window.app.view.arrangement.tracks[1].sends, [Send::new(1)]);
    window.in_strip("Track 2", "Bus 1");
    window.in_strip("Bus 1", "from 1 track");
    assert!(window.app.view.arrangement.tracks[0].sends.is_empty());

    // The level.
    let slider = window.faders("Track 2")[0];
    window.drag(slider.right_center(), vec2(-20.0, 0.0));
    let target = AutomationTarget::TrackSendLevel {
        track_id: 2,
        bus_id: 1,
    };
    let commands = dragged(target, window.carry_out());
    let Some(AudioCommand::SetSend {
        track_id: 2,
        bus_id: 1,
        level_db,
        enabled: true,
    }) = commands.last()
    else {
        panic!("{commands:?}");
    };
    assert!((-20.0..-3.0).contains(level_db), "{level_db}");
    let level_db = *level_db;
    // The box in front of it turns it off, and leaves the level.
    let row = window.in_strip("Track 2", "Bus 1").y;
    let left = window.strip("Track 2");
    window.click_at(pos2(left + 10.0, row));
    let expected = AudioCommand::SetSend {
        track_id: 2,
        bus_id: 1,
        level_db,
        enabled: false,
    };
    assert_eq!(window.carry_out(), [expected]);
    // And the cross behind it removes it.
    window.click_at(pos2(left + 84.0, row));
    let expected = AudioCommand::RemoveSend {
        track_id: 2,
        bus_id: 1,
    };
    assert_eq!(window.carry_out(), [expected]);
    assert_eq!(window.arrangement.send_count(), 0);
    window.in_strip("Bus 1", "no sends yet");
}

#[test]
fn buses_can_be_renamed_and_removed() {
    let mut window = Window::with_mixer();
    window.add_bus();
    window.add_bus();
    window.arrangement.add_send(1, 1).unwrap();
    window.report();
    window.frame(Vec::new());

    let name = window.in_strip("Bus 1", "Bus 1");
    let rename = |window: &mut Window, text: &str, key| {
        window.click_at(name);
        window.time -= 1.0;
        window.click_at(name);
        window.key(CTRL, Key::A);
        // These are shortcuts everywhere else.
        window.key(Modifiers::NONE, Key::M);
        window.type_text(text);
        window.key(Modifiers::NONE, key);
    };
    rename(&mut window, "Reverb", Key::Enter);
    let expected = AudioCommand::RenameBus {
        bus_id: 1,
        name: "Reverb".into(),
    };
    // The first click has also selected the bus.
    assert_eq!(window.carry_out().last(), Some(&expected));
    assert!(window.has_strip("Reverb") && !window.has_strip("Bus 1"));
    // The send has the name of the bus, too.
    window.in_strip("Track 1", "Reverb");
    rename(&mut window, "Something else", Key::Escape);
    assert!(window.carry_out().is_empty() && window.has_strip("Reverb"));

    // The cross next to the name.
    let cross = pos2(window.strip("Reverb") + 84.0, name.y);
    window.click_at(cross);
    let remove = AudioCommand::RemoveBus { bus_id: 1 };
    assert_eq!(window.carry_out().first(), Some(&remove));
    assert!(!window.has_strip("Reverb") && window.has_strip("Bus 2"));
    assert_eq!(window.arrangement.send_count(), 0);
    // IDs go on, and names fill up.
    window.add_bus();
    assert!(window.has_strip("Bus 3"));
}

#[test]
fn too_many_buses_and_sends_are_reported() {
    let mut window = Window::with_mixer();
    for _ in 0..MAX_BUSES {
        window.add_bus();
    }
    assert!(!window.shows("Dismiss"));
    window.add_bus();
    assert!(window.shows("there can be at most 16 buses"));
    assert_eq!(window.app.view.arrangement.buses.len(), MAX_BUSES);
    window.click("Dismiss");

    for bus_id in 1..=5 {
        let add = AudioCommand::AddSend {
            track_id: 1,
            bus_id,
        };
        window.app.send(vec![add]);
        window.carry_out();
    }
    assert!(window.shows("a track can have at most 4 sends"));
    let sends = &window.app.view.arrangement.tracks[0].sends;
    assert_eq!(sends.len(), 4);
}

#[test]
fn plugins_can_be_put_on_buses() {
    let mut window = Window::with_mixer();
    window.add_bus();
    let plugins = window.scan();
    window.open_device();
    let selected = window.app.selected_track;
    // A menu with everything that was found, right at the chip.
    let before = window.places("AmpliTube 5").len();
    window.click_in_strip("Bus 1", "None");
    assert_eq!(window.places("AmpliTube 5").len(), before + 1);
    // From now on, the parameters of its plugin are reported.
    let select = |strip| AudioCommand::SelectPlugin {
        place: StripId::into(strip),
    };
    assert_eq!(window.carry_out(), [select(StripId::Bus(1))]);
    assert_eq!(window.app.selected_track, selected);
    window.click_in_strip("Bus 1", "AmpliTube 5");
    let load = AudioCommand::AddEffect {
        strip: StripId::Bus(1),
        plugin: plugins[0].clone(),
    };
    assert_eq!(window.carry_out(), std::slice::from_ref(&load));
    // The browser uses the bus as well while it is selected.
    window.double_click("AmpliTube 5");
    assert_eq!(window.carry_out(), [load]);

    window.load_plugin(StripId::Bus(1), Vec::new(), EditorState::Closed);
    window.click_in_strip("Bus 1", "AmpliTube 5");
    let open = AudioCommand::OpenPluginEditor {
        place: StripId::Bus(1).into(),
    };
    assert_eq!(window.carry_out(), [open]);
    window.click_in_strip("Track 3", "Track 3");
    assert_eq!(window.app.selected_strip(), Some(StripId::Track(3)));
    assert_eq!(window.carry_out(), [select(StripId::Track(3))]);
    window.click_in_strip("Bus 1", "Bus 1");
    assert_eq!(window.app.selected_strip(), Some(StripId::Bus(1)));
    assert_eq!(window.app.selected_track, Some(3));
    window.carry_out();

    // Without the bus, the track is selected again.
    window.app.send(vec![AudioCommand::RemoveBus { bus_id: 1 }]);
    window.carry_out();
    window.frame(Vec::new());
    assert_eq!(window.app.selected_strip(), Some(StripId::Track(3)));
    assert_eq!(window.carry_out(), [select(StripId::Track(3))]);
}

#[test]
fn meters_show_tracks_buses_and_master() {
    let mut window = Window::with_mixer();
    window.add_bus();
    window.telemetry.write(Telemetry {
        sample_rate: 48_000,
        levels: TrackLevels::new([[0.0; 2], [0.5, 0.1]]),
        bus_levels: BusLevels::new([[0.05, 1.5]]),
        master_levels: [0.9, 0.8],
        gain_reduction_db: 6.0,
        ..Telemetry::default()
    });
    window.app.send(vec![AudioCommand::SetLimiter(true)]);
    window.carry_out();
    let meters = |window: &Window, strip: &str| -> Vec<f32> {
        let (left, top) = (window.strip(strip), window.mixer_top());
        let bars = window.fills.iter().filter(|(color, rect)| {
            [colors().green, colors().red].contains(color)
                && (left..left + 94.0).contains(&rect.center().x)
                && rect.top() > top
        });
        bars.map(|(_, rect)| rect.height()).collect()
    };
    assert!(meters(&window, "Track 1").is_empty());
    let track = meters(&window, "Track 2");
    assert!(track.len() == 2 && track[0] > track[1] && track[1] > 0.0);
    let bus = meters(&window, "Bus 1");
    assert!(bus.len() == 2 && bus[0] < bus[1]);
    // Two sides, and what the limiter takes away.
    assert_eq!(meters(&window, "Master").len(), 3);
    window.in_strip("Master", "GR 6.0");
}

#[test]
fn the_master_strip_and_the_master_row_agree() {
    let mut window = Window::with_mixer();
    window.click_in_strip("Master", "LIM");
    assert_eq!(window.carry_out(), [AudioCommand::SetLimiter(true)]);
    // In the row as well.
    assert_eq!(window.places("GR 0.0").len(), 2);
    let fader = window.fader("Master");
    window.drag(fader.center_top(), vec2(0.0, 30.0));
    let gain = window.arrangement.master.gain;
    let commands = dragged(AutomationTarget::MasterGain, window.carry_out());
    assert!(matches!(
        commands.last(),
        Some(AudioCommand::SetMasterGain(_))
    ));
    assert_ne!(window.arrangement.master.gain, gain);
    let db = format!("{:+.1} dB", 20.0 * window.arrangement.master.gain.log10());
    assert_eq!(window.places(&db).len(), 2);
}

#[test]
fn strips_scroll_and_the_master_stays() {
    let mut window = Window::with_mixer();
    while window.arrangement.tracks.len() < MAX_TRACKS {
        let id = window.arrangement.tracks.len() as u64 + 1;
        window.arrangement.add_track(id);
    }
    window.report();
    window.frame(Vec::new());
    window.frame(Vec::new());
    assert!(window.has_strip("Track 5") && !window.has_strip("Track 60"));
    let master = window.strip("Master");
    // The wheel, although it turns up and down.
    let pointer = pos2(window.strip("Track 5") + 40.0, window.mixer_top() + 60.0);
    window.frame(vec![Event::PointerMoved(pointer)]);
    for _ in 0..200 {
        window.frame(vec![Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, -10.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Unknown,
            modifiers: Modifiers::NONE,
        }]);
    }
    assert!(window.has_strip("Track 64") && !window.has_strip("Track 5"));
    assert_eq!(window.strip("Master"), master);
    window.click_in_strip("Track 64", "S");
    let solo = AudioCommand::SetTrackSolo {
        track_id: 64,
        solo: true,
    };
    assert_eq!(window.carry_out(), [solo]);
}

/// Nothing breaks if there is hardly any room. The second one is the smallest window at the
/// largest scale.
#[test]
fn small_windows_have_a_mixer_too() {
    let mut window = Window::with_mixer();
    window.add_bus();
    for size in [
        vec2(960.0, 480.0),
        vec2(640.0, 320.0),
        vec2(300.0, 200.0),
        SIZE,
    ] {
        window.size = size;
        window.frame(Vec::new());
        window.frame(Vec::new());
    }
    window.size = vec2(960.0, 480.0);
    window.frame(Vec::new());
    window.frame(Vec::new());
    window.click_in_strip("Track 1", "M");
    assert_eq!(window.carry_out().len(), 1);
}

/// A double click resets a fader. Its first click has moved it already, but undoing skips that.
#[test]
fn resetting_a_fader_is_one_step() {
    let mut window = Window::with_mixer();
    window.arrangement.tracks[1].set_gain(0.25);
    window.report();
    window.frame(Vec::new());
    let fader = window.fader("Track 2");
    let gain = |window: &Window| window.app.view.arrangement.tracks[1].gain;
    window.double_click_at(fader.center_top() + vec2(0.0, 20.0));
    let commands = window.carry_out();
    let target = AutomationTarget::TrackGain(2);
    let expected = [
        AudioCommand::TouchControl {
            target,
            again: true,
        },
        AudioCommand::SetTrackGain {
            track_id: 2,
            gain: 1.0,
        },
        AudioCommand::ReleaseControl,
    ];
    assert_eq!(commands[1..], expected);
    assert!(matches!(commands[0], AudioCommand::SetTrackGain { .. }));
    assert_eq!(gain(&window), 1.0);
    window.key(CTRL, Key::Z);
    window.carry_out();
    assert_eq!(gain(&window), 0.25);
    assert!(!window.app.view.can_undo);

    // A click alone is a step of its own, without touching anything for longer.
    window.click_at(fader.center_top() + vec2(0.0, 20.0));
    let commands = window.carry_out();
    assert_eq!(commands.len(), 1, "{commands:?}");
}

/// The control may be gone from the screen before the user lets go of it.
#[test]
fn nothing_stays_touched() {
    let mut window = Window::with_mixer();
    let fader = window.fader("Track 2").center_top();
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    window.frame(vec![Event::PointerMoved(fader)]);
    window.frame(vec![button(fader, true)]);
    for step in 1..=3 {
        let pos = fader + vec2(0.0, 10.0 * step as f32);
        window.frame(vec![Event::PointerMoved(pos)]);
    }
    let target = AutomationTarget::TrackGain(2);
    assert_eq!(window.app.view.touched, Some(target));
    window.app.shell.mixer = false;
    window.frame(Vec::new());
    window.frame(Vec::new());
    assert_eq!(window.app.view.touched, Some(target));
    let error = "Something else went wrong";
    window.app.report(error.into());
    window.frame(vec![button(fader, false)]);
    assert_eq!(window.app.view.touched, None);
    let commands = dragged(target, window.carry_out());
    assert!(matches!(
        commands.last(),
        Some(AudioCommand::SetTrackGain { track_id: 2, .. })
    ));
    // Letting go has nothing to do with the error.
    assert!(window.shows(error));
    window.key(CTRL, Key::Z);
    window.carry_out();
    assert_eq!(window.app.view.arrangement.tracks[1].gain, 1.0);
}

/// The buttons above the timeline and the keys do the same, and only if there is something to do.
#[test]
fn undo_and_redo_are_available_when_they_can_do_something() {
    let mut window = Window::with_mixer();
    let add_track = window.find("Add Track");
    let [undo, redo] = [73.0, 109.0].map(|x| add_track + vec2(x, 0.0));
    let shift = Modifiers {
        shift: true,
        ..CTRL
    };
    let gain = |window: &Window| window.app.view.arrangement.tracks[1].gain;
    let available = |window: &Window| (window.app.view.can_undo, window.app.view.can_redo);
    for button in [undo, redo] {
        window.click_at(button);
        assert!(window.carry_out().is_empty());
    }

    let fader = window.fader("Track 2");
    window.drag(fader.center_top(), vec2(0.0, 30.0));
    window.carry_out();
    window.click_in_strip("Track 2", "M");
    window.carry_out();
    let moved = gain(&window);
    assert!(moved < 1.0);
    assert_eq!(available(&window), (true, false));
    window.click_at(redo);
    assert!(window.carry_out().is_empty());

    window.click_at(undo);
    assert_eq!(window.carry_out(), [AudioCommand::Undo]);
    assert_eq!((gain(&window), available(&window)), (moved, (true, true)));
    assert!(!window.app.view.arrangement.tracks[1].mute);
    window.key(CTRL, Key::Z);
    assert_eq!(window.carry_out(), [AudioCommand::Undo]);
    assert_eq!((gain(&window), available(&window)), (1.0, (false, true)));
    window.click_at(undo);
    assert!(window.carry_out().is_empty());

    window.click_at(redo);
    assert_eq!(window.carry_out(), [AudioCommand::Redo]);
    assert_eq!((gain(&window), available(&window)), (moved, (true, true)));
    window.key(shift, Key::Z);
    assert_eq!(window.carry_out(), [AudioCommand::Redo]);
    assert!(window.app.view.arrangement.tracks[1].mute);
    assert_eq!(available(&window), (true, false));
}
