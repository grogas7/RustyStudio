//! Tests of everything about MIDI in the window: clips with notes, the piano roll, arming tracks,
//! recording, and the choice of the input.

use egui::pos2;
use rustystudio_core::arrangement::{AnyClip, SnapGrid, beats_to_samples};
use rustystudio_core::input::InputSource;
use rustystudio_core::instrument::InstrumentKind;
use rustystudio_core::midi::{MidiClip, MidiNote};

use super::automation_tests::edit;
use super::*;

const ROW: f32 = 12.0;

fn note(pitch: u8, start_beat: f64, length_beats: f64) -> MidiNote {
    MidiNote {
        pitch,
        velocity: 100,
        start_beat,
        length_beats,
        channel: 0,
    }
}

impl Window {
    /// A window with a third clip, which has notes and goes from beat 4 to 12 on track 3. Its
    /// notes are open.
    fn with_notes(notes: &[MidiNote]) -> Self {
        let mut window = Self::new();
        window.arrangement.midi_clips.push(MidiClip {
            id: 3,
            track_id: 3,
            start_beat: 4.0,
            length_beats: 8.0,
            name: "Melody".into(),
            notes: notes.to_vec(),
        });
        window.arrangement.tracks[2].instrument = Some(InstrumentKind::Synth);
        window.report();
        window.frame(Vec::new());
        window.double_click("Melody");
        window.carry_out();
        assert_eq!(window.app.piano_roll.clip_id(), Some(3));
        window
    }

    /// Where a pitch and a beat of the arrangement are in the piano roll.
    #[track_caller]
    fn cell(&self, pitch: i32, beat: f32) -> Pos2 {
        let y = self.find("C4").y - (pitch - 60) as f32 * ROW;
        pos2(self.x(beat), y)
    }

    /// The notes of the clip: pitch, start and length.
    fn notes(&self) -> Vec<(u8, f64, f64)> {
        let clip = self.app.view.arrangement.midi_clip(3);
        let notes = clip.map_or(&[][..], |clip| &clip.notes).iter();
        notes
            .map(|n| (n.pitch, n.start_beat, n.length_beats))
            .collect()
    }

    fn selected(&self) -> Vec<usize> {
        self.app.piano_roll.selected()
    }

    fn click_with_keys(&mut self, modifiers: Modifiers, pos: Pos2) {
        self.frame(vec![
            Event::ModifiersChanged(modifiers),
            Event::PointerMoved(pos),
        ]);
        for pressed in [true, false] {
            self.frame(vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers,
            }]);
        }
        self.frame(vec![Event::ModifiersChanged(Modifiers::NONE)]);
        self.time += 1.0;
    }

    /// The round button in the transport bar.
    pub(super) fn record_button(&self) -> Pos2 {
        let transport = SIZE.y - transport::HEIGHT;
        let mut circles = self.circles.iter().map(|(_, center)| *center);
        let button = circles.find(|center| center.y > transport);
        button.expect("a circle in the transport bar")
    }

    fn recording(&mut self, recording: bool) {
        self.telemetry.write(Telemetry {
            sample_rate: 48_000,
            playing: recording,
            recording,
            ..Telemetry::default()
        });
        self.frame(Vec::new());
    }

    /// Chooses MIDI as the source of all tracks.
    fn listen_to_midi(&mut self) {
        for track in &mut self.arrangement.tracks {
            track.input_source = InputSource::Midi;
        }
        self.report();
        self.frame(Vec::new());
    }

    fn armed(&self) -> Vec<bool> {
        let tracks = self.app.view.arrangement.tracks.iter();
        tracks.map(|track| track.armed).collect()
    }
}

#[test]
fn a_new_clip_gets_an_instrument_and_opens() {
    let mut window = Window::new();
    window.click("Track 2");
    window.carry_out();
    // A bit after beat 6, which it snaps to.
    window.telemetry.write(Telemetry {
        sample_rate: 48_000,
        position: beats_to_samples(6.2, 120.0, 48_000),
        ..Telemetry::default()
    });
    window.frame(Vec::new());
    window.click("Insert new MIDI clip");
    let add = |name: &str| EditCommand::AddMidiClip {
        track_id: 2,
        start_beat: 6.0,
        length_beats: 16.0,
        name: name.into(),
    };
    let instrument = MixerEdit::SetInstrument {
        track_id: 2,
        instrument: Some(InstrumentKind::Synth),
    };
    let both = EditCommand::batch(vec![instrument.into(), add("MIDI 1")]);
    assert_eq!(window.carry_out(), [AudioCommand::Edit(both)]);
    let clip = &window.app.view.arrangement.midi_clips[0];
    assert_eq!((clip.id, clip.track_id), (3, 2));
    assert_eq!(window.app.piano_roll.clip_id(), Some(3));
    assert!(window.app.timeline.editor.is_selected(3));
    assert!(window.shows("Double-click to add a note") && window.shows("Synth"));

    // The key does the same. The track has an instrument already.
    window.key(Modifiers::NONE, Key::G);
    assert_eq!(window.carry_out(), [AudioCommand::Edit(add("MIDI 2"))]);
    assert_eq!(window.app.piano_roll.clip_id(), Some(4));
    // Without its clip, the editor closes.
    window.key(CTRL, Key::Z);
    window.carry_out();
    assert!(!window.app.piano_roll.is_open());
    assert!(!window.shows("Double-click to add a note"));
    let instrument = |window: &Window| {
        let track = window.app.view.arrangement.track(2).unwrap();
        track.instrument
    };
    assert_eq!(instrument(&window), Some(InstrumentKind::Synth));
    // The first one has brought its instrument, and takes it away again.
    window.key(CTRL, Key::Z);
    window.carry_out();
    assert_eq!(instrument(&window), None);
    assert!(window.app.view.arrangement.midi_clips.is_empty());
    assert!(!window.app.view.can_undo);
}

#[test]
fn a_double_click_opens_the_piano_roll() {
    let mut window = Window::with_notes(&[note(60, 1.0, 1.0)]);
    let timeline = window.find("Track 4").y;
    let c4 = window.find("C4");
    assert!(c4.y > timeline && c4.y < SIZE.y - transport::HEIGHT);
    // The name is in the clip and in the header.
    assert_eq!(window.places("Melody").len(), 2);
    assert!(window.shows("Snap: 1/4") && !window.shows("+ Bus"));

    // The mixer takes its place, and the other way round.
    window.key(Modifiers::NONE, Key::M);
    window.frame(Vec::new());
    assert!(window.shows("+ Bus") && !window.app.piano_roll.is_open());
    window.double_click("Melody");
    window.frame(Vec::new());
    assert!(!window.shows("+ Bus") && window.app.piano_roll.is_open());
    // The cross at its right end, below that of the tab and the one of the browser.
    let cross = *window.places("×").last().unwrap();
    assert!(cross.y > timeline);
    window.click_at(cross);
    window.frame(Vec::new());
    assert!(!window.app.piano_roll.is_open() && !window.shows("Snap: 1/4"));
    // None of this changes anything.
    window.arrangement.tracks[2].instrument = None;
    window.report();
    window.double_click("Melody");
    assert!(window.shows("Track 3 has no instrument, so it is silent"));
    assert!(!window.app.view.can_undo);
}

#[test]
fn notes_can_be_added_moved_resized_and_deleted() {
    let mut window = Window::with_notes(&[]);
    // In the middle of the cell from beat 6 to 7.
    let pos = window.cell(64, 6.7);
    window.double_click_at(pos);
    let add = EditCommand::AddNote {
        clip_id: 3,
        note: note(64, 2.0, 1.0),
    };
    assert_eq!(edit(window.carry_out()), add);
    assert_eq!(window.notes(), [(64, 2.0, 1.0)]);
    assert_eq!(window.selected(), [0]);

    // Two beats to the right and three rows up. Only the end of it becomes an edit.
    let from = window.cell(64, 6.3);
    window.drag(from, vec2(65.0, -3.0 * ROW));
    let moved = EditCommand::MoveNote {
        clip_id: 3,
        note_index: 0,
        start_beat: 4.0,
        pitch: 67,
    };
    assert_eq!(edit(window.carry_out()), moved);
    assert_eq!(window.notes(), [(67, 4.0, 1.0)]);

    // The right end.
    let end = window.cell(67, 9.0) - vec2(2.5, 0.0);
    window.drag(end, vec2(60.0, 0.0));
    let resized = EditCommand::ResizeNote {
        clip_id: 3,
        note_index: 0,
        length_beats: 3.0,
    };
    assert_eq!(edit(window.carry_out()), resized);

    window.key(Modifiers::NONE, Key::Delete);
    let deleted = EditCommand::DeleteNotes {
        clip_id: 3,
        note_indices: vec![0],
    };
    assert_eq!(edit(window.carry_out()), deleted);
    assert!(window.notes().is_empty());

    // One step each.
    let states = [
        vec![(67, 4.0, 3.0)],
        vec![(67, 4.0, 1.0)],
        vec![(64, 2.0, 1.0)],
        vec![],
    ];
    for state in &states {
        window.key(CTRL, Key::Z);
        assert_eq!(window.carry_out(), [AudioCommand::Undo]);
        assert_eq!(window.notes(), *state);
    }
    let redo = Modifiers {
        shift: true,
        ..CTRL
    };
    for state in states[..3].iter().rev() {
        window.key(redo, Key::Z);
        assert_eq!(window.carry_out(), [AudioCommand::Redo]);
        assert_eq!(window.notes(), *state);
    }
}

#[test]
fn new_notes_follow_the_grid() {
    let mut window = Window::with_notes(&[]);
    window.arrangement.snap.grid = SnapGrid::Eighth;
    window.report();
    window.frame(Vec::new());
    assert!(window.shows("Snap: 1/8"));
    let pos = window.cell(60, 6.7);
    window.double_click_at(pos);
    window.carry_out();
    assert_eq!(window.notes(), [(60, 2.5, 0.5)]);
    window.key(CTRL, Key::Z);
    window.arrangement.snap.enabled = false;
    window.carry_out();
    assert!(window.shows("Snap: off"));
    let pos = window.cell(60, 6.7);
    window.double_click_at(pos);
    window.carry_out();
    assert!((window.notes()[0].1 - 2.7).abs() < 0.03);
    // Nothing happens outside the clip, before it and after it.
    for beat in [2.0, 13.0] {
        let pos = window.cell(60, beat);
        window.double_click_at(pos);
        assert!(window.carry_out().is_empty());
    }
}

#[test]
fn several_notes_are_edited_together() {
    let chord = [note(60, 0.0, 1.0), note(64, 0.0, 1.0), note(67, 2.0, 1.0)];
    let mut window = Window::with_notes(&chord);
    let places = [(60, 4.5), (64, 4.5), (67, 6.5)].map(|(p, b)| window.cell(p, b));
    window.click_at(places[0]);
    assert_eq!(window.selected(), [0]);
    window.click_at(places[1]);
    assert_eq!(window.selected(), [1]);
    window.click_with_keys(CTRL, places[0]);
    window.click_with_keys(Modifiers::SHIFT, places[2]);
    assert_eq!(window.selected(), [0, 1, 2]);
    window.click_with_keys(CTRL, places[1]);
    assert_eq!(window.selected(), [0, 2]);

    // Dragging one of them moves both, as one step.
    window.drag(places[2], vec2(32.0, ROW));
    assert!(matches!(
        edit(window.carry_out()),
        EditCommand::Batch { .. }
    ));
    let moved = [(59, 1.0, 1.0), (64, 0.0, 1.0), (66, 3.0, 1.0)];
    assert_eq!(window.notes(), moved);
    window.key(CTRL, Key::Z);
    window.carry_out();
    assert_eq!(
        window.notes(),
        chord.map(|n| (n.pitch, n.start_beat, n.length_beats))
    );

    // Escape cancels a drag, and then the selection.
    window.click_at(places[0]);
    let press = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    window.frame(vec![Event::PointerMoved(places[0])]);
    window.frame(vec![press(places[0], true)]);
    let to = places[0] + vec2(64.0, 30.0);
    window.frame(vec![Event::PointerMoved(to)]);
    window.frame(Vec::new());
    window.key(Modifiers::NONE, Key::Escape);
    window.frame(vec![press(to, false)]);
    assert!(window.carry_out().is_empty());
    assert_eq!(window.selected(), [0]);
    window.key(Modifiers::NONE, Key::Escape);
    assert!(window.selected().is_empty());
    // A click next to all notes does the same.
    window.key(CTRL, Key::A);
    assert_eq!(window.selected(), [0, 1, 2]);
    let empty = window.cell(62, 10.5);
    window.click_at(empty);
    assert!(window.selected().is_empty());
    assert!(window.carry_out().is_empty());
}

#[test]
fn notes_are_copied_to_the_pointer_or_the_playhead() {
    let mut window = Window::with_notes(&[note(60, 0.0, 1.0), note(64, 1.5, 2.0)]);
    window.key(CTRL, Key::A);
    window.frame(vec![Event::Copy]);
    let pointer = window.cell(70, 9.3);
    window.frame(vec![Event::PointerMoved(pointer)]);
    window.frame(vec![Event::Paste("C4 E4".into())]);
    window.carry_out();
    // With their own pitches, from the line before the pointer on.
    let pasted = [(60, 5.0, 1.0), (64, 6.5, 2.0)];
    assert_eq!(window.notes()[2..], pasted);
    assert_eq!(window.selected(), [2, 3]);
    // One step to undo.
    window.key(CTRL, Key::Z);
    window.carry_out();
    assert_eq!(window.notes().len(), 2);

    // The pointer is somewhere else, so the playhead counts. The second note would begin after
    // the end of the clip.
    window.telemetry.write(Telemetry {
        sample_rate: 48_000,
        position: beats_to_samples(11.0, 120.0, 48_000),
        ..Telemetry::default()
    });
    window.frame(vec![Event::PointerMoved(pos2(5.0, 5.0))]);
    window.frame(vec![Event::Paste("C4 E4".into())]);
    window.carry_out();
    assert_eq!(window.notes()[2..], [(60, 7.0, 1.0)]);
    // Cutting takes them away.
    window.frame(vec![Event::Cut]);
    window.carry_out();
    assert_eq!(window.notes().len(), 2);
}

/// The same keys work on clips or on notes, wherever the user has clicked last.
#[test]
fn the_keys_belong_to_what_was_clicked_last() {
    let mut window = Window::with_notes(&[note(60, 0.0, 1.0)]);
    // The clip is selected as well, but the notes are being edited.
    assert!(window.app.timeline.editor.is_selected(3));
    window.key(CTRL, Key::A);
    assert_eq!(window.selected(), [0]);
    assert!(!window.app.timeline.editor.is_selected(1));
    window.key(Modifiers::NONE, Key::Delete);
    assert!(window.carry_out().len() == 1 && window.notes().is_empty());
    assert_eq!(window.app.view.arrangement.midi_clips.len(), 1);

    window.click("clip1.wav");
    window.carry_out();
    window.key(Modifiers::NONE, Key::Delete);
    let delete = EditCommand::DeleteClips { ids: vec![1] };
    assert_eq!(edit(window.carry_out()), delete);
    assert!(window.app.piano_roll.is_open());
    window.key(CTRL, Key::A);
    assert!(window.app.timeline.editor.is_selected(2));
    // Playing works in both.
    let empty = window.cell(62, 10.5);
    window.click_at(empty);
    window.key(Modifiers::NONE, Key::Space);
    assert_eq!(window.carry_out(), [AudioCommand::Play]);
    // Once the editor is closed, there is only one possibility.
    window.key(Modifiers::NONE, Key::M);
    window.key(Modifiers::NONE, Key::M);
    window.key(CTRL, Key::A);
    window.key(Modifiers::NONE, Key::Delete);
    window.carry_out();
    assert!(window.app.view.arrangement.all_clips().next().is_none());
}

#[test]
fn the_header_changes_velocity_and_name() {
    let mut loud = note(64, 1.0, 1.0);
    loud.velocity = 120;
    let mut window = Window::with_notes(&[note(60, 0.0, 1.0), loud]);
    assert!(window.shows("–"));
    window.key(CTRL, Key::A);
    assert!(window.shows("2 notes") && window.shows("100"));
    // Dragging is one step.
    let field = window.find("100");
    window.drag(field, vec2(20.0, 0.0));
    let EditCommand::SetNotesVelocity {
        note_indices,
        velocity,
        ..
    } = edit(window.carry_out())
    else {
        panic!("no velocity");
    };
    assert_eq!(note_indices, [0, 1]);
    assert!(velocity > 100, "{velocity}");
    window.click(&velocity.to_string());
    window.key(CTRL, Key::A);
    window.type_text("33");
    window.key(Modifiers::NONE, Key::Enter);
    let set = EditCommand::SetNotesVelocity {
        clip_id: 3,
        note_indices: vec![0, 1],
        velocity: 33,
    };
    assert_eq!(edit(window.carry_out()), set);
    let clip = window.app.view.arrangement.midi_clip(3).unwrap();
    assert!(clip.notes.iter().all(|note| note.velocity == 33));

    // The lower one is in the header.
    let name = window.places("Melody")[1];
    window.double_click_at(name);
    window.key(CTRL, Key::A);
    window.type_text("Bass");
    window.key(Modifiers::NONE, Key::Enter);
    let rename = EditCommand::SetClipName {
        clip_id: 3,
        name: "Bass".into(),
    };
    assert_eq!(edit(window.carry_out()), rename);
    assert_eq!(window.places("Bass").len(), 2);
    let name = window.places("Bass")[1];
    window.double_click_at(name);
    window.type_text("x");
    window.key(Modifiers::NONE, Key::Escape);
    assert!(window.carry_out().is_empty() && window.places("Bass").len() == 2);
}

#[test]
fn the_piano_roll_has_the_grid_of_the_timeline() {
    let mut window = Window::with_notes(&[note(60, 0.0, 1.0)]);
    let zoom = |window: &Window| window.app.timeline.scale(egui::Rangef::new(0.0, 100.0));
    let note_left = |window: &Window| {
        let c4 = window.find("C4").y;
        let selected = |(color, rect): &&(Color32, Rect)| {
            let is_note = (rect.height() - (ROW - 1.0)).abs() < 0.1;
            is_purple(*color) && is_note && (rect.center().y - c4).abs() < 1.0
        };
        window
            .fills
            .iter()
            .find(selected)
            .map(|(_, rect)| rect.left())
    };
    window.key(CTRL, Key::A);
    window.frame(Vec::new());
    let left = note_left(&window).expect("a selected note");
    assert!((left - window.x(4.0)).abs() < 1.0, "{left}");
    // Zooming in one of them zooms both.
    let before = zoom(&window).x(1.0);
    window.key(Modifiers::NONE, Key::Plus);
    assert!(zoom(&window).x(1.0) > before);
    window.frame(Vec::new());
    assert!(note_left(&window).unwrap() > left + 10.0);
}

#[test]
fn arming_agrees_in_the_timeline_and_the_mixer() {
    let mut window = Window::new();
    // One for each track, from the top to the bottom.
    let second = window.places("R")[1];
    window.click_at(second);
    let arm = |track_id, armed| AudioCommand::SetTrackArmed { track_id, armed };
    assert_eq!(window.carry_out(), [arm(2, true)]);
    let lit = |window: &Window| {
        let red = window
            .fills
            .iter()
            .filter(|(color, _)| *color == colors().red);
        red.count()
    };
    assert_eq!(lit(&window), 1);
    window.key(Modifiers::NONE, Key::M);
    window.frame(Vec::new());
    // In the strip as well.
    assert_eq!((lit(&window), window.places("R").len()), (2, 8));
    let strips: Vec<Pos2> = window.places("R")[4..].to_vec();
    let leftmost = strips.iter().copied().min_by(|a, b| a.x.total_cmp(&b.x));
    window.click_at(leftmost.unwrap());
    assert_eq!(window.carry_out(), [arm(1, true)]);
    assert_eq!(window.armed(), [true, true, false, false]);
    assert_eq!(lit(&window), 4);
    window.key(Modifiers::NONE, Key::M);

    // Those that are missing, and then all of them.
    window.click("Arm or disarm all inputs");
    assert_eq!(window.carry_out(), [arm(3, true), arm(4, true)]);
    window.key(Modifiers::ALT, Key::R);
    window.carry_out();
    assert_eq!(window.armed(), [false; 4]);
    // Without Alt, the key does nothing.
    window.key(Modifiers::NONE, Key::R);
    assert!(window.carry_out().is_empty());
    // It is not something to undo.
    assert!(!window.app.view.can_undo);
}

#[test]
fn the_mixer_shows_and_changes_the_instrument() {
    let mut window = Window::new();
    window.key(Modifiers::NONE, Key::M);
    window.frame(Vec::new());
    // The chip is right below that of the plugin.
    let notes: Vec<Pos2> = window.places("♪")[4..].to_vec();
    assert_eq!(notes.len(), 4);
    window.click_at(notes[0]);
    window.click("RustyStudio Synth");
    let set = |instrument| AudioCommand::SetTrackInstrument {
        track_id: 1,
        instrument,
    };
    let chosen = window.carry_out();
    assert_eq!(chosen.last(), Some(&set(Some(InstrumentKind::Synth))));
    // In both places.
    assert_eq!(window.places("Synth").len(), 2);
    // From now on, the chip opens the window of the instrument, where it can be changed.
    window.click_at(notes[0]);
    assert!(window.shows("Track 1 — RustyStudio Synth"));
    window.click("RustyStudio Synth");
    window.click("No Instrument");
    assert_eq!(window.carry_out(), [set(None)]);
    assert!(!window.shows("Synth") && !window.shows("Track 1 — RustyStudio Synth"));
}

#[test]
fn the_record_button_says_what_is_missing() {
    const NO_PORTS: &str = "No MIDI input ports found on this system.";
    const NO_INPUT: &str = "No MIDI input selected. Choose a port in Settings > MIDI Devices.";
    const NOTHING_ARMED: &str = "No track is armed with audio or MIDI input. \
        Choose the input next to R, below the name of a track, and click R to arm it.";
    let mut window = Window::new();
    window.listen_to_midi();
    let button = window.record_button();
    let inputs = |window: &mut Window, open: Option<&str>| {
        window
            .events
            .send(AudioEvent::MidiInputsChanged {
                ports: vec!["Keys".into()],
                open: open.map(str::to_owned),
            })
            .unwrap();
        window.frame(Vec::new());
    };
    window.key(Modifiers::ALT, Key::R);
    window.carry_out();
    window.click_at(button);
    assert!(window.carry_out().is_empty() && window.shows(NO_PORTS));
    inputs(&mut window, None);
    window.click_at(button);
    assert!(window.carry_out().is_empty() && window.shows(NO_INPUT));
    assert!(!window.shows(NO_PORTS));
    window.key(Modifiers::ALT, Key::R);
    window.carry_out();
    window.click_at(button);
    assert!(window.carry_out().is_empty() && window.shows(NOTHING_ARMED));
    inputs(&mut window, Some("Keys"));
    window.click_at(button);
    assert!(window.carry_out().is_empty() && window.shows(NOTHING_ARMED));
    // It can be read for a few seconds, does not block anything, and goes away by itself.
    window.time += 3.0;
    window.key(Modifiers::NONE, Key::T);
    assert_eq!(window.carry_out(), [AudioCommand::AddTrack]);
    assert!(window.shows(NOTHING_ARMED));
    window.time += 3.0;
    window.frame(Vec::new());
    window.frame(Vec::new());
    assert!(!window.shows(NOTHING_ARMED));
}

#[test]
fn the_record_button_starts_and_stops() {
    let mut window = Window::new();
    window.listen_to_midi();
    let button = window.record_button();
    window.key(Modifiers::ALT, Key::R);
    window.carry_out();
    let changed = AudioEvent::MidiInputsChanged {
        ports: vec!["Keys".into()],
        open: Some("Keys".into()),
    };
    window.events.send(changed).unwrap();
    window.frame(Vec::new());
    window.click_at(button);
    assert_eq!(window.carry_out(), [AudioCommand::StartRecord]);
    // Nothing is missing.
    assert!(
        !window
            .texts
            .iter()
            .any(|(text, _)| text.starts_with("No ") && text.ends_with('.'))
    );
    let lit = |window: &Window| {
        let transport = SIZE.y - transport::HEIGHT;
        let fills = &window.fills;
        fills
            .iter()
            .any(|(color, rect)| *color == colors().red && rect.top() > transport)
    };
    assert!(!lit(&window));
    window.recording(true);
    assert!(lit(&window));
    // Also if the input is gone in the meantime.
    let gone = AudioEvent::MidiInputsChanged {
        ports: Vec::new(),
        open: None,
    };
    window.events.send(gone).unwrap();
    window.click_at(button);
    assert_eq!(window.carry_out(), [AudioCommand::StopRecord]);
    // The space key pauses, which ends the recording as well.
    window.key(Modifiers::NONE, Key::Space);
    assert_eq!(window.carry_out(), [AudioCommand::Pause]);
    window.recording(false);
    assert!(!lit(&window));
}

#[test]
fn the_button_to_arm_a_track_explains_itself() {
    let mut window = Window::new();
    window.listen_to_midi();
    let button = window.find("R");
    window.frame(vec![Event::PointerMoved(button)]);
    for _ in 0..90 {
        window.frame(Vec::new());
    }
    let mut texts = window.texts.iter().map(|(text, _)| text);
    let hint = texts.find(|text| text.starts_with("Arm track for input recording (source: MIDI)"));
    assert!(hint.expect("a hint").contains("what the MIDI input sends"));
}

/// A recording becomes a clip that is selected, but it does not open by itself.
#[test]
fn a_recorded_clip_appears() {
    let mut window = Window::new();
    let clip: AnyClip = MidiClip {
        id: 9,
        track_id: 4,
        start_beat: 0.0,
        length_beats: 4.0,
        name: "MIDI 1".into(),
        notes: vec![note(60, 0.0, 1.0)],
    }
    .into();
    let add = EditCommand::PutClips { clips: vec![clip] };
    window.history.push(&add, &mut window.arrangement).unwrap();
    window.report();
    window.frame(Vec::new());
    window.frame(Vec::new());
    assert!(window.shows("MIDI 1") && !window.app.piano_roll.is_open());
    assert!(window.app.timeline.editor.is_selected(9));
}

#[test]
fn the_midi_input_is_chosen_in_the_settings() {
    let mut window = Window::new();
    window.click("Settings");
    window.click("MIDI Devices");
    assert!(window.shows("No MIDI input ports found"));
    let report = |window: &mut Window, open: Option<&str>| {
        let changed = AudioEvent::MidiInputsChanged {
            ports: vec!["Keys".into(), "Pads".into()],
            open: open.map(str::to_owned),
        };
        window.events.send(changed).unwrap();
        window.telemetry.write(Telemetry {
            midi_input_active: open.is_some(),
            midi_events_dropped: 7,
            ..Telemetry::default()
        });
        window.frame(Vec::new());
        window.frame(Vec::new());
    };
    report(&mut window, None);
    assert!(window.shows("Closed") && !window.shows("No MIDI input ports found"));
    // Listed below the field as well.
    assert!(window.shows("Keys") && window.shows("Pads"));
    window.click("None");
    window.click("Pads");
    let set = |port: Option<&str>| AudioCommand::SetMidiInputPort {
        port: port.map(str::to_owned),
    };
    assert_eq!(window.carry_out().last(), Some(&set(Some("Pads"))));
    report(&mut window, Some("Pads"));
    assert!(window.shows("Open") && window.shows("Pads") && window.shows("7"));
    window.click("Pads");
    window.click("None");
    assert_eq!(window.carry_out().last(), Some(&set(None)));
}

/// Whatever the size of the window is, nothing breaks.
#[test]
fn small_windows_have_a_piano_roll_too() {
    let mut window = Window::with_notes(&[note(0, 0.0, 1.0), note(127, 3.0, 9.0)]);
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
    window.key(CTRL, Key::A);
    assert_eq!(window.selected(), [0, 1]);
}
