use std::sync::Arc;

use super::*;
use crate::arrangement::{Clip, TimeSelection, Track};
use crate::automation::{AutomationMode, AutomationTarget};
use crate::edit::EditCommand;
use crate::input::InputSource;
use crate::instrument::synth::{CUTOFF, GAIN, Synth, WAVEFORM};
use crate::instrument::{InstrumentKind, SynthParams};
use crate::midi::{MidiClip, MidiNote};
use crate::mixer::{ArrangementSnapshot, ClipSamples, StripId, Transport};
use crate::undo::UndoStack;

/// At this rate and 120 bpm, a beat is 4000 samples.
const RATE: u32 = 8_000;
const BEAT: usize = 4_000;
const FRAMES: usize = 400;

fn note(pitch: u8, start_beat: f64, length_beats: f64) -> MidiNote {
    MidiNote {
        pitch,
        velocity: 127,
        start_beat,
        length_beats,
        channel: 0,
    }
}

fn clip(id: u64, start_beat: f64, length_beats: f64, notes: &[MidiNote]) -> MidiClip {
    MidiClip {
        id,
        track_id: 1,
        start_beat,
        length_beats,
        name: "a".into(),
        notes: notes.to_vec(),
    }
}

/// A track with an instrument, and an empty one.
fn arrangement(clips: Vec<MidiClip>) -> Arrangement {
    let mut arrangement = Arrangement::default();
    arrangement.add_track(1);
    arrangement.add_track(2);
    arrangement.set_instrument(1, Some(InstrumentKind::Synth));
    arrangement.tracks[0].pan = -1.0;
    arrangement.midi_clips = clips;
    arrangement
}

fn events(arrangement: &Arrangement) -> Vec<(usize, u8, bool)> {
    let to_samples = |beat: f64| (beat * BEAT as f64).round() as usize;
    let events = note_events(arrangement, 1, to_samples).into_iter();
    events
        .map(|event| (event.at, event.pitch, event.change != NoteChange::Off))
        .collect()
}

/// What an instrument gets to play, with the frame of the block that it happens at. Uses the
/// real synthesizer, whose voices tell which notes sound.
struct Player {
    snapshot: ArrangementSnapshot,
    transport: Transport,
}

fn synth() -> Box<InstrumentProcessor> {
    InstrumentProcessor::new(&SynthParams::default().into(), RATE).1
}

/// The audio of clips with the source 1.
fn samples() -> ClipSamples {
    ClipSamples::from([(1, Arc::new(vec![0.1; 8 * BEAT]))])
}

impl Player {
    fn new(arrangement: &Arrangement) -> Self {
        let mut snapshot = ArrangementSnapshot::new(arrangement, &samples(), RATE).unwrap();
        for track in arrangement.tracks.iter().filter(|t| t.instrument.is_some()) {
            snapshot.set_instrument(track.id, track.id + 6, Some(synth()), false);
        }
        Self {
            snapshot,
            transport: Transport {
                position: 0,
                playing: true,
                looping: false,
            },
        }
    }

    /// Renders a block of interleaved stereo.
    fn stereo(&mut self, frames: usize) -> Vec<f32> {
        let mut out = vec![0.0; frames * 2];
        self.transport.position = self.snapshot.render(self.transport, &mut out);
        out
    }

    /// Renders a block and returns the left side.
    fn block(&mut self, frames: usize) -> Vec<f32> {
        let out = self.stereo(frames);
        out.chunks(2).map(|frame| frame[0]).collect()
    }

    fn live(&mut self, event: MidiEvent) {
        self.snapshot.play_live(self.transport, event);
    }

    fn synth_on(&self, track_id: u64) -> &Synth {
        let id = StripId::Track(track_id);
        let mut tracks = self.snapshot.tracks.iter();
        let track = tracks.find(|track| track.strip.id == id).unwrap();
        let instrument = track.instrument.as_ref().unwrap();
        instrument.processor.0.as_ref().unwrap().synth()
    }

    fn synth(&self) -> &Synth {
        self.synth_on(1)
    }

    /// The pitches that are held on the first track, from the lowest to the highest.
    fn held(&self) -> Vec<u8> {
        self.synth().held()
    }

    /// Replaces the snapshot, as the audio thread does. The instruments are there already.
    fn swap(&mut self, arrangement: &Arrangement) {
        let mut new = ArrangementSnapshot::new(arrangement, &samples(), RATE).unwrap();
        for track in arrangement.tracks.iter().filter(|t| t.instrument.is_some()) {
            new.set_instrument(track.id, track.id + 6, None, false);
        }
        self.replace(new);
    }

    /// The same, but the instrument of the first track has just been removed.
    fn swap_and_remove(&mut self, arrangement: &Arrangement) {
        let mut new = ArrangementSnapshot::new(arrangement, &samples(), RATE).unwrap();
        new.set_instrument(1, 7, None, true);
        self.replace(new);
    }

    fn replace(&mut self, mut new: ArrangementSnapshot) {
        new.take_over(&mut self.snapshot);
        self.snapshot = new;
    }
}

/// The first frame that is not silent.
fn onset(sound: &[f32]) -> Option<usize> {
    sound.iter().position(|sample| *sample != 0.0)
}

fn peak(sound: &[f32]) -> f32 {
    sound
        .iter()
        .fold(0.0, |peak, sample| peak.max(sample.abs()))
}

#[test]
fn notes_become_events_in_the_order_of_time() {
    let arrangement = arrangement(vec![
        clip(1, 1.0, 4.0, &[note(62, 1.0, 1.0), note(60, 0.0, 1.0)]),
        // Overlaps the first one, begins with a note that is cut off, and ends inside another.
        clip(
            2,
            2.0,
            1.0,
            &[
                note(70, -0.5, 1.0),
                note(71, 0.5, 9.0),
                note(72, 1.0, 1.0),
                note(73, -2.0, 1.0),
            ],
        ),
        MidiClip {
            track_id: 2,
            ..clip(3, 0.0, 1.0, &[note(1, 0.0, 1.0)])
        },
    ]);
    let expected = [
        (4_000, 60, true),
        // The end of a note comes before others that begin at the same time.
        (8_000, 60, false),
        (8_000, 62, true),
        (8_000, 70, true),
        (10_000, 70, false),
        (10_000, 71, true),
        (12_000, 62, false),
        (12_000, 71, false),
    ];
    assert_eq!(events(&arrangement), expected);
}

#[test]
fn even_the_shortest_note_ends_after_it_began() {
    let arrangement = arrangement(vec![clip(1, 0.0, 4.0, &[note(60, 1.0, 1e-9)])]);
    assert_eq!(
        events(&arrangement),
        [(4_000, 60, true), (4_001, 60, false)]
    );
    let mut player = Player::new(&arrangement);
    player.transport.position = 3_900;
    player.block(FRAMES);
    assert!(player.held().is_empty());
    assert_eq!(player.synth().active_voices(), 1);
}

#[test]
fn notes_begin_and_end_at_their_sample() {
    // From sample 1000 to 2100, in blocks of 400.
    let notes = [note(69, 0.25, 0.275)];
    let mut player = Player::new(&arrangement(vec![clip(1, 0.0, 4.0, &notes)]));
    let mut sound = Vec::new();
    let mut held = Vec::new();
    for _ in 0..8 {
        sound.extend(player.block(FRAMES));
        held.push(player.held().len());
    }
    // The first sample of a sine wave is zero.
    assert_eq!(onset(&sound), Some(1_001));
    assert_eq!(held, [0, 0, 1, 1, 1, 0, 0, 0]);
    // It fades out for a tenth of a second.
    assert!(sound[2_890] != 0.0 && peak(&sound[2_901..]) == 0.0);
    assert!(peak(&sound[1_900..2_100]) > 2.0 * peak(&sound[2_600..2_800]));

    // The division into blocks makes no difference.
    for frames in [1, 77, 1_000] {
        let mut player = Player::new(&arrangement(vec![clip(1, 0.0, 4.0, &notes)]));
        let mut other = Vec::new();
        while other.len() < sound.len() {
            other.extend(player.block(frames));
        }
        let same = other.iter().zip(&sound).all(|(a, b)| (a - b).abs() < 1e-4);
        assert!(same, "{frames}");
    }
}

#[test]
fn several_things_can_happen_in_one_block() {
    let step = 0.01;
    let notes: Vec<MidiNote> = (0..10)
        .map(|index| note(60 + index, f64::from(index) * step, step))
        .collect();
    let mut player = Player::new(&arrangement(vec![clip(1, 0.0, 4.0, &notes)]));
    // 40 samples each.
    player.block(340);
    assert_eq!(player.held(), [68]);
    assert_eq!(player.synth().active_voices(), 9);
    player.block(100);
    assert!(player.held().is_empty());
}

/// A note only begins at its start, and nobody has to be there for its end.
#[test]
fn notes_from_before_the_playhead_are_not_heard() {
    let notes = [note(60, 0.0, 2.0), note(64, 1.0, 1.0)];
    let mut player = Player::new(&arrangement(vec![clip(1, 0.0, 4.0, &notes)]));
    player.transport.position = 1;
    assert_eq!(peak(&player.block(FRAMES)), 0.0);
    player.transport.position = BEAT - 10;
    player.block(FRAMES);
    assert_eq!(player.held(), [64]);
    player.transport.position = 2 * BEAT - 10;
    player.block(FRAMES);
    assert!(player.held().is_empty());
}

#[test]
fn stopping_and_seeking_let_go_of_all_notes() {
    let arrangement = arrangement(vec![clip(1, 0.0, 8.0, &[note(60, 0.0, 8.0)])]);
    let start = || {
        let mut player = Player::new(&arrangement);
        player.block(FRAMES);
        player.block(FRAMES);
        assert_eq!(player.held(), [60]);
        player
    };
    let mut player = start();
    player.transport.playing = false;
    let sound = player.block(FRAMES);
    assert!(player.held().is_empty() && peak(&sound) > 0.0);
    // It rings out while nothing plays.
    player.block(FRAMES);
    player.block(FRAMES);
    assert_eq!(peak(&player.block(FRAMES)), 0.0);

    let mut player = start();
    player.transport.position = 3 * BEAT;
    player.block(FRAMES);
    assert!(player.held().is_empty());
    // To the start of the note, where it begins again.
    player.transport.position = 0;
    player.block(FRAMES);
    assert_eq!(player.held(), [60]);
}

#[test]
fn the_loop_lets_go_of_all_notes_where_it_starts_over() {
    let mut arrangement = arrangement(vec![clip(
        1,
        0.0,
        4.0,
        &[note(60, 0.0, 9.0), note(64, 0.45, 9.0)],
    )]);
    let to_beat = |samples: usize| samples as f64 / BEAT as f64;
    // Ends in the middle of a block, and later right at the end of one.
    for end in [2_500, 2_000] {
        arrangement.set_loop_range(Some(TimeSelection {
            start: to_beat(400),
            end: to_beat(end),
        }));
        let mut player = Player::new(&arrangement);
        player.transport.looping = true;
        for _ in 0..5 {
            player.block(FRAMES);
        }
        assert_eq!(player.held(), [60, 64], "{end}");
        player.block(FRAMES);
        player.block(FRAMES);
        // Only the start of the second one is inside the loop.
        assert!(player.held().is_empty(), "{end}");
        while player.transport.position < 1_900 {
            player.block(100);
        }
        assert_eq!(player.held(), [64], "{end}");
    }
}

/// Two tracks with an instrument each, which play a long note from the start on. The first one
/// also has a clip with audio, and sends to a bus.
fn two_tracks() -> Arrangement {
    let mut arrangement = arrangement(vec![
        clip(2, 0.0, 8.0, &[note(60, 0.0, 6.0)]),
        MidiClip {
            track_id: 2,
            ..clip(3, 0.0, 8.0, &[note(67, 0.0, 6.0)])
        },
    ]);
    arrangement.set_instrument(2, Some(InstrumentKind::Synth));
    arrangement.clips.push(audio(1, 4.0));
    arrangement.add_bus(1, "").unwrap();
    arrangement.add_send(1, 1).unwrap();
    arrangement
}

/// A clip with audio on the first track, one beat long.
fn audio(id: u64, start_beat: f64) -> Clip {
    Clip {
        id,
        track_id: 1,
        start_beat,
        length_beats: 1.0,
        source_path: "a.wav".into(),
        source_id: 1,
        source_samples: 8 * BEAT,
        offset_samples: 0,
        sample_rate: RATE,
        peak: Arc::default(),
        missing: false,
    }
}

fn rms(sound: &[f32]) -> f32 {
    (sound.iter().map(|sample| sample * sample).sum::<f32>() / sound.len() as f32).sqrt()
}

fn decibels(ratio: f32) -> f32 {
    20.0 * ratio.log10()
}

/// The first few blocks of an arrangement, until the notes are in their sustain.
fn playing(arrangement: &Arrangement) -> Player {
    let mut player = Player::new(arrangement);
    for _ in 0..4 {
        player.block(FRAMES);
    }
    assert_eq!(player.held(), [60]);
    player
}

/// Moving a fader while a note sounds changes how loud the note is, and nothing else.
#[test]
fn a_gain_change_does_not_cut_a_note() {
    let mut arrangement = arrangement(vec![clip(1, 0.0, 8.0, &[note(60, 0.0, 6.0)])]);
    let mut player = playing(&arrangement);
    let before = rms(&player.block(FRAMES));
    // The same arrangement again.
    player.swap(&arrangement);
    let after = rms(&player.block(FRAMES));
    assert!(decibels(after / before).abs() < 0.5, "{before} {after}");
    arrangement.tracks[0].set_gain(0.5);
    player.swap(&arrangement);
    // Fades to the new gain.
    player.block(FRAMES);
    let after = rms(&player.block(FRAMES));
    assert!(
        decibels(after / (0.5 * before)).abs() < 0.5,
        "{before} {after}"
    );
    // It is still the same note, which has not begun again.
    assert_eq!(player.held(), [60]);
    let synth = player.synth();
    assert_eq!((synth.count(), synth.active_voices()), (1, 1));
}

/// None of this has to do with what the instruments play. Whatever cannot be heard on its own
/// does not change a single sample.
#[test]
fn parameter_changes_leave_notes_alone() {
    type Change = fn(&mut Arrangement);
    let point = |target, value| EditCommand::AddAutomationPoint {
        target,
        beat: 0.0,
        value,
    };
    let silent: [(&str, Change); 11] = [
        ("nothing", |_| {}),
        ("gain of an empty track", |a| a.tracks[2].set_gain(0.1)),
        ("mute of an empty track", |a| a.tracks[2].mute = true),
        ("arming another track", |a| a.tracks[2].armed = true),
        ("source of another track", |a| {
            a.tracks[2].input_source = InputSource::Audio
        }),
        ("monitor of a track with notes", |a| {
            a.tracks[0].monitor = true
        }),
        ("new bus", |a| a.add_bus(2, "").unwrap()),
        ("pan of a silent bus", |a| a.buses[1].set_pan(1.0)),
        ("name of a bus", |a| a.buses[0].set_name("Hall")),
        ("loop range", |a| {
            let range = TimeSelection {
                start: 1.0,
                end: 2.0,
            };
            a.set_loop_range(Some(range));
        }),
        ("removed bus", |a| {
            a.remove_bus(2);
        }),
    ];
    let mut arrangement = two_tracks();
    arrangement.add_track(3);
    let mut reference = playing(&arrangement);
    let mut player = playing(&arrangement);
    for (name, change) in silent {
        change(&mut arrangement);
        player.swap(&arrangement);
        assert_eq!(player.stereo(FRAMES), reference.stereo(FRAMES), "{name}");
    }

    let audible: [(&str, Change); 9] = [
        ("gain", |a| a.tracks[0].set_gain(0.7)),
        ("pan", |a| a.tracks[0].set_pan(0.3)),
        ("send level", |a| a.set_send(1, 1, -6.0, true)),
        ("send off", |a| a.set_send(1, 1, -6.0, false)),
        ("bus gain", |a| a.buses[0].set_gain_db(-3.0)),
        ("bus mute", |a| a.buses[0].mute = true),
        ("master gain", |a| a.master.set_gain(0.8)),
        ("mute", |a| a.tracks[0].mute = true),
        ("solo of the other", |a| a.tracks[1].solo = true),
    ];
    for (name, change) in audible {
        change(&mut arrangement);
        player.swap(&arrangement);
        player.block(FRAMES);
        reference.block(FRAMES);
        for (track_id, pitch) in [(1, 60), (2, 67)] {
            let synth = player.synth_on(track_id);
            assert_eq!((synth.held(), synth.count()), (vec![pitch], 1), "{name}");
        }
    }
    let param = |param_id| AutomationTarget::InstrumentParam {
        track_id: 1,
        param_id,
    };
    let (cutoff, waveform) = (param(CUTOFF), param(WAVEFORM));
    for edit in [
        point(AutomationTarget::TrackGain(1), -3.0),
        point(AutomationTarget::MasterGain, -3.0),
        EditCommand::ClearAutomationLane {
            target: AutomationTarget::TrackGain(1),
        },
        point(cutoff, 500.0),
        point(waveform, 2.0),
        EditCommand::SetAutomationMode {
            target: waveform,
            mode: AutomationMode::Off,
        },
        EditCommand::ClearAutomationLane { target: cutoff },
    ] {
        edit.apply(&mut arrangement).unwrap();
        player.swap(&arrangement);
        player.block(FRAMES);
        reference.block(FRAMES);
        assert_eq!((player.held(), player.synth().count()), (vec![60], 1));
    }

    // Everything back to normal: exactly the sound of the player that has seen none of it.
    arrangement = two_tracks();
    player.swap(&arrangement);
    player.block(FRAMES);
    reference.block(FRAMES);
    let (sound, expected) = (player.stereo(FRAMES), reference.stereo(FRAMES));
    let mut pairs = sound.iter().zip(&expected);
    assert!(peak(&expected) > 0.1 && pairs.all(|(a, b)| (a - b).abs() < 1e-6));
}

/// Editing the clips of a track ends its notes, but not those of the others.
#[test]
fn clip_edits_let_go_of_the_notes_of_their_track() {
    let note = |pitch, start_beat| MidiNote {
        velocity: 50,
        ..self::note(pitch, start_beat, 1.0)
    };
    let edits = [
        EditCommand::AddNote {
            clip_id: 2,
            note: note(72, 7.0),
        },
        EditCommand::MoveNote {
            clip_id: 2,
            note_index: 0,
            start_beat: 1.0,
            pitch: 60,
        },
        EditCommand::ResizeNote {
            clip_id: 2,
            note_index: 0,
            length_beats: 2.0,
        },
        EditCommand::SetNotesVelocity {
            clip_id: 2,
            note_indices: vec![0],
            velocity: 1,
        },
        EditCommand::DeleteNotes {
            clip_id: 2,
            note_indices: vec![0],
        },
        EditCommand::MoveClip {
            clip_id: 2,
            track_id: 1,
            start_beat: 1.0,
        },
        EditCommand::TrimClipRight {
            clip_id: 2,
            new_length_beats: 7.5,
        },
        EditCommand::SplitClip {
            clip_id: 2,
            at_beat: 7.0,
        },
        EditCommand::DeleteClips { ids: vec![2] },
        EditCommand::DuplicateClips { ids: vec![2] },
        // Without any notes.
        EditCommand::AddMidiClip {
            track_id: 1,
            start_beat: 9.0,
            length_beats: 1.0,
            name: String::new(),
        },
        // Clips with audio count as well.
        EditCommand::PutClips {
            clips: vec![audio(9, 2.0).into()],
        },
        EditCommand::TrimClipLeft {
            clip_id: 1,
            new_start_beat: 4.5,
        },
        EditCommand::DeleteClips { ids: vec![1] },
    ];
    for edit in edits {
        let mut arrangement = two_tracks();
        // The other track can be heard alone, to compare it.
        arrangement.tracks[0].mute = true;
        let mut history = UndoStack::default();
        let mut reference = playing(&arrangement);
        let mut player = playing(&arrangement);
        history.push(&edit, &mut arrangement).unwrap();
        player.swap(&arrangement);
        assert!(player.held().is_empty(), "{edit:?}");
        assert_eq!(player.synth_on(2).held(), [67], "{edit:?}");
        assert_eq!(player.stereo(FRAMES), reference.stereo(FRAMES), "{edit:?}");

        // The same when it is undone. The note is played by hand, as its start is over.
        arrangement.tracks[0].armed = true;
        player.swap(&arrangement);
        player.live(MidiEvent::note_on(0, 40, 100));
        history.undo(&mut arrangement).unwrap();
        player.swap(&arrangement);
        assert!(player.held().is_empty(), "undoing {edit:?}");
        assert_eq!(player.stereo(FRAMES), reference.stereo(FRAMES), "{edit:?}");
        assert_eq!(player.synth_on(2).count(), 1);
    }
}

#[test]
fn some_edits_affect_several_tracks() {
    let start = two_tracks();
    // From one track to the other.
    let to_other = EditCommand::MoveClip {
        clip_id: 2,
        track_id: 2,
        start_beat: 0.0,
    };
    // Everything is somewhere else.
    for edit in [to_other, EditCommand::SetBpm { bpm: 100.0 }] {
        let mut arrangement = start.clone();
        let mut player = playing(&arrangement);
        edit.apply(&mut arrangement).unwrap();
        player.swap(&arrangement);
        for track_id in [1, 2] {
            assert!(player.synth_on(track_id).held().is_empty(), "{edit:?}");
        }
    }
    // A track that is gone is no reason for the others to stop, and neither is a new one.
    let mut arrangement = start.clone();
    let mut player = playing(&arrangement);
    arrangement.remove_track(1);
    arrangement.add_track(3);
    player.swap(&arrangement);
    assert_eq!(player.synth_on(2).held(), [67]);
}

/// An instrument that is removed fades out within a block, and comes back for its owner.
#[test]
fn a_removed_instrument_fades_out() {
    let mut arrangement = arrangement(vec![clip(1, 0.0, 8.0, &[note(60, 0.0, 8.0)])]);
    let mut player = Player::new(&arrangement);
    let mut sound = player.block(FRAMES);
    sound.extend(player.block(FRAMES));
    arrangement.tracks[0].instrument = None;
    player.swap_and_remove(&arrangement);
    let last = player.block(FRAMES);
    assert!(peak(&last[..100]) > 0.1 && peak(&last[FRAMES - 5..]) < 0.01);
    sound.extend(last);
    let steps = sound.windows(2).map(|pair| (pair[1] - pair[0]).abs());
    let steepest = 0.25 * std::f32::consts::TAU * 262.0 / RATE as f32;
    assert!(steps.fold(0.0, f32::max) < 1.05 * steepest);

    let mut new = ArrangementSnapshot::new(&arrangement, &ClipSamples::new(), RATE).unwrap();
    new.take_over(&mut player.snapshot);
    assert!(new.take_instruments().is_empty());
    let returned = player.snapshot.take_instruments();
    assert_eq!(returned.len(), 1);
    assert_eq!(returned[0].0, 7);
    assert!(returned[0].1.is_silent());
}

#[test]
fn live_notes_go_to_armed_tracks() {
    let mut arrangement = arrangement(Vec::new());
    let mut player = Player::new(&arrangement);
    let on = MidiEvent::note_on(0, 60, 100);
    player.live(on);
    assert!(player.held().is_empty());
    arrangement.tracks[0].armed = true;
    player.swap(&arrangement);
    for playing in [false, true] {
        player.transport.playing = playing;
        player.live(on);
        assert_eq!(player.held(), [60]);
        assert!(peak(&player.block(FRAMES)) > 0.0);
        assert_eq!(player.held(), [60]);
        player.live(MidiEvent::note_off(0, 60));
        assert!(player.held().is_empty());
        player.block(FRAMES);
    }

    // Notes that arrive together with a jump are not lost.
    player.live(on);
    player.transport.position = 9 * BEAT;
    player.live(MidiEvent::note_on(0, 64, 100));
    player.block(FRAMES);
    assert_eq!(player.held(), [64]);
}

/// Nobody would tell the instrument when a key is let go of. The notes of clips have nothing to do with
/// that.
#[test]
fn a_track_that_does_not_get_midi_any_more_lets_go_of_the_keys() {
    let disarm: fn(&mut Track) = |track| track.armed = false;
    let choose_audio: fn(&mut Track) = |track| track.input_source = InputSource::Audio;
    for change in [disarm, choose_audio] {
        let mut arrangement = two_tracks();
        for track in &mut arrangement.tracks {
            track.armed = true;
        }
        let mut player = playing(&arrangement);
        player.live(MidiEvent::note_on(0, 40, 100));
        player.live(MidiEvent::note_on(0, 50, 100));
        player.live(MidiEvent::note_off(0, 50));
        // The keys are remembered from one snapshot to the next.
        player.swap(&arrangement);
        change(&mut arrangement.tracks[1]);
        player.swap(&arrangement);
        assert_eq!(player.held(), [40, 60]);
        assert_eq!(player.synth_on(2).held(), [67]);
        player.live(MidiEvent::note_off(0, 40));
        assert_eq!(player.held(), [60]);
        assert_eq!(player.synth_on(2).count(), 3);
    }
}

/// Like clips with audio, so that everything is as it would have been when the track can be heard
/// again.
#[test]
fn muted_tracks_play_on_in_silence() {
    let notes = [note(60, 0.0, 0.3), note(64, 0.2, 8.0), note(67, 0.5, 8.0)];
    let mut arrangement = arrangement(vec![clip(1, 0.0, 8.0, &notes)]);
    arrangement.tracks[0].armed = true;
    let mut reference = Player::new(&arrangement);
    let mut player = Player::new(&arrangement);
    for player in [&mut reference, &mut player] {
        player.live(MidiEvent::note_on(0, 40, 100));
        player.block(FRAMES);
    }
    for mute in [true, false] {
        // Either way, the first track is silent.
        arrangement.tracks[0].mute = mute;
        arrangement.tracks[1].solo = !mute;
        player.swap(&arrangement);
        // Fades out, and then there is nothing left.
        let sound = player.block(FRAMES);
        assert_eq!(peak(&sound) > 0.0, mute);
        assert_eq!(peak(&player.block(FRAMES)), 0.0);
        reference.block(2 * FRAMES);
    }
    // A key that is let go of in the meantime does not get stuck.
    for player in [&mut reference, &mut player] {
        player.live(MidiEvent::note_off(0, 40));
    }
    arrangement.tracks[1].solo = false;
    player.swap(&arrangement);
    for _ in 0..3 {
        player.block(FRAMES);
        reference.block(FRAMES);
    }
    assert_eq!(player.held(), [64, 67]);
    let (sound, expected) = (player.block(FRAMES), reference.block(FRAMES));
    let mut pairs = sound.iter().zip(&expected);
    assert!(peak(&expected) > 0.1 && pairs.all(|(a, b)| (a - b).abs() < 1e-5));
}

/// The sound of the instrument goes through the plugin, the fader and the sends, together with
/// the clips that have audio.
#[test]
fn instruments_are_mixed_like_clips() {
    use crate::plugin::test_plugin::{self, GAIN_ID};
    let mut arrangement = arrangement(vec![clip(1, 0.0, 8.0, &[note(60, 0.0, 8.0)])]);
    let sound = |arrangement: &Arrangement, plugin: Option<_>| {
        let mut samples = ClipSamples::new();
        samples.insert(1, Arc::new(vec![0.5; BEAT]));
        let mut snapshot = ArrangementSnapshot::new(arrangement, &samples, RATE).unwrap();
        snapshot.set_instrument(1, 7, Some(synth()), false);
        if let Some(plugin) = plugin {
            snapshot.set_plugin(StripId::Track(1), 1, Some(plugin));
        }
        let transport = Transport {
            position: 0,
            playing: true,
            looping: false,
        };
        let mut out = vec![0.0; FRAMES * 2];
        snapshot.render(transport, &mut out);
        (out, snapshot)
    };
    let (alone, _) = sound(&arrangement, None);
    assert!(peak(&alone) > 0.1);
    arrangement.clips.push(Clip {
        id: 2,
        track_id: 1,
        start_beat: 0.0,
        length_beats: 1.0,
        source_path: "a.wav".into(),
        source_id: 1,
        source_samples: BEAT,
        offset_samples: 0,
        sample_rate: RATE,
        peak: Arc::default(),
        missing: false,
    });
    let (both, _) = sound(&arrangement, None);
    let near = |a: f32, b: f32| (a - b).abs() < 1e-5;
    // Panned to the left.
    let pairs = || alone.chunks(2).zip(both.chunks(2));
    assert!(pairs().all(|(a, b)| near(a[0] + 0.5, b[0]) && b[1].abs() < 1e-6));

    let (mut slot, plugin) = test_plugin::slot::<2>(RATE, MAX_BLOCK_FRAMES);
    slot.set_param(GAIN_ID, 0.5).unwrap();
    arrangement.add_bus(1, "").unwrap();
    arrangement.add_send(1, 1).unwrap();
    let (all, mut snapshot) = sound(&arrangement, Some(plugin));
    // Halved by the plugin, and doubled by the send.
    let first = (all[2 * (FRAMES - 1)], both[2 * (FRAMES - 1)]);
    assert!(near(first.0, first.1), "{first:?}");
    snapshot.stop_plugins();
    slot.close(snapshot.take_plugins().remove(0).1);
}

/// The curve of a parameter is followed within each block, and only while playing.
#[test]
fn the_parameters_of_an_instrument_can_be_automated() {
    let target = AutomationTarget::InstrumentParam {
        track_id: 1,
        param_id: GAIN,
    };
    let mut arrangement = arrangement(vec![clip(1, 0.0, 8.0, &[note(60, 0.0, 8.0)])]);
    // Rises from beat 1 to beat 3.
    for (beat, value) in [(1.0, 0.2), (3.0, 1.0)] {
        let add = EditCommand::AddAutomationPoint {
            target,
            beat,
            value,
        };
        add.apply(&mut arrangement).unwrap();
    }
    let mut player = Player::new(&arrangement);
    let level = |player: &mut Player, beat: usize| {
        while player.transport.position < beat * BEAT {
            player.block(FRAMES);
        }
        // Compared to a note at the default gain, after its decay.
        peak(&player.block(FRAMES)) / (0.25 * 0.7) * 0.8
    };
    // At the end of the block, which is a tenth of a beat long.
    for (beat, expected) in [(1, 0.24), (2, 0.64), (3, 1.0), (4, 1.0)] {
        let level = level(&mut player, beat);
        assert!((level - expected).abs() < 0.02, "beat {beat}: {level}");
    }
    assert_eq!((player.held(), player.synth().count()), (vec![60], 1));

    // The value that the user has set returns with the end of the lane, and the note goes on.
    let off = EditCommand::SetAutomationMode {
        target,
        mode: AutomationMode::Off,
    };
    off.apply(&mut arrangement).unwrap();
    player.swap(&arrangement);
    let level = level(&mut player, 5);
    assert!((level - 0.8).abs() < 0.02, "{level}");
    assert_eq!((player.held(), player.synth().count()), (vec![60], 1));
}
