//! Recording automation: playing and dragging in turns, one block of 100 frames after the other. A beat has
//! 40 of them.

use AutomationMode::{Latch, Off, Read, Touch, Write};
use rustystudio_core::automation::{AutomationLane, AutomationPoint};
use rustystudio_core::instrument::plugin_param_id;
use rustystudio_core::mixer::{MAX_DB, db_to_gain, gain_to_db};
use rustystudio_core::plugin::test_plugin::LEVEL_ID;

use super::StripId::Instrument as OnInstrument;
use super::project_tests::{TestFolder, player_with_plugins};
use super::*;

const RATE: u32 = 8_000;
const GAIN_1: AutomationTarget = AutomationTarget::TrackGain(1);
/// Two blocks, because values are taken that often at most.
const BLOCKS: f64 = 2.0 / 40.0;

/// A track with a steady sound.
fn with_sound() -> Fixture {
    let mut fixture = player_with_plugins(&[RATE]);
    fixture.player.edit_master(|master| master.limiter = false);
    let samples = vec![0.5; 400_000];
    fixture
        .player
        .add_clip(1, "a.wav".into(), samples, RATE, 0.0)
        .unwrap();
    fixture.player.clear_history();
    fixture.settle();
    fixture
}

fn lane(target: AutomationTarget, mode: AutomationMode, points: &[(f64, f64)]) -> EditCommand {
    let points = points.iter();
    let points = points.map(|(beat, value)| AutomationPoint {
        beat: *beat,
        value: *value,
    });
    EditCommand::PutAutomationLane {
        lane: AutomationLane {
            points: points.collect(),
            mode,
            ..AutomationLane::new(target)
        },
    }
}

impl Fixture {
    /// Gives a parameter a lane, and forgets how it got there.
    fn with_lane(&mut self, target: AutomationTarget, mode: AutomationMode, points: &[(f64, f64)]) {
        self.edit(lane(target, mode, points));
        self.player.clear_history();
        self.settle();
    }

    fn lane(&self, target: AutomationTarget) -> Option<&AutomationLane> {
        self.player.arrangement().lane(target)
    }

    #[track_caller]
    fn points(&self, target: AutomationTarget) -> Vec<(f64, f64)> {
        let lane = self.lane(target).expect("a lane");
        let points = lane.points.iter();
        points.map(|point| (point.beat, point.value)).collect()
    }

    #[track_caller]
    fn value_at(&self, target: AutomationTarget, beat: f64) -> f64 {
        self.lane(target).expect("a lane").value_at(beat).unwrap()
    }

    fn db(&mut self, db: f64) {
        let gain = db_to_gain(db as f32);
        self.edit(MixerEdit::SetTrackGain { track_id: 1, gain }.into());
    }

    /// Moves the fader of the first track to where `db` says for each beat, without letting go of it.
    fn ride_to(&mut self, beat: f64, db: impl Fn(f64) -> f64) {
        while self.beat() < beat {
            self.db(db(self.beat()));
            self.run();
            self.player.update();
        }
    }

    fn beat(&self) -> f64 {
        self.player.engine.position() as f64 / 4_000.0
    }

    fn stop(&mut self) {
        // As the control thread does before every command.
        self.player.update_writing();
        self.send(RtCommand::Stop);
        self.settle();
    }

    fn level(&mut self) -> f64 {
        gain_to_db(self.render()[99] / centred(0.5)).into()
    }
}

#[track_caller]
fn near(found: f64, expected: f64) {
    assert!((found - expected).abs() < 0.15, "{found} is not {expected}");
}

/// Checks that a curve is the same as another one outside of a stretch.
#[track_caller]
fn same_outside(after: &AutomationLane, before: &AutomationLane, stretch: std::ops::Range<f64>) {
    for step in 0..=400 {
        let beat = f64::from(step) / 10.0;
        if !stretch.contains(&beat) {
            let [after, before] = [after, before].map(|lane| lane.value_at(beat).unwrap());
            assert!((after - before).abs() < 1e-9, "{beat}: {after} {before}");
        }
    }
}

#[test]
fn touch_writes_while_the_user_drags() {
    let mut fixture = with_sound();
    let old = [(0.0, -6.0), (16.0, -12.0)];
    fixture.with_lane(GAIN_1, Touch, &old);
    let before = fixture.lane(GAIN_1).unwrap().clone();
    let manual = fixture.player.arrangement().tracks[0].gain;
    fixture.play();
    fixture.run_to(4.0);
    near(fixture.level(), -7.5);

    // Nothing is written before the control moves.
    fixture.player.touch(GAIN_1, false);
    fixture.run_to(5.0);
    assert!(!fixture.player.is_writing());
    let start = fixture.beat();
    fixture.ride_to(7.0, |beat| -20.0 - 5.0 * (beat - 5.0));
    assert!(fixture.player.is_writing());
    // What the user does is heard, and not the curve.
    near(fixture.level(), -30.0);
    // Holding it still is a part of it as well.
    fixture.run_to(8.0);
    near(fixture.level(), -30.0);
    assert_eq!(fixture.lane(GAIN_1), Some(&before));
    let end = fixture.beat();
    fixture.player.release();
    assert!(!fixture.player.is_writing());

    // The curve goes on where it would be by now.
    fixture.settle();
    let now = fixture.beat();
    near(fixture.level(), -6.0 - 6.0 * now / 16.0);
    let after = fixture.lane(GAIN_1).unwrap().clone();
    same_outside(&after, &before, start - BLOCKS..end + BLOCKS);
    for (beat, expected) in [(5.5, -22.5), (6.5, -27.5), (7.5, -30.0)] {
        near(after.value_at(beat).unwrap(), expected);
    }
    // A movement at the same speed and a rest take few points: 120 blocks went by.
    assert!(after.points.len() <= 8, "{:?}", after.points);
    assert_eq!(after.mode, Touch);

    // All of it is one step, including the value that the user has set.
    fixture.run_to(9.0);
    fixture.stop();
    near(fixture.player.manual(), -30.0);
    fixture.player.undo().unwrap();
    assert_eq!(fixture.lane(GAIN_1), Some(&before));
    assert_eq!(fixture.player.arrangement().tracks[0].gain, manual);
    assert_eq!(fixture.player.history(), (false, true));
    fixture.player.redo().unwrap();
    assert_eq!(fixture.lane(GAIN_1), Some(&after));
    near(fixture.player.manual(), -30.0);
}

impl Player {
    /// What the user has set for the fader of the first track, in decibels.
    fn manual(&self) -> f64 {
        gain_to_db(self.arrangement().tracks[0].gain).into()
    }
}

#[test]
fn every_touch_is_a_step_of_its_own() {
    let mut fixture = with_sound();
    fixture.with_lane(GAIN_1, Touch, &[(0.0, 0.0)]);
    fixture.play();
    let mut states = vec![fixture.lane(GAIN_1).unwrap().clone()];
    for (start, value) in [(1.0, -10.0), (3.0, -20.0), (5.0, -30.0)] {
        fixture.run_to(start);
        fixture.player.touch(GAIN_1, false);
        fixture.ride_to(start + 1.0, |_| value);
        fixture.player.release();
        states.push(fixture.lane(GAIN_1).unwrap().clone());
    }
    fixture.stop();
    for (beat, expected) in [
        (0.5, 0.0),
        (1.5, -10.0),
        (2.5, 0.0),
        (3.5, -20.0),
        (5.5, -30.0),
    ] {
        near(fixture.value_at(GAIN_1, beat), expected);
    }
    for state in states.iter().rev().skip(1) {
        fixture.player.undo().unwrap();
        assert_eq!(fixture.lane(GAIN_1), Some(state));
    }
    assert!(!fixture.player.history().0);
}

#[test]
fn latch_goes_on_until_playback_stops() {
    let mut fixture = with_sound();
    fixture.with_lane(GAIN_1, Latch, &[(0.0, -6.0), (16.0, -6.0)]);
    let before = fixture.lane(GAIN_1).unwrap().clone();
    fixture.play();
    fixture.run_to(2.0);
    assert!(!fixture.player.is_writing());
    fixture.player.touch(GAIN_1, false);
    fixture.ride_to(3.0, |beat| (-15.0 * (beat - 1.0)).max(-20.0));
    fixture.player.release();
    // The last value stays, and another movement belongs to the same pass.
    fixture.run_to(5.0);
    near(fixture.level(), -20.0);
    fixture.player.touch(GAIN_1, false);
    fixture.ride_to(6.0, |_| -3.0);
    fixture.player.release();
    fixture.run_to(8.0);
    assert!(fixture.player.is_writing());
    near(fixture.level(), -3.0);
    fixture.stop();
    assert!(!fixture.player.is_writing());
    for (beat, expected) in [
        (1.9, -6.0),
        (2.2, -17.6),
        (4.5, -20.0),
        (7.5, -3.0),
        (9.0, -6.0),
    ] {
        near(fixture.value_at(GAIN_1, beat), expected);
    }
    fixture.player.undo().unwrap();
    assert_eq!(fixture.lane(GAIN_1), Some(&before));
    near(fixture.player.manual(), 0.0);
    assert_eq!(fixture.player.history(), (false, true));

    // The next time, the user has to move it again.
    fixture.play();
    fixture.run_to(2.0);
    assert!(!fixture.player.is_writing());
    // A value that is typed does as well, without touching anything.
    fixture.db(-40.0);
    fixture.run_to(3.0);
    assert!(fixture.player.is_writing());
    near(fixture.level(), -40.0);
    // Another mode ends it, which is a step of its own.
    fixture.edit(EditCommand::SetAutomationMode {
        target: GAIN_1,
        mode: Read,
    });
    fixture.run_to(4.0);
    assert!(!fixture.player.is_writing());
    near(fixture.level(), -6.0);
    near(fixture.value_at(GAIN_1, 2.9), -40.0);
    for _ in 0..2 {
        fixture.player.undo().unwrap();
    }
    assert_eq!(fixture.lane(GAIN_1), Some(&before));
}

#[test]
fn write_replaces_everything_that_is_played() {
    let mut fixture = with_sound();
    fixture.db(-15.0);
    fixture.with_lane(
        GAIN_1,
        Write,
        &[(0.0, 0.0), (3.0, -6.0), (4.0, 0.0), (16.0, -6.0)],
    );
    let before = fixture.lane(GAIN_1).unwrap().clone();
    // Not from the beginning.
    fixture.send(RtCommand::Seek(8_000));
    fixture.settle();
    fixture.play();
    // Without touching anything, and from the very first block on.
    near(fixture.level(), -15.0);
    fixture.run_to(5.0);
    assert!(fixture.player.is_writing());
    fixture.player.touch(GAIN_1, false);
    fixture.ride_to(6.0, |_| -25.0);
    fixture.player.release();
    fixture.run_to(8.0);
    assert_eq!(fixture.lane(GAIN_1), Some(&before));
    let end = fixture.beat();
    fixture.stop();
    let after = fixture.lane(GAIN_1).unwrap().clone();
    same_outside(&after, &before, 2.0..end + BLOCKS);
    // It begins exactly where playback did.
    assert_eq!(after.value_at(2.0).map(f64::round), Some(-15.0));
    for (beat, expected) in [(3.0, -15.0), (4.5, -15.0), (5.5, -25.0), (7.9, -25.0)] {
        near(after.value_at(beat).unwrap(), expected);
    }
    assert!(after.points.len() <= 9, "{:?}", after.points);
    // One step for the whole pass.
    fixture.player.undo().unwrap();
    assert_eq!(fixture.lane(GAIN_1), Some(&before));
    assert_eq!(fixture.player.history(), (false, true));
    near(fixture.player.manual(), -15.0);
}

#[test]
fn off_and_read_write_nothing() {
    for (mode, heard) in [(Off, -20.0), (Read, -6.0)] {
        let mut fixture = with_sound();
        fixture.with_lane(GAIN_1, mode, &[(0.0, -6.0)]);
        // The lane has its own mode, whatever is chosen for others.
        fixture.player.set_automation_mode(Write);
        let before = fixture.lane(GAIN_1).unwrap().clone();
        fixture.play();
        fixture.run_to(1.0);
        fixture.player.touch(GAIN_1, false);
        fixture.ride_to(2.0, |beat| -40.0 + 20.0 * (beat - 1.0).min(1.0));
        fixture.db(-20.0);
        fixture.settle();
        near(fixture.level(), heard);
        fixture.player.release();
        assert!(!fixture.player.is_writing());
        fixture.stop();
        assert_eq!(fixture.lane(GAIN_1), Some(&before));
        // The value that the user has set is what comes back, and what can be undone.
        near(fixture.player.manual(), -20.0);
        fixture.player.undo().unwrap();
        near(fixture.player.manual(), 0.0);
        assert_eq!(fixture.player.history(), (false, true));
    }
}

/// Parameters that are not automated yet get a lane with the mode that is chosen for these.
#[test]
fn lanes_are_created_for_what_the_user_moves() {
    for mode in [Touch, Latch, Write] {
        let mut fixture = with_sound();
        fixture.player.set_automation_mode(mode);
        // Not while nothing is playing.
        fixture.player.touch(GAIN_1, false);
        fixture.db(-2.0);
        fixture.player.release();
        fixture.player.clear_history();
        fixture.play();
        fixture.run_to(1.0);
        assert!(!fixture.player.is_writing() && fixture.lane(GAIN_1).is_none());
        fixture.player.touch(GAIN_1, false);
        fixture.ride_to(2.0, |_| -20.0);
        assert!(fixture.player.is_writing());
        fixture.player.release();
        // With the others, it goes on.
        assert_eq!(fixture.player.is_writing(), mode != Touch);
        fixture.run_to(3.0);
        fixture.stop();
        let lane = fixture.lane(GAIN_1).unwrap();
        assert_eq!(lane.mode, mode);
        let later = if mode == Touch { -2.0 } else { -20.0 };
        for (beat, expected) in [
            (0.0, -2.0),
            (0.9, -2.0),
            (1.5, -20.0),
            (2.5, later),
            (9.0, -2.0),
        ] {
            near(lane.value_at(beat).unwrap(), expected);
        }
        fixture.player.undo().unwrap();
        assert!(fixture.lane(GAIN_1).is_none());
        near(fixture.player.manual(), -2.0);
        assert!(!fixture.player.history().0);
    }
    for mode in [Off, Read] {
        let mut fixture = with_sound();
        fixture.player.set_automation_mode(mode);
        fixture.play();
        fixture.player.touch(GAIN_1, false);
        fixture.ride_to(1.0, |_| -20.0);
        fixture.player.release();
        assert!(fixture.lane(GAIN_1).is_none());
    }
}

/// A click sets a value without holding anything, so there is no time that Touch could write in.
#[test]
fn touch_needs_to_be_held() {
    let mut fixture = with_sound();
    fixture.with_lane(GAIN_1, Touch, &[(0.0, -6.0)]);
    let before = fixture.lane(GAIN_1).unwrap().clone();
    fixture.play();
    fixture.run_to(1.0);
    fixture.db(-20.0);
    assert!(!fixture.player.is_writing());
    // The same as a movement, but in no time.
    fixture.player.touch(GAIN_1, false);
    fixture.db(-30.0);
    fixture.player.release();
    fixture.run_to(2.0);
    near(fixture.level(), -6.0);
    fixture.stop();
    assert_eq!(fixture.lane(GAIN_1), Some(&before));
    for expected in [-20.0, 0.0] {
        fixture.player.undo().unwrap();
        near(fixture.player.manual(), expected);
    }
}

/// The user holds the fader already when playback begins, and still when it ends.
#[test]
fn a_touch_can_be_longer_than_playback() {
    let mut fixture = with_sound();
    fixture.with_lane(GAIN_1, Touch, &[(0.0, -6.0)]);
    let before = fixture.lane(GAIN_1).unwrap().clone();
    fixture.player.touch(GAIN_1, false);
    fixture.db(-10.0);
    fixture.db(-20.0);
    fixture.play();
    fixture.run_to(1.0);
    near(fixture.value_heard_and_written(), -20.0);
    fixture.stop();
    near(fixture.value_at(GAIN_1, 0.0), -20.0);
    near(fixture.value_at(GAIN_1, 0.9), -20.0);
    near(fixture.value_at(GAIN_1, 2.0), -6.0);
    fixture.db(-30.0);
    fixture.player.release();
    fixture.player.undo().unwrap();
    near(fixture.player.manual(), -20.0);
    fixture.player.undo().unwrap();
    near(fixture.player.manual(), 0.0);
    assert_eq!(fixture.lane(GAIN_1), Some(&before));
    assert!(!fixture.player.history().0);
}

impl Fixture {
    fn value_heard_and_written(&mut self) -> f64 {
        let lanes = self.player.take_written().expect("lanes");
        assert_eq!(lanes.len(), 1);
        let written = lanes[0].value_at(self.beat() - 0.1).unwrap();
        let heard = self.level();
        near(written, heard);
        heard
    }
}

/// However many rounds there are, they are a single step, and the last one counts.
#[test]
fn a_loop_is_overwritten_round_by_round() {
    for mode in [Touch, Latch, Write] {
        let mut fixture = with_sound();
        fixture.with_lane(GAIN_1, mode, &[(0.0, -3.0), (16.0, -3.0)]);
        let before = fixture.lane(GAIN_1).unwrap().clone();
        fixture.edit(EditCommand::SetLoopRange {
            start: 2.0,
            end: 4.0,
        });
        fixture.player.clear_history();
        fixture.send(RtCommand::SetLoop(true));
        fixture.send(RtCommand::Seek(4_000));
        fixture.settle();
        fixture.play();
        fixture.player.touch(GAIN_1, false);
        let mut rounds = 0;
        let mut last = 0.0;
        // 1 to 4, and then 2 to 4 twice, and to 3.
        while rounds < 3 || fixture.beat() < 3.0 {
            fixture.db(-10.0 * f64::from(rounds + 1));
            fixture.run();
            fixture.player.update();
            if fixture.beat() < last {
                rounds += 1;
            }
            last = fixture.beat();
        }
        fixture.player.release();
        fixture.stop();
        let after = fixture.lane(GAIN_1).unwrap();
        for (beat, expected) in [
            (0.9, -3.0),
            // Only the first round was there.
            (1.5, -10.0),
            (1.9, -10.0),
            (2.1, -40.0),
            (2.9, -40.0),
            (3.1, -30.0),
            (3.9, -30.0),
            (4.1, -3.0),
            (16.0, -3.0),
        ] {
            near(after.value_at(beat).unwrap(), expected);
        }
        // The loop is written from its first to its last sample. The fader only moved after the start.
        assert_eq!(after.value_at(2.0 + 1e-6).map(f64::round), Some(-30.0));
        assert_eq!(after.value_at(4.0 - 1e-6).map(f64::round), Some(-30.0));
        assert_eq!(after.value_at(4.0), Some(-3.0));
        fixture.player.undo().unwrap();
        assert_eq!(fixture.lane(GAIN_1), Some(&before), "{mode:?}");
        assert!(!fixture.player.history().0);
    }
}

/// Clicking somewhere in the timeline during playback writes nothing to what is skipped.
#[test]
fn seeking_leaves_out_what_is_in_between() {
    let mut fixture = with_sound();
    fixture.with_lane(GAIN_1, Write, &[(0.0, -3.0), (20.0, -23.0)]);
    let before = fixture.lane(GAIN_1).unwrap().clone();
    fixture.db(-50.0);
    fixture.play();
    fixture.run_to(2.0);
    // Forwards, where nothing but the number of jumps tells it from playing, and back again.
    for (to, until) in [(10.0, 11.0), (5.0, 6.0)] {
        fixture.player.update_writing();
        fixture.send(RtCommand::Seek((to * 4_000.0) as u64));
        fixture.player.update();
        fixture.run_to(until);
    }
    fixture.stop();
    let after = fixture.lane(GAIN_1).unwrap();
    for beat in [3.0, 4.5, 7.0, 9.5, 12.0, 20.0] {
        near(
            after.value_at(beat).unwrap(),
            before.value_at(beat).unwrap(),
        );
    }
    for beat in [0.0, 1.5, 5.5, 10.5] {
        near(after.value_at(beat).unwrap(), -50.0);
    }
    fixture.player.undo().unwrap();
    assert_eq!(fixture.lane(GAIN_1), Some(&before));
}

/// Whoever undoes something does not want it to be written again at once.
#[test]
fn undoing_during_playback_ends_writing() {
    let mut fixture = with_sound();
    fixture.with_lane(GAIN_1, Write, &[(0.0, -6.0)]);
    let before = fixture.lane(GAIN_1).unwrap().clone();
    fixture.play();
    fixture.run_to(1.0);
    fixture.player.touch(GAIN_1, false);
    fixture.ride_to(2.0, |_| -30.0);
    assert_eq!(fixture.player.history(), (true, false));
    fixture.player.undo().unwrap();
    assert_eq!(fixture.lane(GAIN_1), Some(&before));
    // The curve is heard again, although the lane is still in this mode.
    fixture.run_to(3.0);
    assert!(!fixture.player.is_writing());
    near(fixture.level(), -6.0);
    fixture.player.redo().unwrap();
    near(fixture.value_at(GAIN_1, 1.5), -30.0);
    fixture.player.undo().unwrap();
    // The user still holds the fader, and moves it again.
    fixture.ride_to(4.0, |_| -20.0);
    assert!(fixture.player.is_writing());
    fixture.player.release();
    fixture.stop();
    near(fixture.value_at(GAIN_1, 2.5), -6.0);
    near(fixture.value_at(GAIN_1, 3.5), -20.0);
    // From the next start on, it is written as before.
    fixture.play();
    fixture.run_to(1.0);
    assert!(fixture.player.is_writing());
}

/// Other changes do not divide a pass, unless they are about automation, the tempo or what it belongs to.
#[test]
fn other_edits_get_along_with_writing() {
    let mut fixture = with_sound();
    let place = fixture
        .player
        .load_plugin(OnTrack(1), &test_plugin::descriptor::<2>())
        .unwrap();
    let param = AutomationTarget::param(place, GAIN_ID);
    fixture.with_lane(param, Write, &[(0.0, 2.0)]);
    fixture.play();
    fixture.run_to(1.0);
    assert!(fixture.player.is_writing());
    fixture.edit(EditCommand::SetSnap { enabled: false });
    fixture.edit(EditCommand::MoveClip {
        clip_id: 1,
        track_id: 2,
        start_beat: 0.0,
    });
    fixture.run_to(2.0);
    assert_eq!(fixture.lane(param).unwrap().points.len(), 1);
    // The plugin takes along what was written until then.
    fixture.player.unload_plugin(place).unwrap();
    assert!(!fixture.player.is_writing() && fixture.lane(param).is_none());
    fixture.run_to(3.0);
    fixture.player.undo().unwrap();
    near(fixture.value_at(param, 1.9), 1.0);
    near(fixture.value_at(param, 2.5), 2.0);
    fixture.player.undo().unwrap();
    near(fixture.value_at(param, 1.9), 2.0);
    // The clip and the grid.
    assert!(fixture.player.history().0);
    fixture.stop();

    // At another tempo, the same time is another beat.
    fixture.play();
    fixture.run_to(1.0);
    fixture.edit(EditCommand::SetBpm { bpm: 60.0 });
    assert!(!fixture.player.is_writing());
    near(fixture.value_at(param, 0.9), 1.0);
    fixture.run_to(3.0);
    assert!(fixture.player.is_writing());
    fixture.stop();
    near(fixture.value_at(param, 1.4), 1.0);
    near(fixture.value_at(param, 2.0), 2.0);
}

/// Everything that can be automated, each with the value that the user has set.
#[test]
fn all_parameters_can_be_written() {
    let mut fixture = player_with_plugins(&[RATE]);
    let bus_id = fixture.add_bus();
    fixture.add_synth(2, false);
    let instrument = test_plugin::instrument_descriptor();
    fixture
        .player
        .set_instrument_plugin(3, &instrument)
        .unwrap();
    let effect = test_plugin::descriptor::<2>();
    let on_track = fixture.player.load_plugin(OnTrack(1), &effect).unwrap();
    let on_bus = fixture.player.load_plugin(OnBus(bus_id), &effect).unwrap();
    fixture.settle();
    fixture.player.clear_history();
    fixture.player.set_automation_mode(Latch);
    let gain = db_to_gain(-12.0);
    let edits: [(AutomationTarget, EditCommand, f64); 7] = [
        (
            GAIN_1,
            MixerEdit::SetTrackGain { track_id: 1, gain }.into(),
            -12.0,
        ),
        (
            AutomationTarget::TrackPan(1),
            MixerEdit::SetTrackPan {
                track_id: 1,
                pan: -0.5,
            }
            .into(),
            -0.5,
        ),
        (
            AutomationTarget::TrackSendLevel {
                track_id: 1,
                bus_id,
            },
            MixerEdit::SetSend {
                track_id: 1,
                bus_id,
                level_db: -9.0,
                enabled: true,
            }
            .into(),
            -9.0,
        ),
        (
            AutomationTarget::BusGain(bus_id),
            MixerEdit::SetBusGain {
                bus_id,
                gain_db: -7.0,
            }
            .into(),
            -7.0,
        ),
        (
            AutomationTarget::BusPan(bus_id),
            MixerEdit::SetBusPan { bus_id, pan: 0.25 }.into(),
            0.25,
        ),
        (
            AutomationTarget::MasterGain,
            MixerEdit::SetMasterGain { gain }.into(),
            -12.0,
        ),
        (
            AutomationTarget::InstrumentParam {
                track_id: 2,
                param_id: CUTOFF,
            },
            MixerEdit::SetInstrumentParam {
                track_id: 2,
                param_id: CUTOFF,
                value: 440.0,
            }
            .into(),
            440.0,
        ),
    ];
    // Of the plugin that is an instrument, automation knows the place. It is the second one.
    let level = AutomationTarget::InstrumentParam {
        track_id: 3,
        param_id: plugin_param_id(1).unwrap(),
    };
    let of_plugins = [
        (
            AutomationTarget::param(on_track, GAIN_ID),
            on_track,
            GAIN_ID,
        ),
        (AutomationTarget::param(on_bus, GAIN_ID), on_bus, GAIN_ID),
        (level, OnInstrument(3).into(), LEVEL_ID),
    ];
    fixture.play();
    fixture.run_to(1.0);
    for (_, edit, _) in &edits {
        fixture.edit(edit.clone());
    }
    for (_, place, param_id) in of_plugins {
        fixture
            .player
            .set_plugin_param(place, param_id, 0.25)
            .unwrap();
    }
    fixture.run_to(2.0);
    fixture.stop();
    let expected = edits.iter().map(|(target, _, value)| (*target, *value));
    let of_plugins = of_plugins.iter().map(|(target, ..)| (*target, 0.25));
    for (target, value) in expected.chain(of_plugins) {
        let found = fixture.value_at(target, 1.5);
        assert!((found - value).abs() < 1e-3, "{target:?}: {found}");
        assert_eq!(fixture.lane(target).unwrap().mode, Latch);
    }
    assert_eq!(fixture.player.arrangement().automation.len(), 10);
    // Each parameter is a step of its own.
    for count in (0..10).rev() {
        fixture.player.undo().unwrap();
        assert_eq!(fixture.player.arrangement().automation.len(), count);
    }
    assert!(!fixture.player.history().0);
}

/// Turning a send off is not about its level.
#[test]
fn switches_are_not_written() {
    let mut fixture = with_sound();
    let bus_id = fixture.add_bus();
    fixture.settle();
    fixture.player.clear_history();
    fixture.player.set_automation_mode(Latch);
    fixture.play();
    fixture.run_to(1.0);
    fixture.player.set_send(1, bus_id, 0.0, false);
    fixture.player.mix(MixerEdit::SetTrackMute {
        track_id: 1,
        mute: true,
    });
    fixture.run_to(2.0);
    assert!(!fixture.player.is_writing());
    for _ in 0..2 {
        fixture.player.undo().unwrap();
    }
    assert!(!fixture.player.history().0);
}

/// The parameter of a plugin follows the curve again, and comes back to what the user has set afterwards.
#[test]
fn plugins_get_the_right_values_around_a_pass() {
    let mut fixture = with_sound();
    let place = fixture
        .player
        .load_plugin(OnTrack(1), &test_plugin::descriptor::<2>())
        .unwrap();
    let param = AutomationTarget::param(place, GAIN_ID);
    fixture.with_lane(param, Touch, &[(0.0, 2.0)]);
    let now = |fixture: &mut Fixture| {
        fixture.settle();
        fixture.player.plugin_status(place).unwrap().params[0].current
    };
    let set = |fixture: &mut Fixture, value| {
        let player = &mut fixture.player;
        player.set_plugin_param(place, GAIN_ID, value).unwrap();
    };
    set(&mut fixture, 0.75);
    fixture.player.clear_history();
    fixture.play();
    assert_eq!(now(&mut fixture), 2.0);
    fixture.player.touch(param, false);
    set(&mut fixture, 0.25);
    fixture.run_to(1.0);
    assert_eq!(now(&mut fixture), 0.25);
    fixture.player.release();
    assert_eq!(now(&mut fixture), 2.0);
    fixture.stop();
    assert_eq!(now(&mut fixture), 0.25);
    near(fixture.value_at(param, 0.5), 0.25);
    fixture.player.undo().unwrap();
    assert_eq!(now(&mut fixture), 0.75);
    assert_eq!(fixture.points(param), [(0.0, 2.0)]);
}

/// Every value is a snapshot, and so is the end of a pass. None of them ends a note.
#[test]
fn writing_does_not_cut_notes() {
    let mut reference = playing_two_notes();
    let mut fixture = playing_two_notes();
    let start = fixture.beat();
    fixture.player.set_automation_mode(Touch);
    let cutoff = param(2, CUTOFF);
    let resting = fixture.player.arrangement().tracks[1].instrument_params;
    for (target, edit) in [
        (GAIN_1, gain(0.5)),
        (GAIN_1, gain(0.25)),
        (
            cutoff,
            MixerEdit::SetInstrumentParam {
                track_id: 2,
                param_id: CUTOFF,
                value: 300.0,
            },
        ),
    ] {
        fixture.player.touch(target, false);
        for _ in 0..10 {
            fixture.player.mix(edit.clone());
            fixture.settle();
            reference.settle();
        }
        fixture.player.release();
    }
    assert_eq!(fixture.player.arrangement().automation.len(), 2);
    assert!(fixture.beat() > start);
    // The curves are back at what it was before, so everything sounds the same again.
    assert_ne!(
        fixture.player.arrangement().tracks[1].instrument_params,
        resting
    );
    for _ in 0..20 {
        fixture.settle();
        reference.settle();
    }
    for (sound, expected) in fixture
        .render_sides()
        .iter()
        .zip(reference.render_sides().iter())
    {
        assert!(rms(expected) > 0.01);
        assert!(louder(sound, expected).abs() < 0.05);
    }
}

fn gain(gain: f32) -> MixerEdit {
    MixerEdit::SetTrackGain { track_id: 1, gain }
}

/// The UI gets to see the curve while it grows, and then the arrangement.
#[test]
fn the_ui_gets_what_is_written() {
    let mut fixture = with_sound();
    assert_eq!(fixture.player.take_written(), None);
    fixture.with_lane(GAIN_1, Write, &[(0.0, -6.0), (8.0, -6.0)]);
    fixture.play();
    fixture.run_to(1.0);
    let lanes = fixture.player.take_written().unwrap();
    let [lane] = &lanes[..] else {
        panic!("{lanes:?}");
    };
    assert_eq!((lane.target, lane.mode), (GAIN_1, Write));
    near(lane.value_at(0.5).unwrap(), 0.0);
    near(lane.value_at(2.0).unwrap(), -6.0);
    // Not with every block.
    fixture.run();
    fixture.player.update();
    assert_eq!(fixture.player.take_written(), None);
    assert!(fixture.player.project_status().dirty);
    fixture.player.take_arrangement_changed();
    fixture.stop();
    assert!(fixture.player.take_arrangement_changed());
    assert_eq!(fixture.player.take_written(), Some(Vec::new()));
    assert_eq!(fixture.player.take_written(), None);
}

#[test]
fn there_is_an_end_to_lanes_and_points() {
    use rustystudio_core::automation::MAX_AUTOMATION_LANES;
    let mut fixture = with_sound();
    let place = fixture
        .player
        .load_plugin(OnTrack(1), &test_plugin::descriptor::<2>())
        .unwrap();
    // Whether the plugin has these does not matter here.
    for param_id in 0..MAX_AUTOMATION_LANES as u32 {
        let target = AutomationTarget::param(place, 1_000 + param_id);
        fixture.edit(lane(target, Read, &[(0.0, 0.0)]));
    }
    fixture.player.clear_history();
    fixture.player.set_automation_mode(Latch);
    fixture.play();
    fixture.player.touch(GAIN_1, false);
    fixture.ride_to(1.0, |_| -6.0);
    let problem = fixture.player.take_problem().unwrap().to_string();
    assert!(
        problem.contains("at most 128 automated parameters"),
        "{problem}"
    );
    fixture.ride_to(2.0, |_| -12.0);
    // Once is enough.
    assert!(fixture.player.take_problem().is_none());
    fixture.player.release();
    // The fader still works.
    near(fixture.level(), -12.0);
    fixture.player.undo().unwrap();
    near(fixture.player.manual(), 0.0);
}

/// What is being written belongs to the project that is saved, and to no other one.
#[test]
fn projects_contain_what_was_written_so_far() {
    let folder = TestFolder::new("writing");
    let path = folder.file("song.rustudio");
    let mut fixture = player(&[RATE]);
    fixture.with_lane(GAIN_1, Write, &[(0.0, -6.0)]);
    fixture.db(f64::from(MAX_DB));
    fixture.play();
    fixture.run_to(2.0);
    fixture
        .with_audio(|player| player.save_project(&path))
        .unwrap();
    let saved = rustystudio_core::project::Project::load(&path).unwrap();
    let lane = saved.arrangement.lane(GAIN_1).unwrap();
    assert_eq!(lane.mode, Write);
    near(lane.value_at(1.0).unwrap(), MAX_DB.into());
    // It goes on, so there is something to save again.
    fixture.settle();
    assert!(fixture.player.is_writing() && fixture.player.project_status().dirty);

    fixture.player.set_automation_mode(Touch);
    fixture.with_audio(Player::new_project);
    fixture.settle();
    assert!(!fixture.player.is_writing());
    assert!(fixture.player.arrangement().automation.is_empty());
    assert_eq!(fixture.player.history(), (false, false));
    // The choice of the user stays.
    fixture.play();
    fixture.player.touch(GAIN_1, false);
    fixture.ride_to(1.0, |_| -12.0);
    fixture.player.release();
    assert_eq!(fixture.lane(GAIN_1).unwrap().mode, Touch);
}
