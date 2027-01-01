//! Writes automation: turns the movements of a control into points of a lane.
//!
//! An [`AutomationPass`] gets the value of a parameter every [`WRITE_INTERVAL`], for as long as it is
//! being written. It replaces what the lane had in the stretch of time that it has gone through, and
//! nothing else:
//!
//! - At the beginning and at the end of the stretch, a second point at the same beat keeps the curve
//!   outside exactly as it was. So the value jumps there, if it has to.
//! - A lane without any points counts as a straight line at the value that the user had set before.
//!
//! # Thinning
//!
//! Most of the values are not needed: a fader that rests is a straight line, and so is one that moves
//! evenly. A point is only written where the line from the last point to the newest value would miss any of
//! the values in between by more than [`TOLERANCE`] of the whole range, which is about 0.13 dB for a
//! fader. All values are taken into account without keeping them: each one narrows down how steep the line
//! may be.
//!
//! A parameter with steps has none of that. It gets two points at the same beat wherever it changes, so
//! that it never goes through the steps in between.
//!
//! If a lane gets too long, the tolerance of the pass is doubled, as often as it takes.
//!
//! # Jumps
//!
//! When the loop starts over, or the playhead is moved, the stretch ends and another one begins, see
//! [`AutomationPass::jump`]. All of them belong to the same pass. A loop overwrites what its last round has
//! written.

use super::{
    AutomationError, AutomationLane, AutomationPoint, AutomationTarget, MAX_POINTS_PER_LANE,
};

/// How often a value is taken, in seconds of the arrangement.
pub const WRITE_INTERVAL: f64 = 0.02;

/// By how much the curve may miss a value, as a part of the whole range.
pub const TOLERANCE: f64 = 0.002;

/// Beats that are closer together than this are the same. Far less than a sample.
const SAME_BEAT: f64 = 1e-9;

/// The values that a parameter can have.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ValueRange {
    pub min: f64,
    pub max: f64,
    /// Whether only whole numbers are valid.
    pub stepped: bool,
    /// Whether equal ratios are equally far apart. All values are above zero then.
    pub logarithmic: bool,
}

impl ValueRange {
    /// `None` for parameters of plugins, because only the plugin knows.
    pub fn of(target: AutomationTarget) -> Option<Self> {
        let (min, max) = target.range()?;
        let info = target.instrument_param();
        Some(Self {
            min,
            max,
            stepped: info.is_some_and(|info| info.stepped),
            logarithmic: info.is_some_and(|info| info.logarithmic),
        })
    }

    fn limited(&self, value: f64) -> f64 {
        // Unlike `clamp`, this cannot panic if a plugin reports an invalid range.
        value.max(self.min).min(self.max)
    }

    /// How far a value is on the way from the lowest to the highest one. Automation is a straight line on
    /// this scale.
    fn part(&self, value: f64) -> f64 {
        let part = match self.logarithmic {
            true => (value / self.min).ln() / (self.max / self.min).ln(),
            false => (value - self.min) / (self.max - self.min),
        };
        // Some plugins have parameters with a single value.
        if part.is_finite() { part } else { 0.0 }
    }
}

/// The automation of one parameter while it is being written.
#[derive(Debug, Clone)]
pub struct AutomationPass {
    /// Together with all stretches that have ended.
    lane: AutomationLane,
    /// What applies to a lane without any points.
    manual: f64,
    range: ValueRange,
    line: Line,
    has_changed: bool,
    /// Whether there was no room for a stretch, however few points it took.
    is_full: bool,
}

impl AutomationPass {
    /// Begins at a beat with the `value` of the parameter. `manual` is the one that the user had set before.
    pub fn new(
        lane: AutomationLane,
        manual: f64,
        range: ValueRange,
        beat: f64,
        value: f64,
    ) -> Self {
        Self {
            lane,
            manual,
            range,
            line: Line::new(beat, range.limited(value), range),
            has_changed: false,
            is_full: false,
        }
    }

    /// The value at a later beat than the last one. Any other beat is ignored.
    pub fn write(&mut self, beat: f64, value: f64) {
        self.line.add(beat, self.range.limited(value));
    }

    /// Ends the stretch with the last value, and begins another one somewhere else.
    pub fn jump(&mut self, beat: f64, value: f64) {
        let line = Line::new(beat, self.range.limited(value), self.range);
        let line = std::mem::replace(&mut self.line, line);
        self.add(line);
    }

    /// The lane as it is so far. It may have a few more points than are allowed.
    pub fn lane(&self) -> AutomationLane {
        match self.line.has_length() {
            true => self.with(&self.line.points()),
            false => self.lane.clone(),
        }
    }

    /// Ends the pass and returns the lane, or `None` if no time has passed. Fails if there is no room for it.
    pub fn finish(mut self) -> Result<Option<AutomationLane>, AutomationError> {
        self.add(self.line.clone());
        if self.is_full {
            return Err(AutomationError::TooManyPoints);
        }
        Ok(self.has_changed.then_some(self.lane))
    }

    fn add(&mut self, mut line: Line) {
        if !line.has_length() {
            return;
        }
        loop {
            let lane = self.with(&line.points());
            if lane.points.len() <= MAX_POINTS_PER_LANE {
                self.lane = lane;
                self.has_changed = true;
                return;
            }
            // Anything would be within it by now.
            if line.tolerance > 1.0 {
                self.is_full = true;
                return;
            }
            line.thin_out();
        }
    }

    /// The lane with other points from the first to the last one of these.
    fn with(&self, points: &[AutomationPoint]) -> AutomationLane {
        let old = &self.lane;
        let (Some(first), Some(last)) = (points.first(), points.last()) else {
            return old.clone();
        };
        let value_before = value_before(old, first.beat).unwrap_or(self.manual);
        let value_after = old.value_at(last.beat).unwrap_or(self.manual);
        let is_same =
            |a: f64, b: f64| (self.range.part(a) - self.range.part(b)).abs() < TOLERANCE * 1e-3;

        let is_before = |point: &&AutomationPoint| point.beat < first.beat;
        let mut new: Vec<AutomationPoint> = old.points.iter().filter(is_before).copied().collect();
        if first.beat > 0.0 && !is_same(value_before, first.value) {
            new.push(AutomationPoint {
                value: value_before,
                ..*first
            });
        }
        new.extend(points);
        if !is_same(value_after, last.value) {
            new.push(AutomationPoint {
                value: value_after,
                ..*last
            });
        }
        new.extend(old.points.iter().filter(|point| point.beat > last.beat));
        AutomationLane {
            points: new,
            ..*old
        }
    }
}

/// The value that a curve arrives with at a beat. Different from [`AutomationLane::value_at`] if it jumps
/// there.
fn value_before(lane: &AutomationLane, beat: f64) -> Option<f64> {
    let next = lane.points.partition_point(|point| point.beat < beat);
    match lane.points.get(next) {
        Some(point) if point.beat == beat => Some(lane.target.limited(point.value)),
        _ => lane.value_at(beat),
    }
}

/// The points of a stretch of time without a jump, as few as possible.
#[derive(Debug, Clone)]
struct Line {
    /// The ones that are certain. There is always one.
    points: Vec<AutomationPoint>,
    /// The newest value.
    last: AutomationPoint,
    range: ValueRange,
    tolerance: f64,
    /// How steep the line that begins at the last certain point may be. Otherwise, it would miss one of the
    /// values that came after that.
    steepness: (f64, f64),
}

const ANY: (f64, f64) = (f64::NEG_INFINITY, f64::INFINITY);

impl Line {
    fn new(beat: f64, value: f64, range: ValueRange) -> Self {
        let first = AutomationPoint { beat, value };
        Self {
            points: vec![first],
            last: first,
            range,
            tolerance: TOLERANCE,
            steepness: ANY,
        }
    }

    fn has_length(&self) -> bool {
        let first = self.points.first();
        first.is_some_and(|first| self.last.beat > first.beat + SAME_BEAT)
    }

    /// All points including the newest one.
    fn points(&self) -> Vec<AutomationPoint> {
        let mut points = self.points.clone();
        if points.last() != Some(&self.last) {
            points.push(self.last);
        }
        points
    }

    fn add(&mut self, beat: f64, value: f64) {
        let new = AutomationPoint { beat, value };
        if beat <= self.last.beat + SAME_BEAT {
            return;
        }
        if self.range.stepped {
            if value != self.last.value {
                self.keep(AutomationPoint { beat, ..self.last });
                self.points.push(new);
            }
            self.last = new;
            return;
        }
        let steepness = self.steepness_to(&new, 0.0);
        if !(self.steepness.0..=self.steepness.1).contains(&steepness) {
            self.keep(self.last);
            self.steepness = ANY;
        }
        let (lowest, highest) = self.steepness;
        self.steepness = (
            lowest.max(self.steepness_to(&new, -self.tolerance)),
            highest.min(self.steepness_to(&new, self.tolerance)),
        );
        self.last = new;
    }

    fn keep(&mut self, point: AutomationPoint) {
        if self.points.last() != Some(&point) {
            self.points.push(point);
        }
        while self.points.len() >= MAX_POINTS_PER_LANE && self.tolerance <= 1.0 {
            self.thin_out();
        }
    }

    /// How steep the line from the last certain point to a value is, if that is off by a part of the range.
    fn steepness_to(&self, to: &AutomationPoint, off: f64) -> f64 {
        let from = self.points.last().unwrap_or(&self.last);
        (self.range.part(to.value) + off - self.range.part(from.value)) / (to.beat - from.beat)
    }

    /// Takes points out by being less exact than until now.
    fn thin_out(&mut self) {
        self.tolerance *= 2.0;
        if self.range.stepped {
            return self.skip_steps();
        }
        let mut points = self.points.iter();
        let Some(first) = points.next() else {
            return;
        };
        let mut thinner = Self {
            tolerance: self.tolerance,
            ..Self::new(first.beat, first.value, self.range)
        };
        for point in points {
            thinner.add(point.beat, point.value);
        }
        self.points = thinner.points();
    }

    /// Leaves out every other change, but not the last one.
    fn skip_steps(&mut self) {
        let Some(first) = self.points.first().copied() else {
            return;
        };
        // The second one of two points at the same beat.
        let changes: Vec<AutomationPoint> =
            self.points.iter().skip(2).step_by(2).copied().collect();
        let mut points = vec![first];
        let mut value = first.value;
        for change in changes.iter().rev().step_by(2).rev() {
            points.push(AutomationPoint { value, ..*change });
            points.push(*change);
            value = change.value;
        }
        self.points = points;
    }
}

#[cfg(test)]
mod tests;
