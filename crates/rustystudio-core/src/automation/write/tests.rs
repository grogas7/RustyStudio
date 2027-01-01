use super::*;
use crate::arrangement::{MAX_BPM, seconds_to_beats};
use crate::automation::AutomationMode;
use crate::instrument::synth::{CUTOFF, WAVEFORM};

const GAIN: AutomationTarget = AutomationTarget::TrackGain(1);
/// Less than one fader step of 0.2% of 66 dB.
const NEAR: f64 = 0.14;

fn lane(target: AutomationTarget, points: &[(f64, f64)]) -> AutomationLane {
    let points = points.iter();
    AutomationLane {
        points: points
            .map(|(beat, value)| AutomationPoint {
                beat: *beat,
                value: *value,
            })
            .collect(),
        mode: AutomationMode::Touch,
        ..AutomationLane::new(target)
    }
}

fn points(lane: &AutomationLane) -> Vec<(f64, f64)> {
    let points = lane.points.iter();
    points.map(|point| (point.beat, point.value)).collect()
}

fn range() -> ValueRange {
    ValueRange::of(GAIN).unwrap()
}

/// Writes a value for every 1/32 beat from `start` to `end`, which is a bit less than [`WRITE_INTERVAL`] at
/// 120 bpm.
fn written(
    lane: AutomationLane,
    manual: f64,
    start: f64,
    end: f64,
    value: impl Fn(f64) -> f64,
) -> AutomationLane {
    let range = ValueRange::of(lane.target).unwrap();
    let mut pass = AutomationPass::new(lane, manual, range, start, value(start));
    for beat in beats(start, end) {
        pass.write(beat, value(beat));
    }
    pass.finish().unwrap().unwrap()
}

fn beats(start: f64, end: f64) -> impl Iterator<Item = f64> {
    let count = ((end - start) * 32.0).round() as usize;
    (1..=count).map(move |index| start + index as f64 / 32.0)
}

#[test]
fn straight_movements_take_two_points() {
    // A fader that rests, and one that moves evenly.
    let after = written(lane(GAIN, &[]), -6.0, 0.0, 16.0, |_| -6.0);
    assert_eq!(points(&after), [(0.0, -6.0), (16.0, -6.0)]);
    let after = written(lane(GAIN, &[]), 0.0, 0.0, 16.0, |beat| -beat);
    // After the end, it is what it was before.
    assert_eq!(points(&after), [(0.0, 0.0), (16.0, -16.0), (16.0, 0.0)]);
    // The mode of a lane is not its business.
    assert_eq!(after.mode, AutomationMode::Touch);
}

/// Three movements in a row, with a rest and a sudden change in between.
#[test]
fn points_are_where_the_movement_changes() {
    let value = |beat: f64| match beat {
        beat if beat <= 4.0 => -beat * 2.0,
        beat if beat <= 8.0 => -8.0,
        _ => 3.0,
    };
    let after = written(lane(GAIN, &[]), 0.0, 0.0, 12.0, value);
    let step = 1.0 / 32.0;
    let expected = [
        (0.0, 0.0),
        (4.0, -8.0),
        (8.0, -8.0),
        (8.0 + step, 3.0),
        (12.0, 3.0),
        (12.0, 0.0),
    ];
    assert_eq!(after.points.len(), expected.len());
    for (point, (beat, value)) in after.points.iter().zip(expected) {
        // A corner may be noticed a bit later.
        assert!(
            (0.0..=2.0 * step).contains(&(point.beat - beat)),
            "{point:?}"
        );
        assert!((point.value - value).abs() < NEAR, "{point:?}");
    }
}

#[test]
fn curves_stay_close_to_what_was_done_with_few_points() {
    // A slow ride up and down, with the small movements of a hand.
    let value = |beat: f64| -12.0 + 9.0 * (beat * 0.7).sin() + 0.02 * (beat * 31.0).sin();
    let (start, end) = (2.0, 66.0);
    let after = written(lane(GAIN, &[]), 0.0, start, end, value);
    let count = after.points.len();
    let samples = beats(start, end).count();
    assert!(samples == 2_048 && (20..200).contains(&count), "{count}");
    for beat in beats(start, end - 0.1) {
        let found = after.value_at(beat).unwrap();
        assert!((found - value(beat)).abs() < NEAR, "{beat}: {found}");
    }
    assert!(after.points.is_sorted_by(|a, b| a.beat <= b.beat));
}

/// What is not written has the same value at every beat as before.
#[test]
fn the_rest_of_the_curve_stays_as_it_was() {
    let old = [
        (1.0, -3.0),
        (4.0, -9.0),
        (6.0, 0.0),
        (6.0, -6.0),
        (12.0, 0.0),
    ];
    let before = lane(GAIN, &old);
    for (start, end) in [
        (2.0, 5.0),
        (0.0, 3.0),
        (4.0, 6.0),
        (6.0, 9.0),
        (7.0, 20.0),
        (13.0, 14.0),
    ] {
        let after = written(before.clone(), 99.0, start, end, |_| -30.0);
        for beat in beats(0.0, 24.0).chain([0.0]) {
            let (found, old) = (after.value_at(beat), before.value_at(beat));
            if beat < start || beat >= end {
                let difference = found.unwrap() - old.unwrap();
                assert!(
                    difference.abs() < 1e-9,
                    "{start} to {end} at {beat}: {found:?}"
                );
            } else {
                assert_eq!(found, Some(-30.0), "{start} to {end} at {beat}");
            }
        }
        // Everything outside is still there.
        for point in &before.points {
            let is_outside = point.beat < start || point.beat > end;
            assert!(!is_outside || after.points.contains(point));
        }
    }
    // On both sides, there is one more point for the jump.
    let after = written(before, 99.0, 2.0, 5.0, |_| -30.0);
    let expected = [
        (1.0, -3.0),
        (2.0, -5.0),
        (2.0, -30.0),
        (5.0, -30.0),
        (5.0, -4.5),
        (6.0, 0.0),
        (6.0, -6.0),
        (12.0, 0.0),
    ];
    assert_eq!(points(&after), expected);
}

/// A lane without points stands for the value set by hand, which is what was heard until then.
#[test]
fn a_new_lane_keeps_the_manual_value_outside() {
    let after = written(lane(GAIN, &[]), -2.0, 4.0, 8.0, |_| -20.0);
    assert_eq!(
        points(&after),
        [(4.0, -2.0), (4.0, -20.0), (8.0, -20.0), (8.0, -2.0)]
    );
    for (beat, expected) in [
        (0.0, -2.0),
        (4.0, -20.0),
        (7.9, -20.0),
        (8.0, -2.0),
        (99.0, -2.0),
    ] {
        assert_eq!(after.value_at(beat), Some(expected));
    }
}

#[test]
fn nothing_is_written_without_any_time() {
    let old = lane(GAIN, &[(1.0, -3.0)]);
    let mut pass = AutomationPass::new(old.clone(), 0.0, range(), 4.0, -20.0);
    pass.write(4.0, -30.0);
    pass.write(3.0, -30.0);
    assert_eq!(pass.lane(), old);
    pass.jump(8.0, -10.0);
    assert_eq!(pass.clone().finish(), Ok(None));
    // What can be seen in the meantime is what comes out.
    pass.write(9.0, -10.0);
    let seen = pass.lane();
    assert_eq!(pass.finish(), Ok(Some(seen)));
}

#[test]
fn values_stay_within_their_range() {
    let after = written(lane(GAIN, &[]), 0.0, 0.0, 2.0, |_| 99.0);
    let (_, max) = GAIN.range().unwrap();
    assert_eq!(after.points[1].value, max);
    // The target of a plugin does not know the range, but whoever writes does.
    let target = AutomationTarget::param(crate::mixer::StripId::Track(1), 7);
    assert_eq!(ValueRange::of(target), None);
    let range = ValueRange {
        min: 0.0,
        max: 2.0,
        stepped: false,
        logarithmic: false,
    };
    let mut pass = AutomationPass::new(lane(target, &[]), 1.0, range, 0.0, 5.0);
    pass.write(1.0, -5.0);
    let after = pass.finish().unwrap().unwrap();
    assert_eq!(points(&after)[..2], [(0.0, 2.0), (1.0, 0.0)]);
}

/// A waveform or a switch never goes through what is in between.
#[test]
fn steps_stay_steps() {
    let target = AutomationTarget::InstrumentParam {
        track_id: 1,
        param_id: WAVEFORM,
    };
    let value = |beat: f64| match beat {
        beat if beat < 1.0 => 0.0,
        beat if beat < 3.0 => 3.0,
        _ => 1.0,
    };
    let after = written(lane(target, &[]), 2.0, 0.0, 4.0, value);
    let expected = [
        (0.0, 0.0),
        (1.0, 0.0),
        (1.0, 3.0),
        (3.0, 3.0),
        (3.0, 1.0),
        (4.0, 1.0),
        (4.0, 2.0),
    ];
    assert_eq!(points(&after), expected);

    // More of them than there is room for.
    let value = |beat: f64| f64::from((beat * 32.0).round() as u32 % 4);
    let after = written(lane(target, &[]), 2.0, 0.0, 64.0, value);
    assert!((200..=MAX_POINTS_PER_LANE).contains(&after.points.len()));
    let (pairs, _) = after.points[1..].as_chunks::<2>();
    let jumps = &pairs[..pairs.len() - 1];
    assert!(jumps.iter().all(|[from, to]| from.beat == to.beat));
    assert!(after.points.iter().all(|point| point.value.fract() == 0.0));
}

/// Automation of a frequency is a straight line in octaves, so this is what has to be thinned.
#[test]
fn frequencies_are_thinned_in_octaves() {
    let target = AutomationTarget::InstrumentParam {
        track_id: 1,
        param_id: CUTOFF,
    };
    let value = |beat: f64| 100.0 * 2.0_f64.powf(beat / 2.0);
    let after = written(lane(target, &[]), 100.0, 0.0, 8.0, value);
    assert_eq!(after.points.len(), 3, "{:?}", after.points);
    for beat in beats(0.0, 7.9) {
        let ratio = after.value_at(beat).unwrap() / value(beat);
        assert!((ratio - 1.0).abs() < 0.02, "{beat}: {ratio}");
    }
}

/// The second round replaces the first one, and what was written before the loop began stays.
#[test]
fn a_loop_overwrites_its_last_round() {
    let old = lane(GAIN, &[(0.0, 0.0), (16.0, 0.0)]);
    // The loop goes from 4 to 8, and playing begins at 2.
    let mut pass = AutomationPass::new(old, 0.0, range(), 2.0, -10.0);
    for beat in beats(2.0, 8.0) {
        pass.write(beat, -10.0);
    }
    pass.jump(4.0, -20.0);
    for beat in beats(4.0, 8.0) {
        pass.write(beat, -20.0);
    }
    pass.jump(4.0, -30.0);
    for beat in beats(4.0, 5.0) {
        pass.write(beat, -30.0);
    }
    let after = pass.finish().unwrap().unwrap();
    for (beat, expected) in [
        (1.9, 0.0),
        (2.0, -10.0),
        (3.9, -10.0),
        (4.0, -30.0),
        (4.9, -30.0),
        (5.0, -20.0),
        (7.9, -20.0),
        (8.0, 0.0),
        (16.0, 0.0),
    ] {
        let found = after.value_at(beat).unwrap();
        assert!((found - expected).abs() < 1e-9, "{beat}: {found}");
    }
}

/// Moving the playhead does not write to what it skips.
#[test]
fn jumps_leave_out_what_is_in_between() {
    let old = lane(GAIN, &[(0.0, 0.0), (10.0, -5.0), (20.0, 0.0)]);
    let mut pass = AutomationPass::new(old.clone(), 0.0, range(), 1.0, -40.0);
    pass.write(2.0, -40.0);
    pass.jump(15.0, -40.0);
    pass.write(16.0, -40.0);
    let after = pass.finish().unwrap().unwrap();
    for beat in beats(2.0, 14.9) {
        let difference = after.value_at(beat).unwrap() - old.value_at(beat).unwrap();
        assert!(difference.abs() < 1e-9, "{beat}");
    }
    assert!(after.points.contains(&AutomationPoint {
        beat: 10.0,
        value: -5.0
    }));
}

/// Somebody shakes the fader for five minutes, at the highest tempo.
#[test]
fn a_lane_never_gets_too_long() {
    let beats_per_step = seconds_to_beats(WRITE_INTERVAL, MAX_BPM);
    let mut pass = AutomationPass::new(lane(GAIN, &[]), 0.0, range(), 0.0, 0.0);
    let value = |step: u32| f64::from(step * 7_919 % 61) - 60.0;
    for step in 1..=15_000 {
        pass.write(f64::from(step) * beats_per_step, value(step));
        assert!(pass.line.points.len() <= MAX_POINTS_PER_LANE);
    }
    let after = pass.finish().unwrap().unwrap();
    let count = after.points.len();
    assert!((2..=MAX_POINTS_PER_LANE).contains(&count), "{count}");

    // There is hardly any room left, so the pass has to do with a few points.
    let full: Vec<(f64, f64)> = (0..MAX_POINTS_PER_LANE - 5)
        .map(|index| (100.0 + index as f64, 0.0))
        .collect();
    let value = |beat: f64| -10.0 + 5.0 * (beat * 3.0).sin();
    let after = written(lane(GAIN, &full), 0.0, 10.0, 90.0, value);
    assert!(after.points.len() <= MAX_POINTS_PER_LANE);
    assert!(after.value_at(50.0).unwrap() < -3.0);

    let full: Vec<(f64, f64)> = (0..MAX_POINTS_PER_LANE)
        .map(|index| (100.0 + index as f64, 0.0))
        .collect();
    let mut pass = AutomationPass::new(lane(GAIN, &full), 0.0, range(), 10.0, -10.0);
    pass.write(20.0, -10.0);
    assert_eq!(pass.finish(), Err(AutomationError::TooManyPoints));
}
