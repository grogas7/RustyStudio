use super::*;
use crate::arrangement::{TimeSelection, samples_to_beats};
use crate::automation::{AutomationMode, AutomationTarget};
use crate::edit::EditCommand;
use crate::master::LIMITER_CEILING;
use crate::undo::UndoStack;

/// At this rate and 120 bpm, a beat is 4 samples.
const RATE: u32 = 8;
const CENTRE: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// An arrangement with a track per entry of `tracks`, each with clips that are given as
/// their start in beats and their samples.
fn arrangement(tracks: &[&[(f64, &[f32])]]) -> (Arrangement, ClipSamples) {
    let mut arrangement = Arrangement::default();
    let mut samples = ClipSamples::new();
    for (track_id, clips) in (1..).zip(tracks) {
        arrangement.add_track(track_id);
        for (start_beat, audio) in *clips {
            let id = samples.len() as u64 + 1;
            arrangement.clips.push(Clip {
                id,
                track_id,
                start_beat: *start_beat,
                length_beats: audio.len() as f64 / 4.0,
                source_path: format!("{id}.wav").into(),
                source_id: id,
                source_samples: audio.len(),
                offset_samples: 0,
                sample_rate: RATE,
                peak: Arc::default(),
                missing: false,
            });
            samples.insert(id, Arc::new(audio.to_vec()));
        }
    }
    (arrangement, samples)
}

fn snapshot((arrangement, samples): &(Arrangement, ClipSamples)) -> ArrangementSnapshot {
    ArrangementSnapshot::new(arrangement, samples, RATE).unwrap()
}

/// Renders `N` frames of the left side, divided by the pan's centre gain.
fn left<const N: usize>(
    snapshot: &mut ArrangementSnapshot,
    position: usize,
    looping: bool,
) -> ([f32; N], usize) {
    let transport = Transport {
        position,
        playing: true,
        looping,
    };
    let mut master = vec![9.0; N * 2];
    let position = snapshot.render(transport, &mut master);
    let mut out = [0.0; N];
    for (out, sides) in out.iter_mut().zip(master.chunks(2)) {
        *out = (sides[0] / CENTRE * 1000.0).round() / 1000.0;
    }
    (out, position)
}

#[test]
fn overlaps_are_what_both_have_in_common() {
    let found = |start, frames, start2, frames2| {
        overlap(start, frames, start2, frames2).map(|o| (o.in_first, o.in_second, o.frames))
    };
    // The clip begins inside the block, ends inside it, covers it, or lies within it.
    assert_eq!(found(10, 100, 0, 16), Some((0, 10, 6)));
    assert_eq!(found(10, 100, 100, 16), Some((90, 0, 10)));
    assert_eq!(found(10, 100, 50, 16), Some((40, 0, 16)));
    assert_eq!(found(10, 4, 8, 16), Some((0, 2, 4)));
    // They only touch, or are far apart.
    assert_eq!(found(16, 4, 0, 16), None);
    assert_eq!(found(0, 16, 16, 4), None);
    assert_eq!(found(0, 0, 0, 16), None);
    assert_eq!(found(usize::MAX - 1, 9, 0, 16), None);
}

#[test]
fn segments_jump_back_at_the_end_of_the_loop() {
    let segments = |position, frames, loop_range| -> Vec<_> {
        Segments {
            position,
            offset: 0,
            remaining: frames,
            loop_range,
        }
        .map(|s| (s.start, s.offset, s.frames))
        .collect()
    };
    assert_eq!(segments(5, 10, None), [(5, 0, 10)]);
    assert_eq!(
        segments(6, 10, Some((4, 8))),
        [(6, 0, 2), (4, 2, 4), (4, 6, 4)]
    );
    // Before the loop, playback runs into it. After it, it starts over.
    assert_eq!(segments(0, 6, Some((4, 8))), [(0, 0, 6)]);
    assert_eq!(segments(20, 2, Some((4, 8))), [(4, 0, 2)]);
    assert!(segments(0, 0, Some((4, 8))).is_empty());
}

#[test]
fn places_clips_and_adds_up_those_that_overlap() {
    let input = arrangement(&[
        &[(0.5, &[0.1, 0.2, 0.3]), (1.0, &[0.5, 0.5])],
        &[(0.0, &[0.01])],
    ]);
    let mut snapshot = snapshot(&input);
    let expected = [0.01, 0.0, 0.1, 0.2, 0.8, 0.5, 0.0, 0.0];
    assert_eq!(left(&mut snapshot, 0, false), (expected, 8));
    // Starting in the middle of a clip.
    assert_eq!(left(&mut snapshot, 3, false), ([0.2, 0.8], 5));
    // Playback goes on after the last clip.
    assert_eq!(left(&mut snapshot, 100, false), ([0.0; 4], 104));
}

#[test]
fn clips_can_start_inside_their_file() {
    let mut input = arrangement(&[&[(0.0, &[0.1, 0.2, 0.3, 0.4])]]);
    input.0.clips[0].offset_samples = 1;
    input.0.clips[0].length_beats = 0.5;
    assert_eq!(left(&mut snapshot(&input), 0, false).0, [0.2, 0.3, 0.0]);
    // Longer than what is left of the file.
    input.0.clips[0].length_beats = 100.0;
    let expected = [0.2, 0.3, 0.4, 0.0];
    assert_eq!(left(&mut snapshot(&input), 0, false).0, expected);
    input.0.clips[0].offset_samples = 99;
    assert_eq!(left(&mut snapshot(&input), 0, false).0, [0.0; 2]);
}

/// Whatever the tempo is, the halves of a clip sound the same as the whole.
#[test]
fn split_clips_play_without_a_gap() {
    let audio: [f32; 40] = std::array::from_fn(|index| (index + 1) as f32 / 100.0);
    for bpm in [93.7, 111.1, 120.0, 173.9] {
        let mut input = arrangement(&[&[(0.0, &audio)]]);
        input.0.bpm = bpm;
        input.0.clips[0].start_beat = 0.3;
        input.0.clips[0].length_beats = samples_to_beats(audio.len(), bpm, RATE);
        let whole = left::<48>(&mut snapshot(&input), 0, false);
        for at_beat in [2.2, 1.1, 3.9] {
            let inside = |c: &&Clip| (c.start_beat..c.end_beat()).contains(&at_beat);
            let clip_id = input.0.clips.iter().find(inside).unwrap().id;
            let split = EditCommand::SplitClip { clip_id, at_beat };
            split.apply(&mut input.0).unwrap();
        }
        assert_eq!(input.0.clips.len(), 4);
        assert_eq!(left::<48>(&mut snapshot(&input), 0, false), whole);
    }
}

/// Every edit is heard as soon as a new snapshot is built from the arrangement.
#[test]
fn snapshots_reflect_edits() {
    let mut input = arrangement(&[&[(0.0, &[0.1, 0.2, 0.3, 0.4])], &[]]);
    let mut history = UndoStack::default();
    input.0.tracks[1].pan = -1.0;
    let beat = |samples: u32| f64::from(samples) / 4.0;
    // The second track is panned to the left, which makes it louder there.
    let loud = |samples: [f32; 8]| samples.map(|s| (s / CENTRE * 1000.0).round() / 1000.0);
    let original = [0.1, 0.2, 0.3, 0.4, 0.0, 0.0, 0.0, 0.0];
    let steps = [
        (
            EditCommand::TrimClipLeft {
                clip_id: 1,
                new_start_beat: beat(1),
            },
            [0.0, 0.2, 0.3, 0.4, 0.0, 0.0, 0.0, 0.0],
        ),
        (
            EditCommand::TrimClipRight {
                clip_id: 1,
                new_length_beats: beat(2),
            },
            [0.0, 0.2, 0.3, 0.0, 0.0, 0.0, 0.0, 0.0],
        ),
        (
            EditCommand::SplitClip {
                clip_id: 1,
                at_beat: beat(2),
            },
            [0.0, 0.2, 0.3, 0.0, 0.0, 0.0, 0.0, 0.0],
        ),
        (
            EditCommand::MoveClip {
                clip_id: 2,
                track_id: 1,
                start_beat: beat(5),
            },
            [0.0, 0.2, 0.0, 0.0, 0.0, 0.3, 0.0, 0.0],
        ),
        (
            EditCommand::DuplicateClips { ids: vec![1] },
            [0.0, 0.2, 0.2, 0.0, 0.0, 0.3, 0.0, 0.0],
        ),
        (
            EditCommand::DeleteClips { ids: vec![1, 3] },
            [0.0, 0.0, 0.0, 0.0, 0.0, 0.3, 0.0, 0.0],
        ),
        (
            EditCommand::MoveClip {
                clip_id: 2,
                track_id: 2,
                start_beat: 0.0,
            },
            loud([0.3, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
        ),
    ];
    let mut heard = vec![left::<8>(&mut snapshot(&input), 0, false).0];
    assert_eq!(heard[0], original);
    for (command, expected) in &steps {
        history.push(command, &mut input.0).unwrap();
        let now = left::<8>(&mut snapshot(&input), 0, false).0;
        assert_eq!(now, *expected, "{command:?}");
        heard.push(now);
    }
    for expected in heard.iter().rev().skip(1) {
        history.undo(&mut input.0).unwrap();
        assert_eq!(left::<8>(&mut snapshot(&input), 0, false).0, *expected);
    }
}

#[test]
fn loops_everything_or_the_given_range() {
    let mut input = arrangement(&[&[(0.0, &[0.1, 0.2, 0.3, 0.4, 0.5, 0.6])]]);
    let mut whole = snapshot(&input);
    let expected = [0.5, 0.6, 0.1, 0.2];
    assert_eq!(left(&mut whole, 4, true), (expected, 2));
    assert_eq!(left(&mut whole, 4, false).0, [0.5, 0.6, 0.0, 0.0]);

    input.0.set_loop_range(Some(TimeSelection {
        start: 0.25,
        end: 0.75,
    }));
    let expected = [0.1, 0.2, 0.3, 0.2, 0.3, 0.2];
    assert_eq!(left(&mut snapshot(&input), 0, true), (expected, 2));

    // There is nothing to loop.
    let mut empty = snapshot(&arrangement(&[&[]]));
    assert_eq!(left(&mut empty, 7, true), ([0.0; 3], 10));
}

#[test]
fn paused_is_silent_and_keeps_the_position() {
    let mut snapshot = snapshot(&arrangement(&[&[(0.0, &[0.5; 8])]]));
    let transport = Transport {
        position: 3,
        playing: false,
        looping: true,
    };
    let mut master = [9.0; 8];
    assert_eq!(snapshot.render(transport, &mut master), 3);
    assert_eq!(master, [0.0; 8]);
}

#[test]
fn mute_and_solo_decide_which_tracks_are_mixed() {
    let mut input = arrangement(&[
        &[(0.0, &[0.1; 4])],
        &[(0.0, &[0.2; 4])],
        &[(0.0, &[0.4; 4])],
    ]);
    let mix = |input: &_| left::<1>(&mut snapshot(input), 0, false).0[0];
    assert_eq!(mix(&input), 0.7);
    input.0.tracks[0].mute = true;
    assert_eq!(mix(&input), 0.6);
    input.0.tracks[2].solo = true;
    assert_eq!(mix(&input), 0.4);
    input.0.tracks[2].mute = true;
    assert_eq!(mix(&input), 0.0);
}

#[test]
fn the_master_comes_after_all_tracks() {
    let mut input = arrangement(&[&[(0.0, &[0.8; 8])], &[(0.0, &[0.8; 8])]]);
    input.0.master.gain = 0.5;
    let mut quiet = snapshot(&input);
    assert_eq!(left(&mut quiet, 0, false).0, [0.8; 4]);
    let level = 0.8 * CENTRE;
    assert!(
        quiet
            .master()
            .levels()
            .iter()
            .all(|l| (l - level).abs() < 1e-6)
    );

    // Too loud in total, though no single track is.
    input.0.master.gain = 1.0;
    input.0.master.limiter = true;
    let mut limited = snapshot(&input);
    limited.take_over(&mut quiet);
    let transport = Transport {
        position: 0,
        playing: true,
        looping: false,
    };
    let mut out = [0.0; 16];
    limited.render(transport, &mut out);
    // The gain rises from that of the previous snapshot.
    assert!(out[0] < 0.65 && out[14] == LIMITER_CEILING);
    assert!(limited.master().gain_reduction_db() > 1.0);
    // The level of the tracks is measured before.
    assert!(limited.levels().flatten().all(|l| (l - level).abs() < 1e-6));
}

#[test]
fn panning_keeps_the_power_constant() {
    for pan in [-1.0, -0.5, 0.0, 0.3, 1.0] {
        let [left, right] = side_gains(0.5, pan);
        assert!((left * left + right * right - 0.25).abs() < 1e-6, "{pan}");
    }
    let near = |[a, b]: [f32; 2], [c, d]: [f32; 2]| {
        assert!((a - c).abs() < 1e-6 && (b - d).abs() < 1e-6, "{a} {b}");
    };
    near(side_gains(1.0, -1.0), [1.0, 0.0]);
    near(side_gains(1.0, 0.0), [CENTRE, CENTRE]);
    near(side_gains(1.0, 1.0), [0.0, 1.0]);
    // Buses do not change anything in the centre.
    near(balance_gains(1.0, 0.0), [1.0, 1.0]);
    near(balance_gains(0.5, 1.0), [0.0, 0.5 * SQRT_2]);
}

#[test]
fn gain_changes_fade_instead_of_jumping() {
    let mut input = arrangement(&[&[(0.0, &[1.0; 32])]]);
    let mut first = snapshot(&input);
    assert_eq!(left(&mut first, 0, false).0, [1.0; 4]);

    input.0.tracks[0].mute = true;
    let mut second = snapshot(&input);
    second.take_over(&mut first);
    assert_eq!(left(&mut second, 4, false).0, [0.75, 0.5, 0.25, 0.0]);
    assert_eq!(left(&mut second, 8, false).0, [0.0; 4]);
    // A new track starts at its gain.
    input.0.tracks[0].id = 9;
    input.0.tracks[0].mute = false;
    input.0.clips[0].track_id = 9;
    let mut third = snapshot(&input);
    third.take_over(&mut second);
    assert_eq!(left(&mut third, 0, false).0, [1.0; 4]);
}

#[test]
fn levels_rise_at_once_and_fall_slowly() {
    let mut snapshot = snapshot(&arrangement(&[&[(0.0, &[0.8])], &[]]));
    left::<1>(&mut snapshot, 0, false);
    let levels = |snapshot: &ArrangementSnapshot| snapshot.levels().collect::<Vec<_>>();
    let loud = levels(&snapshot);
    assert!(loud[0].iter().all(|l| (l - 0.8 * CENTRE).abs() < 1e-6));
    assert_eq!(loud[1], [0.0; 2]);
    left::<1>(&mut snapshot, 1, false);
    let falling = levels(&snapshot)[0][0];
    assert!(0.0 < falling && falling < loud[0][0]);
    left::<8>(&mut snapshot, 1, false);
    assert_eq!(levels(&snapshot), [[0.0; 2]; 2]);
}

/// Renders one block of a steady sound, and returns the last frame.
fn steady<const FRAMES: usize>(snapshot: &mut ArrangementSnapshot) -> [f32; 2] {
    let transport = Transport {
        position: 0,
        playing: true,
        looping: false,
    };
    let mut master = vec![9.0; FRAMES * 2];
    snapshot.render(transport, &mut master);
    [master[FRAMES * 2 - 2], master[FRAMES * 2 - 1]]
}

#[track_caller]
fn assert_near(a: [f32; 2], b: [f32; 2]) {
    let near = a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5);
    assert!(near, "{a:?} is not {b:?}");
}

/// Tracks with a steady sound of the given levels, all of them on the left.
fn on_the_left(levels: &[f32]) -> (Arrangement, ClipSamples) {
    let audio: Vec<[f32; 64]> = levels.iter().map(|level| [*level; 64]).collect();
    let clips: Vec<[(f64, &[f32]); 1]> = audio.iter().map(|audio| [(0.0, &audio[..])]).collect();
    let tracks: Vec<&[(f64, &[f32])]> = clips.iter().map(|clips| &clips[..]).collect();
    let mut input = arrangement(&tracks);
    for track in &mut input.0.tracks {
        track.pan = -1.0;
    }
    input
}

#[test]
fn sends_copy_the_track_after_its_fader() {
    let mut input = on_the_left(&[0.4]);
    input.0.add_bus(1, "").unwrap();
    // The bus goes to the right, so that its sound can be told apart.
    input.0.buses[0].pan = 1.0;
    let mix = |input: &_| steady::<4>(&mut snapshot(input));
    assert_near(mix(&input), [0.4, 0.0]);

    // Only the left side has any sound, so panning the bus to the right leaves nothing.
    input.0.add_send(1, 1).unwrap();
    assert_near(mix(&input), [0.4, 0.0]);
    input.0.buses[0].pan = 0.0;
    assert_near(mix(&input), [0.8, 0.0]);
    input.0.set_send(1, 1, -6.0206, true);
    assert_near(mix(&input), [0.6, 0.0]);
    input.0.set_send(1, 1, MAX_DB, true);
    assert_near(mix(&input), [1.2, 0.0]);
    input.0.set_send(1, 1, SILENCE_DB, true);
    assert_near(mix(&input), [0.4, 0.0]);
    input.0.set_send(1, 1, 0.0, false);
    assert_near(mix(&input), [0.4, 0.0]);

    // The gain and the pan of the track count for the send as well.
    input.0.set_send(1, 1, 0.0, true);
    input.0.tracks[0].gain = 0.5;
    assert_near(mix(&input), [0.4, 0.0]);
    input.0.tracks[0].pan = 1.0;
    assert_near(mix(&input), [0.0, 0.4]);
    input.0.buses[0].gain_db = -20.0;
    assert_near(mix(&input), [0.0, 0.22]);
    input.0.master.gain = 0.5;
    assert_near(mix(&input), [0.0, 0.11]);
}

#[test]
fn buses_add_up_what_is_sent_to_them() {
    let mut input = on_the_left(&[0.1, 0.2, 0.4]);
    for bus_id in [1, 2] {
        input.0.add_bus(bus_id, "").unwrap();
    }
    for (track_id, bus_id) in [(1, 1), (2, 1), (2, 2)] {
        input.0.add_send(track_id, bus_id).unwrap();
    }
    let mut mixed = snapshot(&input);
    assert_near(steady::<4>(&mut mixed), [0.7 + 0.3 + 0.2, 0.0]);
    let levels: Vec<_> = mixed.bus_levels().collect();
    assert_eq!((levels.len(), mixed.bus_count()), (2, 2));
    assert_near(levels[0], [0.3, 0.0]);
    assert_near(levels[1], [0.2, 0.0]);
    // Every block starts anew.
    assert_near(steady::<4>(&mut mixed), [1.2, 0.0]);

    // Without the first bus, the send to the second one still finds it.
    input.0.remove_bus(1).unwrap();
    let mut mixed = snapshot(&input);
    assert_near(steady::<4>(&mut mixed), [0.9, 0.0]);
    assert_near(mixed.bus_levels().next().unwrap(), [0.2, 0.0]);
}

/// See the documentation of the module `model` for the rules.
#[test]
fn mute_and_solo_of_tracks_and_buses_are_heard() {
    // Sums of these tell what is in them.
    let mut input = on_the_left(&[0.1, 0.2]);
    for bus_id in [1, 2] {
        input.0.add_bus(bus_id, "").unwrap();
    }
    input.0.add_send(1, 1).unwrap();
    input.0.add_send(2, 2).unwrap();
    // Makes the buses ten times as quiet as their tracks.
    for bus in &mut input.0.buses {
        bus.gain_db = -20.0;
    }
    let mix = |input: &_| steady::<4>(&mut snapshot(input))[0];
    let mut check = |change: fn(&mut Arrangement), expected: f32| {
        change(&mut input.0);
        let level = mix(&input);
        assert!((level - expected).abs() < 1e-5, "{level} is not {expected}");
    };
    check(|_| {}, 0.33);
    check(|a| a.buses[0].mute = true, 0.32);
    check(|a| a.buses[0].mute = false, 0.33);
    // Both tracks still go to the master.
    check(|a| a.buses[1].solo = true, 0.32);
    check(|a| a.buses[1].solo = false, 0.33);
    // A track that is silent does not feed its bus. The other one is heard with its bus.
    check(|a| a.tracks[0].mute = true, 0.22);
    check(|a| a.tracks[0].mute = false, 0.33);
    check(|a| a.tracks[0].solo = true, 0.11);
    // Solo on a track and on a bus that it does not send to.
    check(|a| a.buses[1].solo = true, 0.1);
}

#[test]
fn changes_of_sends_and_buses_fade() {
    let mut input = on_the_left(&[1.0]);
    let render = |snapshot: &mut ArrangementSnapshot| -> [f32; 4] {
        let transport = Transport {
            position: 0,
            playing: true,
            looping: false,
        };
        let mut master = [9.0; 8];
        snapshot.render(transport, &mut master);
        // What comes in addition to the track itself.
        std::array::from_fn(|frame| (master[frame * 2] * 1000.0).round() / 1000.0 - 1.0)
    };
    let mut next = |previous: &mut ArrangementSnapshot, change: fn(&mut Arrangement)| {
        change(&mut input.0);
        let mut snapshot = snapshot(&input);
        snapshot.take_over(previous);
        snapshot
    };
    let mut first = next(&mut ArrangementSnapshot::empty(), |_| {});
    assert_eq!(render(&mut first), [0.0; 4]);

    // A new bus with a new send.
    let mut second = next(&mut first, |arrangement| {
        arrangement.add_bus(1, "").unwrap();
        arrangement.add_send(1, 1).unwrap();
    });
    assert_eq!(render(&mut second), [0.25, 0.5, 0.75, 1.0]);
    let mut third = next(&mut second, |a| a.set_send(1, 1, 0.0, false));
    assert_eq!(render(&mut third), [0.75, 0.5, 0.25, 0.0]);
    let mut fourth = next(&mut third, |a| a.set_send(1, 1, 0.0, true));
    assert_eq!(render(&mut fourth), [0.25, 0.5, 0.75, 1.0]);
    let mut fifth = next(&mut fourth, |arrangement| arrangement.buses[0].mute = true);
    assert_eq!(render(&mut fifth), [0.75, 0.5, 0.25, 0.0]);
    assert_eq!(render(&mut fifth), [0.0; 4]);
}

/// The number of everything is limited, so this is the most that the audio thread has to do.
#[test]
fn everything_at_its_limit_can_be_rendered() {
    let mut input = on_the_left(&[0.01; MAX_TRACKS]);
    for bus_id in 0..MAX_BUSES as u64 {
        input.0.add_bus(bus_id, "").unwrap();
    }
    for send in 0..MAX_SENDS_TOTAL as u64 {
        let track_id = send / MAX_SENDS_PER_TRACK as u64 + 1;
        input.0.add_send(track_id, send % MAX_BUSES as u64).unwrap();
    }
    let mut full = snapshot(&input);
    // Every track once, and every send.
    let expected = 0.01 * (MAX_TRACKS + MAX_SENDS_TOTAL) as f32;
    assert_near(steady::<8>(&mut full), [expected, 0.0]);
    assert_eq!((full.track_count(), full.bus_count()), (64, 16));
    assert!(
        full.bus_levels()
            .all(|[left, _]| (left - 0.04).abs() < 1e-5)
    );
}

/// Adds a lane with points given as their beats and values. A beat is 4 samples.
fn automate(arrangement: &mut Arrangement, target: AutomationTarget, points: &[(f64, f64)]) {
    for (beat, value) in points {
        let command = EditCommand::AddAutomationPoint {
            target,
            beat: *beat,
            value: *value,
        };
        command.apply(arrangement).unwrap();
    }
}

/// Renders a block and returns the left side, and the position that follows.
fn block<const N: usize>(
    snapshot: &mut ArrangementSnapshot,
    position: usize,
    playing: bool,
) -> [f32; N] {
    let transport = Transport {
        position,
        playing,
        looping: false,
    };
    let mut master = vec![9.0; N * 2];
    snapshot.render(transport, &mut master);
    std::array::from_fn(|frame| master[frame * 2])
}

#[track_caller]
fn assert_all_near<const N: usize>(a: [f32; N], b: [f32; N]) {
    let near = a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5);
    assert!(near, "{a:?} is not {b:?}");
}

#[test]
fn automation_is_a_straight_line_across_each_block() {
    let mut input = on_the_left(&[1.0]);
    input.0.tracks[0].gain = 0.7;
    // From a tenth to all of it within 8 samples. In the middle, that is -10 dB.
    let target = AutomationTarget::TrackGain(1);
    automate(&mut input.0, target, &[(0.0, -20.0), (2.0, 0.0)]);
    let mut playing = snapshot(&input);
    let middle = db_to_gain(-10.0);
    let line = |from: f32, to: f32| -> [f32; 4] {
        std::array::from_fn(|frame| from + (to - from) * (frame + 1) as f32 / 4.0)
    };
    // The very first sample already follows the curve. Nothing is left of the value that the
    // user has set.
    assert_all_near(block(&mut playing, 0, true), line(0.1, middle));
    assert_all_near(block(&mut playing, 4, true), line(middle, 1.0));
    // After the last point, it stays there.
    assert_all_near(block(&mut playing, 8, true), [1.0; 4]);

    // The playhead has been moved: at once to the new value.
    assert_all_near(block(&mut playing, 4, true), line(middle, 1.0));

    // A curve that has changed meanwhile: no jump, but there within a block.
    let mut continued = snapshot(&input);
    continued.take_over(&mut playing);
    assert_all_near(block(&mut continued, 8, true), [1.0; 4]);
    let point = EditCommand::MoveAutomationPoint {
        target,
        index: 1,
        beat: 2.0,
        value: -20.0,
    };
    point.apply(&mut input.0).unwrap();
    let mut edited = snapshot(&input);
    edited.take_over(&mut continued);
    assert_all_near(block(&mut edited, 12, true), line(1.0, 0.1));
    assert_all_near(block(&mut edited, 16, true), [0.1; 4]);
}

#[test]
fn the_manual_value_returns_when_playback_stops() {
    let mut input = on_the_left(&[1.0]);
    input.0.tracks[0].gain = 0.5;
    let target = AutomationTarget::TrackGain(1);
    automate(&mut input.0, target, &[(0.0, -20.0)]);
    let gain = |snapshot: &ArrangementSnapshot| snapshot.tracks[0].strip.gains[0];
    let mut mixer = snapshot(&input);
    // Before playback, it is the manual one.
    block::<4>(&mut mixer, 0, false);
    assert_eq!(gain(&mixer), 0.5);
    assert_all_near(block(&mut mixer, 0, true), [0.1; 4]);
    block::<4>(&mut mixer, 4, false);
    assert_eq!(gain(&mixer), 0.5);
    // And once more.
    assert_all_near(block(&mut mixer, 4, true), [0.1; 4]);

    // Moving the fader while playing changes nothing yet.
    let next = |mixer: &mut ArrangementSnapshot, input: &(Arrangement, ClipSamples)| {
        let mut next = snapshot(input);
        next.take_over(mixer);
        *mixer = next;
    };
    input.0.tracks[0].gain = 0.8;
    next(&mut mixer, &input);
    assert_all_near(block(&mut mixer, 8, true), [0.1; 4]);
    // Turning the lane off does, and so would removing it. Again without a jump.
    let enable = |on| EditCommand::SetAutomationMode {
        target,
        mode: if on {
            AutomationMode::Read
        } else {
            AutomationMode::Off
        },
    };
    enable(false).apply(&mut input.0).unwrap();
    next(&mut mixer, &input);
    let faded = [0.275, 0.45, 0.625, 0.8];
    assert_all_near(block(&mut mixer, 12, true), faded);
    enable(true).apply(&mut input.0).unwrap();
    next(&mut mixer, &input);
    let faded = [0.625, 0.45, 0.275, 0.1];
    assert_all_near(block(&mut mixer, 16, true), faded);

    // A silent track stays silent.
    input.0.tracks[0].mute = true;
    next(&mut mixer, &input);
    block::<4>(&mut mixer, 20, true);
    assert_all_near(block(&mut mixer, 24, true), [0.0; 4]);
    assert_all_near(block(&mut snapshot(&input), 0, true), [0.0; 4]);
}

#[test]
fn everything_in_the_mixer_can_be_automated() {
    use AutomationTarget::{BusGain, BusPan, MasterGain, TrackPan, TrackSendLevel};
    let send = TrackSendLevel {
        track_id: 1,
        bus_id: 1,
    };
    let mut input = on_the_left(&[0.4]);
    input.0.add_bus(1, "").unwrap();
    input.0.add_send(1, 1).unwrap();
    // The track and the bus together, on both sides.
    let mut check = |target, value: f64, expected: [f32; 2]| {
        let end = input.0.clone();
        automate(&mut input.0, target, &[(0.0, value), (1.0, value)]);
        let mut playing = snapshot(&input);
        assert_near(steady::<4>(&mut playing), expected);
        input.0 = end;
    };
    check(MasterGain, -20.0, [0.08, 0.0]);
    check(send, -20.0, [0.44, 0.0]);
    check(BusGain(1), -20.0, [0.44, 0.0]);
    // Centred, the bus gets both sides, 3 dB down each.
    check(TrackPan(1), 0.0, [0.8 * CENTRE, 0.8 * CENTRE]);
    check(BusPan(1), 1.0, [0.4, 0.0]);
    check(AutomationTarget::TrackGain(1), -60.0, [0.0, 0.0]);

    // A send that is off stays off.
    input.0.set_send(1, 1, 0.0, false);
    automate(&mut input.0, send, &[(0.0, 0.0)]);
    assert_near(steady::<4>(&mut snapshot(&input)), [0.4, 0.0]);
}

#[test]
fn automation_starts_over_with_the_loop() {
    let mut input = on_the_left(&[1.0]);
    input.0.set_loop_range(Some(TimeSelection {
        start: 1.0,
        end: 3.0,
    }));
    // Silent in the first half of the loop.
    let points = [
        (0.0, 0.0),
        (1.0, 0.0),
        (1.0, -60.0),
        (2.0, -60.0),
        (2.0, 0.0),
    ];
    automate(&mut input.0, AutomationTarget::TrackGain(1), &points);
    let mut looping = snapshot(&input);
    let mut position = 4;
    let mut render = || -> [f32; 4] {
        let transport = Transport {
            position,
            playing: true,
            looping: true,
        };
        let mut master = [9.0; 8];
        position = looping.render(transport, &mut master);
        std::array::from_fn(|frame| master[frame * 2])
    };
    for _ in 0..3 {
        let quiet = render();
        assert!(quiet.is_sorted() && quiet[3] == 1.0, "{quiet:?}");
        assert_all_near(render(), [1.0; 4]);
    }
}

#[test]
fn refuses_clips_at_another_sample_rate() {
    let (arrangement, samples) = arrangement(&[&[(0.0, &[0.1])]]);
    let error = ArrangementSnapshot::new(&arrangement, &samples, 48_000)
        .err()
        .unwrap();
    let message = error.to_string();
    assert!(message.contains("1.wav is 8 Hz") && message.contains("48000 Hz"));
}

#[cfg(feature = "test-plugin")]
mod plugins {
    use super::*;
    use crate::plugin::PluginSlot;
    use crate::plugin::test_plugin::{self, GAIN_ID};

    fn with_plugin(
        input: &(Arrangement, ClipSamples),
        instance: u64,
        processor: Option<Box<PluginProcessor>>,
    ) -> ArrangementSnapshot {
        let mut snapshot = snapshot(input);
        snapshot.set_plugin(StripId::Track(1), instance, processor);
        snapshot
    }

    #[test]
    fn plugins_only_affect_their_track_and_keep_their_state() {
        let input = arrangement(&[&[(0.0, &[0.4; 16])], &[(0.0, &[0.1; 16])]]);
        let (mut slot, processor) = test_plugin::slot::<2>(RATE, MAX_BLOCK_FRAMES);
        let mut first = with_plugin(&input, 5, Some(processor));
        slot.set_param(GAIN_ID, 0.5).unwrap();
        assert_eq!(left(&mut first, 0, false).0, [0.3; 2]);

        // The same instance again: it moves over with its parameters.
        let mut second = with_plugin(&input, 5, None);
        second.take_over(&mut first);
        assert!(first.take_plugins().is_empty());
        assert_eq!(left(&mut second, 0, false).0, [0.3; 2]);
        let plugin = second.plugin(StripId::Track(1)).unwrap();
        assert_eq!(plugin.params().values()[0], 0.5);

        // Another instance: the first one stays behind, to be closed.
        let (other_slot, processor) = test_plugin::slot::<2>(RATE, MAX_BLOCK_FRAMES);
        let mut third = with_plugin(&input, 6, Some(processor));
        third.take_over(&mut second);
        assert_eq!(left(&mut third, 0, false).0, [0.5; 2]);
        let (instance, processor) = second.take_plugins().remove(0);
        assert_eq!(instance, 5);
        slot.close(processor);

        // No plugin at all.
        let mut fourth = snapshot(&input);
        fourth.take_over(&mut third);
        assert!(fourth.plugin(StripId::Track(1)).is_none());
        other_slot.close(third.take_plugins().remove(0).1);
    }

    /// Where the parts of the plugins of a track and a bus with the same ID are in memory. As
    /// long as that does not change, they are the same instances, with all of their state.
    fn processors(snapshot: &mut ArrangementSnapshot) -> [*const PluginProcessor; 2] {
        [StripId::Track(1), StripId::Bus(1)].map(|strip| {
            let plugin = snapshot.plugin(strip);
            plugin.map_or(std::ptr::null(), |p| &raw const *p)
        })
    }

    #[test]
    fn plugins_stay_the_same_while_everything_else_changes() {
        let mut input = on_the_left(&[0.4, 0.1]);
        input.0.add_bus(1, "").unwrap();
        input.0.add_send(1, 1).unwrap();
        let (mut track_slot, track_processor) = test_plugin::slot::<2>(RATE, MAX_BLOCK_FRAMES);
        let (mut bus_slot, bus_processor) = test_plugin::slot::<2>(RATE, MAX_BLOCK_FRAMES);
        let with_plugins = |input: &_, [track, bus]: [Option<Box<PluginProcessor>>; 2]| {
            let mut snapshot = snapshot(input);
            snapshot.set_plugin(StripId::Track(1), 5, track);
            snapshot.set_plugin(StripId::Bus(1), 6, bus);
            snapshot
        };
        let mut current = with_plugins(&input, [Some(track_processor), Some(bus_processor)]);
        track_slot.set_param(GAIN_ID, 0.5).unwrap();
        bus_slot.set_param(GAIN_ID, 2.0).unwrap();
        // The track at half its level, twice that from the bus, and the second track.
        assert_near(steady::<4>(&mut current), [0.2 + 0.4 + 0.1, 0.0]);
        let instances = processors(&mut current);
        assert!(!instances.contains(&std::ptr::null()));

        /// With the level that is heard after it.
        type Change = (fn(&mut Arrangement), f32);
        let changes: [Change; 11] = [
            (|a| a.tracks[0].set_gain(0.5), 0.4),
            (|a| a.buses[0].set_gain_db(-20.0), 0.22),
            (|a| a.buses[0].set_gain_db(0.0), 0.4),
            (|a| a.set_send(1, 1, -6.0206, true), 0.3),
            (|a| a.tracks[1].mute = true, 0.2),
            (|a| a.buses[0].mute = true, 0.1),
            (|a| a.buses[0].mute = false, 0.2),
            (|a| a.add_bus(2, "").unwrap(), 0.2),
            // Where a bus is among the others does not matter.
            (|a| a.buses.reverse(), 0.2),
            (|a| a.add_send(1, 2).unwrap(), 0.3),
            (|a| a.remove_track(2), 0.3),
        ];
        for (index, (change, expected)) in changes.into_iter().enumerate() {
            change(&mut input.0);
            let mut next = with_plugins(&input, [None, None]);
            next.take_over(&mut current);
            assert_eq!(processors(&mut next), instances, "change {index}");
            assert!(current.take_plugins().is_empty());
            assert_near(steady::<4>(&mut next), [expected, 0.0]);
            current = next;
        }
        let plugin = current.plugin(StripId::Bus(1)).unwrap();
        assert_eq!(plugin.params().values()[0], 2.0);

        // Without the bus, its plugin stays behind.
        input.0.remove_bus(1).unwrap();
        let mut next = snapshot(&input);
        next.set_plugin(StripId::Track(1), 5, None);
        next.take_over(&mut current);
        let mut left_behind = current.take_plugins();
        assert_eq!(left_behind.len(), 1);
        let (instance, processor) = left_behind.remove(0);
        assert_eq!(instance, 6);
        bus_slot.close(processor);
        track_slot.close(next.take_plugins().remove(0).1);
    }

    /// The parameters of the plugins on a track and a bus with the same ID.
    #[test]
    fn plugin_parameters_follow_automation() {
        let mut input = on_the_left(&[0.4]);
        input.0.add_bus(1, "").unwrap();
        input.0.add_send(1, 1).unwrap();
        // The arrangement has to know about them.
        let strips = [StripId::Track(1), StripId::Bus(1)];
        for strip in strips {
            let descriptor = test_plugin::descriptor::<2>();
            input.0.add_effect(strip, descriptor).unwrap();
        }
        for (strip, points) in strips
            .into_iter()
            .zip([[(0.0, 1.0), (2.0, 0.0)], [(0.0, 0.0), (2.0, 2.0)]])
        {
            let target = AutomationTarget::param(strip, GAIN_ID);
            automate(&mut input.0, target, &points);
        }
        let (mut track_slot, track) = test_plugin::slot::<2>(RATE, MAX_BLOCK_FRAMES);
        let (bus_slot, bus) = test_plugin::slot::<2>(RATE, MAX_BLOCK_FRAMES);
        track_slot.set_param(GAIN_ID, 0.5).unwrap();
        let mut mixer = snapshot(&input);
        mixer.set_plugin(strips[0], 5, Some(track));
        mixer.set_plugin(strips[1], 6, Some(bus));

        // Not playing: a half, and as it is.
        let params = |mixer: &mut ArrangementSnapshot| {
            strips.map(|strip| mixer.plugin(strip).unwrap().params().values()[0])
        };
        block::<4>(&mut mixer, 0, false);
        assert_eq!(params(&mut mixer), [0.5, 1.0]);
        // The value at the beginning of each block.
        assert_all_near(block(&mut mixer, 0, true), [0.4; 4]);
        assert_eq!(params(&mut mixer), [1.0, 0.0]);
        assert_all_near(block(&mut mixer, 4, true), [0.2 + 0.2; 4]);
        assert_eq!(params(&mut mixer), [0.5, 1.0]);
        assert_all_near(block(&mut mixer, 6, true), [0.1 + 0.1 * 1.5; 4]);
        block::<4>(&mut mixer, 10, false);
        assert_eq!(params(&mut mixer), [0.5, 1.0]);

        // The lanes disappear while playing, in a new snapshot.
        block::<4>(&mut mixer, 6, true);
        assert_eq!(params(&mut mixer), [0.25, 1.5]);
        input.0.automation.clear();
        let mut without = snapshot(&input);
        for (strip, instance) in strips.into_iter().zip([5, 6]) {
            without.set_plugin(strip, instance, None);
        }
        without.take_over(&mut mixer);
        block::<4>(&mut without, 10, true);
        assert_eq!(params(&mut without), [0.5, 1.0]);

        let mut plugins = without.take_plugins();
        bus_slot.close(plugins.remove(1).1);
        track_slot.close(plugins.remove(0).1);
    }

    /// Two effects that do not sound the same in the other order: one makes the sound mono, and the other
    /// halves the right side.
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Kind {
        Mono,
        Half,
    }

    /// The arrangement has the effects at the places 0, 1 and so on, each with its place + 1 as its instance.
    fn with_effects(
        input: &mut (Arrangement, ClipSamples),
        strip: StripId,
        kinds: &[Kind],
    ) -> (ArrangementSnapshot, Vec<PluginSlot>) {
        let mut slots = Vec::new();
        let mut processors = Vec::new();
        for kind in kinds {
            let (slot, processor) = match kind {
                Kind::Mono => test_plugin::slot::<1>(RATE, MAX_BLOCK_FRAMES),
                Kind::Half => test_plugin::slot::<2>(RATE, MAX_BLOCK_FRAMES),
            };
            let place = input.0.add_effect(strip, slot.descriptor().clone());
            processors.push((place.unwrap(), processor));
            slots.push(slot);
        }
        let mut snapshot = snapshot(input);
        for (place, processor) in processors {
            snapshot.set_plugin(place, u64::from(place.slot) + 1, Some(processor));
        }
        (snapshot, slots)
    }

    /// Goes on with another version of the arrangement, with the same effects.
    fn next(
        current: &mut ArrangementSnapshot,
        input: &(Arrangement, ClipSamples),
    ) -> ArrangementSnapshot {
        let mut next = snapshot(input);
        for place in input.0.plugin_places() {
            next.set_plugin(place, u64::from(place.slot) + 1, None);
        }
        next.take_over(current);
        next
    }

    fn close(mut snapshot: ArrangementSnapshot, slots: Vec<PluginSlot>) {
        let mut plugins = snapshot.take_plugins();
        assert_eq!(plugins.len(), slots.len());
        plugins.sort_by_key(|(instance, _)| *instance);
        for ((_, processor), slot) in plugins.into_iter().zip(slots) {
            slot.close(processor);
        }
    }

    #[test]
    fn effects_come_one_after_the_other() {
        const TRACK: StripId = StripId::Track(1);
        let mut input = arrangement(&[&[(0.0, &[0.8; 64])]]);
        let (mut mixer, mut slots) = with_effects(&mut input, TRACK, &[Kind::Mono, Kind::Half]);
        // In the centre, each side is 3 dB down.
        let centre = std::f32::consts::FRAC_1_SQRT_2;
        let sides = |[left, right]: [f32; 2]| [0.8 * left * centre, 0.8 * right * centre];
        assert_near(steady::<4>(&mut mixer), sides([1.0, 0.5]));
        // Each has parameters of its own.
        slots[0].set_param(GAIN_ID, 0.5).unwrap();
        slots[1].set_param(GAIN_ID, 0.25).unwrap();
        assert_near(steady::<4>(&mut mixer), sides([0.125, 0.0625]));
        for (slot, value) in slots.iter_mut().zip([1.0, 1.0]) {
            slot.set_param(GAIN_ID, value).unwrap();
        }

        // The other way round, with the same instances.
        let [first, second] = [0, 1].map(|slot| PluginPlace::new(TRACK, slot));
        let address =
            |mixer: &mut ArrangementSnapshot, place| &raw const *mixer.plugin(place).unwrap();
        let before = [first, second].map(|place| address(&mut mixer, place));
        assert!(input.0.move_effect(second, 0));
        let mut mixer = next(&mut mixer, &input);
        assert_eq!(
            [first, second].map(|place| address(&mut mixer, place)),
            before
        );
        assert_near(steady::<4>(&mut mixer), sides([0.75, 0.75]));

        // Without the first one that was loaded, which stays behind.
        input.0.remove_effect(first).unwrap();
        let mut old = mixer;
        let mut mixer = next(&mut old, &input);
        assert_near(steady::<4>(&mut mixer), sides([1.0, 0.5]));
        let (instance, processor) = old.take_plugins().remove(0);
        assert_eq!(instance, 1);
        slots.remove(0).close(processor);
        close(mixer, slots);
    }

    #[test]
    fn a_bypassed_effect_is_not_heard_but_keeps_running() {
        for strip in [StripId::Track(1), StripId::Bus(1)] {
            let mut input = on_the_left(&[0.4]);
            input.0.add_bus(1, "").unwrap();
            if strip == StripId::Bus(1) {
                // Only the bus can be heard.
                input.0.add_send(1, 1).unwrap();
            }
            let direct = if strip == StripId::Bus(1) { 0.4 } else { 0.0 };
            let (mut mixer, mut slots) = with_effects(&mut input, strip, &[Kind::Half; 2]);
            slots[0].set_param(GAIN_ID, 0.5).unwrap();
            slots[1].set_param(GAIN_ID, 0.5).unwrap();
            assert_near(steady::<4>(&mut mixer), [direct + 0.1, 0.0]);

            let place = PluginPlace::new(strip, 0);
            assert!(input.0.set_bypass(place, true) && !input.0.set_bypass(place, true));
            let mut mixer = next(&mut mixer, &input);
            // It fades within a block, without a jump.
            let fade: [f32; 4] = block(&mut mixer, 0, true).map(|sample| sample - direct);
            assert_all_near(fade, [0.125, 0.15, 0.175, 0.2]);
            assert_near(steady::<4>(&mut mixer), [direct + 0.2, 0.0]);
            // It still follows its parameters.
            slots[0].set_param(GAIN_ID, 0.25).unwrap();
            block::<4>(&mut mixer, 0, true);
            assert_eq!(mixer.plugin(place).unwrap().params().values()[0], 0.25);
            assert_near(steady::<4>(&mut mixer), [direct + 0.2, 0.0]);

            // Another snapshot does not fade again.
            let mut mixer = next(&mut mixer, &input);
            assert_all_near(block(&mut mixer, 0, true), [direct + 0.2; 4]);
            input.0.set_bypass(place, false);
            let mut mixer = next(&mut mixer, &input);
            block::<4>(&mut mixer, 0, true);
            assert_near(steady::<4>(&mut mixer), [direct + 0.05, 0.0]);
            close(mixer, slots);
        }
    }

    /// Two of the same plugin have the same parameters, but not the same automation.
    #[test]
    fn automation_belongs_to_one_of_the_effects() {
        const TRACK: StripId = StripId::Track(1);
        let mut input = on_the_left(&[0.4]);
        let (mut mixer, slots) = with_effects(&mut input, TRACK, &[Kind::Half; 2]);
        let [first, second] = [0, 1].map(|slot| PluginPlace::new(TRACK, slot));
        let target = AutomationTarget::param(second, GAIN_ID);
        automate(&mut input.0, target, &[(0.0, 0.5)]);
        let gains = |mixer: &mut ArrangementSnapshot| {
            [first, second].map(|place| mixer.plugin(place).unwrap().params().values()[0])
        };
        let mut mixer = next(&mut mixer, &input);
        assert_near(steady::<4>(&mut mixer), [0.2, 0.0]);
        assert_eq!(gains(&mut mixer), [1.0, 0.5]);
        // It moves along.
        assert!(input.0.move_effect(second, 0));
        let mut mixer = next(&mut mixer, &input);
        block::<4>(&mut mixer, 0, true);
        assert_eq!(gains(&mut mixer), [1.0, 0.5]);
        // Another effect that is removed does not take it along, but its own one does.
        input.0.remove_effect(first).unwrap();
        assert!(input.0.lane(target).is_some());
        input.0.remove_effect(second).unwrap();
        assert!(input.0.automation.is_empty());
        close(mixer, slots);
    }
}

/// Renders a block of the audio input, and returns the left and right side of the master.
fn live(snapshot: &mut ArrangementSnapshot, playing: bool, input: &[f32]) -> [Vec<f32>; 2] {
    let transport = Transport {
        position: 0,
        playing,
        looping: false,
    };
    let mut master = vec![9.0; input.len() * 2];
    snapshot.render_live(transport, input, &mut master);
    [0, 1].map(|side| master.chunks(2).map(|frame| frame[side]).collect())
}

#[test]
fn the_input_goes_through_the_tracks_that_monitor_it() {
    use crate::input::InputSource;
    use crate::plugin::test_plugin::{self, GAIN_ID};

    let mut input = arrangement(&[&[(0.0, &[0.25; 8])], &[], &[]]);
    let mixer = &mut input.0;
    mixer.add_bus(1, "").unwrap();
    mixer.add_send(2, 1).unwrap();
    for track in &mut mixer.tracks {
        (track.armed, track.monitor) = (true, true);
        track.input_source = InputSource::Audio;
        track.pan = -1.0;
    }
    mixer.tracks[2].monitor = false;
    let (mut slot, processor) = test_plugin::slot::<2>(RATE, MAX_BLOCK_FRAMES);
    slot.set_param(GAIN_ID, 2.0).unwrap();
    let mut snapshot = snapshot(&input);
    snapshot.set_plugin(StripId::Track(1), 1, Some(processor));
    // Fades in, which takes one block.
    let [first, _] = live(&mut snapshot, false, &[0.5; 4]);
    assert!(first.is_sorted() && first[0] < first[3]);

    let levels = |snapshot: &ArrangementSnapshot| -> Vec<f32> {
        snapshot.levels().map(|[left, _]| left).collect()
    };
    // The first track has the plugin, which makes it twice as loud. The second one also goes to the
    // bus, and the third one has no monitor.
    let [left, right] = live(&mut snapshot, false, &[0.1, 0.2]);
    let near = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5);
    let bus = snapshot.bus_levels().next().unwrap()[0];
    let expected = 0.2 * 2.0 + 0.2 + bus;
    assert!((left[1] - expected).abs() < 1e-5, "{left:?} {bus}");
    assert!(bus > 0.1 && near(&right, &[0.0; 2]), "{right:?}");
    assert_eq!(levels(&snapshot)[2], 0.0);

    // The clip is there as well while playing, in the same place.
    let [playing, _] = live(&mut snapshot, true, &[0.0; 2]);
    assert!(near(&playing, &[0.5; 2]), "{playing:?}");
    let [both, _] = live(&mut snapshot, true, &[0.1, 0.2]);
    let sum: Vec<f32> = playing.iter().zip(&left).map(|(a, b)| a + b).collect();
    assert!(near(&both, &sum), "{both:?} {sum:?}");

    // Mute applies, and the gain.
    input.0.tracks[0].mute = true;
    input.0.tracks[1].gain = 0.5;
    input.0.tracks[1].sends.clear();
    let mut next = ArrangementSnapshot::new(&input.0, &input.1, RATE).unwrap();
    next.set_plugin(StripId::Track(1), 1, None);
    next.take_over(&mut snapshot);
    live(&mut next, false, &[0.1; 4]);
    let [left, _] = live(&mut next, false, &[0.4; 2]);
    assert!(near(&left, &[0.2; 2]), "{left:?}");

    // Turning the monitor off fades out, and then there is nothing left.
    for track in &mut input.0.tracks {
        track.monitor = false;
    }
    let mut last = ArrangementSnapshot::new(&input.0, &input.1, RATE).unwrap();
    last.set_plugin(StripId::Track(1), 1, None);
    last.take_over(&mut next);
    let [left, _] = live(&mut last, false, &[0.4; 4]);
    assert!(near(&left, &[0.15, 0.1, 0.05, 0.0]), "{left:?}");
    assert!(near(&live(&mut last, false, &[0.4; 4])[0], &[0.0; 4]));
    let (_, processor) = last.take_plugins().remove(0);
    slot.close(processor);
}

#[test]
fn only_tracks_that_are_armed_for_audio_get_the_input() {
    use crate::input::InputSource;
    for source in InputSource::ALL {
        for armed in [false, true] {
            for monitor in [false, true] {
                let mut input = arrangement(&[&[]]);
                let track = &mut input.0.tracks[0];
                (track.input_source, track.armed, track.monitor) = (source, armed, monitor);
                let mut snapshot = snapshot(&input);
                live(&mut snapshot, false, &[0.5; 4]);
                let is_heard = live(&mut snapshot, false, &[0.5; 4])[0][0] > 0.1;
                let expected = source == InputSource::Audio && armed && monitor;
                assert_eq!(is_heard, expected, "{source:?} {armed} {monitor}");
            }
        }
    }
}
