//! Automation: curves that change a parameter over time.
//!
//! An [`AutomationLane`] belongs to one parameter, its [`AutomationTarget`], and consists of
//! points with straight lines in between. Lanes are part of the
//! [`Arrangement`], are edited with [`EditCommand`](crate::edit::EditCommand)s, and are
//! evaluated by the [`mixer`](crate::mixer) while it renders.
//!
//! # Automation and manual values
//!
//! While playing, a lane with at least one point replaces the value that the user has
//! set by hand. Moving the fader then only changes what comes back later. As soon as playback
//! stops, or the lane is turned off or removed, the value set by hand applies again. Mute and
//! solo are not affected: a silent track stays silent.
//!
//! # Writing
//!
//! Automation can be drawn, or recorded while playing by moving the control of the parameter. The
//! [`AutomationMode`] of a lane decides when that happens. In the meantime, the parameter has the value that
//! is being written, which is the one set by hand, and the lane does not have a say. The control thread
//! writes, see [`write`]. The audio thread only ever reads lanes, and does not get those that are being
//! written.

pub mod write;

use std::fmt;

use serde_derive::{Deserialize, Serialize};

use crate::arrangement::Arrangement;
use crate::instrument::{InstrumentKind, InstrumentParamInfo, plugin_param_place};
use crate::mixer::{MAX_DB, PluginPlace, SILENCE_DB, StripId};

/// The limits of automation. They keep the time and the memory that a snapshot needs within
/// bounds.
pub const MAX_AUTOMATION_LANES: usize = 128;
pub const MAX_POINTS_PER_LANE: usize = 1024;

/// A parameter that can be automated.
///
/// Values are in the unit that the user sees: decibels for gains and sends, -1 (left) to 1
/// (right) for pans, the values in [`InstrumentParamInfo`] for instruments, and the plugin's own
/// values for its parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum AutomationTarget {
    MasterGain,
    TrackGain(u64),
    TrackPan(u64),
    TrackSendLevel {
        track_id: u64,
        bus_id: u64,
    },
    BusGain(u64),
    BusPan(u64),
    /// A parameter of an effect. The slot is that of the [`Effect`](crate::mixer::Effect).
    TrackPluginParam {
        track_id: u64,
        #[serde(default)]
        slot: u32,
        param_id: u32,
    },
    BusPluginParam {
        bus_id: u64,
        #[serde(default)]
        slot: u32,
        param_id: u32,
    },
    /// A parameter of the instrument of a track.
    InstrumentParam {
        track_id: u64,
        param_id: u32,
    },
}

impl AutomationTarget {
    pub fn gain(strip: StripId) -> Self {
        match strip {
            StripId::Track(id) | StripId::Instrument(id) => Self::TrackGain(id),
            StripId::Bus(id) => Self::BusGain(id),
        }
    }

    pub fn pan(strip: StripId) -> Self {
        match strip {
            StripId::Track(id) | StripId::Instrument(id) => Self::TrackPan(id),
            StripId::Bus(id) => Self::BusPan(id),
        }
    }

    pub fn param(place: impl Into<PluginPlace>, param_id: u32) -> Self {
        let PluginPlace { strip, slot } = place.into();
        match strip {
            StripId::Track(track_id) => Self::TrackPluginParam {
                track_id,
                slot,
                param_id,
            },
            StripId::Bus(bus_id) => Self::BusPluginParam {
                bus_id,
                slot,
                param_id,
            },
            StripId::Instrument(track_id) => Self::InstrumentParam { track_id, param_id },
        }
    }

    /// The track or bus that the parameter belongs to. `None` for the master.
    pub fn strip(self) -> Option<StripId> {
        match self {
            Self::MasterGain => None,
            Self::TrackGain(track_id)
            | Self::TrackPan(track_id)
            | Self::TrackSendLevel { track_id, .. }
            | Self::TrackPluginParam { track_id, .. }
            | Self::InstrumentParam { track_id, .. } => Some(StripId::Track(track_id)),
            Self::BusGain(bus_id) | Self::BusPan(bus_id) | Self::BusPluginParam { bus_id, .. } => {
                Some(StripId::Bus(bus_id))
            }
        }
    }

    /// The place of the plugin and the ID of the parameter, if it is one of an effect.
    pub fn plugin_param(self) -> Option<(PluginPlace, u32)> {
        match self {
            Self::TrackPluginParam {
                track_id,
                slot,
                param_id,
            } => Some((PluginPlace::new(StripId::Track(track_id), slot), param_id)),
            Self::BusPluginParam {
                bus_id,
                slot,
                param_id,
            } => Some((PluginPlace::new(StripId::Bus(bus_id), slot), param_id)),
            _ => None,
        }
    }

    /// Whether it is a parameter of the effect or the instrument at a place.
    pub fn is_param_of(self, place: PluginPlace) -> bool {
        match place.instrument_of() {
            Some(track_id) => self.is_of_instrument(track_id),
            None => self.plugin_param().is_some_and(|(owner, _)| owner == place),
        }
    }

    /// Whether the parameter is gone together with a bus. That includes the sends to it.
    pub fn needs_bus(self, id: u64) -> bool {
        match self {
            Self::TrackSendLevel { bus_id, .. } => bus_id == id,
            other => other.strip() == Some(StripId::Bus(id)),
        }
    }

    /// Whether it is a parameter of the instrument of a track.
    pub fn is_of_instrument(self, id: u64) -> bool {
        matches!(self, Self::InstrumentParam { track_id, .. } if track_id == id)
    }

    /// The track and the place of the parameter in the plugin's own order, if it is one of an
    /// instrument that is a plugin.
    pub fn instrument_plugin_param(self) -> Option<(u64, usize)> {
        match self {
            Self::InstrumentParam { track_id, param_id } => {
                Some((track_id, plugin_param_place(param_id)?))
            }
            _ => None,
        }
    }

    /// What is known about the parameter, if it is one of an instrument of the program itself.
    pub fn instrument_param(self) -> Option<&'static InstrumentParamInfo> {
        match self {
            Self::InstrumentParam { param_id, .. } => {
                InstrumentKind::of_param(param_id).map(|(_, info)| info)
            }
            _ => None,
        }
    }

    /// The lowest and highest value. `None` for parameters of plugins, because only the
    /// plugin knows. Those are limited before the plugin gets them.
    pub fn range(self) -> Option<(f64, f64)> {
        match self {
            Self::MasterGain
            | Self::TrackGain(_)
            | Self::BusGain(_)
            | Self::TrackSendLevel { .. } => Some((SILENCE_DB.into(), MAX_DB.into())),
            Self::TrackPan(_) | Self::BusPan(_) => Some((-1.0, 1.0)),
            Self::InstrumentParam { .. } => {
                self.instrument_param().map(|info| (info.min, info.max))
            }
            Self::TrackPluginParam { .. } | Self::BusPluginParam { .. } => None,
        }
    }

    /// Limits a value to the valid range.
    pub fn limited(self, value: f64) -> f64 {
        match self.range() {
            Some((min, max)) => value.max(min).min(max),
            None => value,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AutomationPoint {
    pub beat: f64,
    pub value: f64,
}

/// What happens to a lane while playing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
pub enum AutomationMode {
    /// Nothing. The value set by hand applies.
    Off,
    /// The parameter follows it.
    #[default]
    Read,
    /// The same, but it is written while the user drags the control of the parameter.
    Touch,
    /// It is written from the moment on at which the user moves the control for the first time.
    Latch,
    /// It is written all the time, whether anybody moves the control or not.
    Write,
}

impl AutomationMode {
    /// In the order to offer them.
    pub const ALL: [Self; 5] = [Self::Off, Self::Read, Self::Touch, Self::Latch, Self::Write];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Read => "Read",
            Self::Touch => "Touch",
            Self::Latch => "Latch",
            Self::Write => "Write",
        }
    }

    /// Whether moving the control while playing writes to the lane.
    pub fn writes(self) -> bool {
        matches!(self, Self::Touch | Self::Latch | Self::Write)
    }
}

/// The automation of one parameter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "SavedLane", into = "SavedLane")]
pub struct AutomationLane {
    pub target: AutomationTarget,
    /// In the order of their beats. Two can be at the same beat, which makes the value jump.
    pub points: Vec<AutomationPoint>,
    pub mode: AutomationMode,
}

/// A lane in a project file. Until version 0.7, it could only be on or off. The same is written for those
/// two modes, and older versions read all others as being on, which comes closest.
#[derive(Serialize, Deserialize)]
#[serde(rename = "AutomationLane")]
struct SavedLane {
    target: AutomationTarget,
    points: Vec<AutomationPoint>,
    enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<AutomationMode>,
}

impl From<SavedLane> for AutomationLane {
    fn from(saved: SavedLane) -> Self {
        Self {
            target: saved.target,
            points: saved.points,
            mode: match (saved.enabled, saved.mode) {
                (false, _) => AutomationMode::Off,
                (true, mode) => mode.unwrap_or_default(),
            },
        }
    }
}

impl From<AutomationLane> for SavedLane {
    fn from(lane: AutomationLane) -> Self {
        Self {
            target: lane.target,
            points: lane.points,
            enabled: lane.mode != AutomationMode::Off,
            mode: Some(lane.mode).filter(|mode| mode.writes()),
        }
    }
}

impl AutomationLane {
    pub fn new(target: AutomationTarget) -> Self {
        Self {
            target,
            points: Vec::new(),
            mode: AutomationMode::default(),
        }
    }

    /// Whether the parameter follows it while playing, unless it is being written.
    pub fn is_active(&self) -> bool {
        self.mode != AutomationMode::Off && !self.points.is_empty()
    }

    /// The value at a beat, on a straight line between the points around it. For parameters with a
    /// logarithmic scale, that is a line on this scale, so a frequency changes by the same number
    /// of octaves in the same time. Before the first
    /// point and after the last one, it stays at the value of that point. `None` without any
    /// points.
    ///
    /// The audio thread uses this: it does not allocate, lock or panic.
    pub fn value_at(&self, beat: f64) -> Option<f64> {
        let next = self.points.partition_point(|point| point.beat <= beat);
        let before = next.checked_sub(1).and_then(|index| self.points.get(index));
        let value = match (before, self.points.get(next)) {
            (Some(a), Some(b)) => {
                // `b` is after `beat` and `a` is not, so there is a distance.
                let part = (beat - a.beat) / (b.beat - a.beat);
                let [from, to] = [a.value, b.value].map(|value| self.target.limited(value));
                match self.target.instrument_param() {
                    // Above zero, because their lowest values are.
                    Some(info) if info.logarithmic => from * (to / from).powf(part),
                    _ => a.value + (b.value - a.value) * part,
                }
            }
            (Some(only), None) | (None, Some(only)) => only.value,
            (None, None) => return None,
        };
        Some(self.target.limited(value))
    }

    /// Adds a point, after those at the same beat.
    pub(crate) fn add_point(&mut self, beat: f64, value: f64) -> Result<(), AutomationError> {
        let point = self.valid_point(beat, value)?;
        if self.points.len() >= MAX_POINTS_PER_LANE {
            return Err(AutomationError::TooManyPoints);
        }
        let index = self.index_for(point.beat);
        self.points.insert(index, point);
        Ok(())
    }

    /// Where a point at a beat is added.
    pub(crate) fn index_for(&self, beat: f64) -> usize {
        self.points.partition_point(|point| point.beat <= beat)
    }

    /// Moves a point, but not past the ones next to it. So it keeps its index.
    pub(crate) fn move_point(
        &mut self,
        index: usize,
        beat: f64,
        value: f64,
    ) -> Result<(), AutomationError> {
        let point = self.valid_point(beat, value)?;
        let beat = self.limited_beat(index, point.beat);
        let place = self.points.get_mut(index);
        *place.ok_or(AutomationError::PointNotFound)? = AutomationPoint { beat, ..point };
        Ok(())
    }

    /// The nearest beat that a point can be moved to.
    pub fn limited_beat(&self, index: usize, beat: f64) -> f64 {
        let before = index
            .checked_sub(1)
            .and_then(|index| self.points.get(index));
        let after = self.points.get(index + 1);
        let earliest = before.map_or(0.0, |point| point.beat);
        let latest = after.map_or(f64::INFINITY, |point| point.beat);
        beat.min(latest).max(earliest)
    }

    fn valid_point(&self, beat: f64, value: f64) -> Result<AutomationPoint, AutomationError> {
        if beat.is_finite() && value.is_finite() {
            Ok(AutomationPoint {
                beat: beat.max(0.0),
                value: self.target.limited(value),
            })
        } else {
            Err(AutomationError::InvalidValue)
        }
    }
}

/// Why automation cannot be changed like that. Everything stays as it is then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomationError {
    TooManyLanes,
    /// In a single lane.
    TooManyPoints,
    LaneNotFound,
    PointNotFound,
    /// The track, bus, send or plugin does not exist.
    TargetNotFound,
    /// Not a number.
    InvalidValue,
}

impl fmt::Display for AutomationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManyLanes => write!(
                f,
                "there can be at most {MAX_AUTOMATION_LANES} automated parameters"
            ),
            Self::TooManyPoints => write!(
                f,
                "an automation lane can have at most {MAX_POINTS_PER_LANE} points"
            ),
            Self::LaneNotFound => write!(f, "the parameter is not automated"),
            Self::PointNotFound => write!(f, "the automation point does not exist any more"),
            Self::TargetNotFound => write!(f, "the parameter does not exist"),
            Self::InvalidValue => write!(f, "the value is not valid"),
        }
    }
}

impl std::error::Error for AutomationError {}

impl Arrangement {
    pub fn lane(&self, target: AutomationTarget) -> Option<&AutomationLane> {
        self.automation.iter().find(|lane| lane.target == target)
    }

    pub(crate) fn lane_mut(
        &mut self,
        target: AutomationTarget,
    ) -> Result<&mut AutomationLane, AutomationError> {
        let mut lanes = self.automation.iter_mut();
        let lane = lanes.find(|lane| lane.target == target);
        lane.ok_or(AutomationError::LaneNotFound)
    }

    /// Whether what a target belongs to exists. Whether a plugin really has a parameter with
    /// this ID is up to the plugin.
    pub fn has_target(&self, target: AutomationTarget) -> bool {
        use AutomationTarget::{
            BusGain, BusPan, BusPluginParam, InstrumentParam, MasterGain, TrackGain, TrackPan,
            TrackPluginParam, TrackSendLevel,
        };
        match target {
            MasterGain => true,
            TrackGain(id) | TrackPan(id) => self.track(id).is_some(),
            BusGain(id) | BusPan(id) => self.bus(id).is_some(),
            TrackSendLevel { track_id, bus_id } => {
                let track = self.track(track_id);
                track.is_some_and(|track| track.send(bus_id).is_some())
            }
            TrackPluginParam { .. } | BusPluginParam { .. } => {
                let effect = target.plugin_param();
                effect.is_some_and(|(place, _)| self.effect(place).is_some())
            }
            InstrumentParam { track_id, param_id } => {
                let instrument = self.track(track_id).and_then(|track| track.instrument);
                instrument.is_some_and(|instrument| match instrument {
                    // As with effects, only the plugin knows how many it has.
                    InstrumentKind::Plugin => plugin_param_place(param_id).is_some(),
                    kind => kind.params().iter().any(|info| info.id == param_id),
                })
            }
        }
    }

    /// Adds a lane, or replaces the one of the same parameter.
    pub(crate) fn put_lane(&mut self, lane: AutomationLane) -> Result<(), AutomationError> {
        if !self.has_target(lane.target) {
            return Err(AutomationError::TargetNotFound);
        }
        if lane.points.len() > MAX_POINTS_PER_LANE {
            return Err(AutomationError::TooManyPoints);
        }
        let lanes = &mut self.automation;
        let is_full = lanes.len() >= MAX_AUTOMATION_LANES;
        let index = lanes.partition_point(|other| other.target < lane.target);
        let same = lanes.get_mut(index);
        match same.filter(|other| other.target == lane.target) {
            Some(same) => *same = lane,
            None if is_full => return Err(AutomationError::TooManyLanes),
            None => lanes.insert(index, lane),
        }
        Ok(())
    }

    pub(crate) fn remove_lane(&mut self, target: AutomationTarget) -> Result<(), AutomationError> {
        self.lane_mut(target)?;
        self.remove_automation(|other| other == target);
        Ok(())
    }

    /// Lets lanes belong to other parameters. Those without a target are removed, and so is a lane
    /// whose new parameter has one already.
    pub fn change_automation_targets(
        &mut self,
        change: impl Fn(AutomationTarget) -> Option<AutomationTarget>,
    ) {
        let mut lanes: Vec<AutomationLane> = Vec::with_capacity(self.automation.len());
        for mut lane in std::mem::take(&mut self.automation) {
            if let Some(target) = change(lane.target)
                && lanes.iter().all(|other| other.target != target)
            {
                lane.target = target;
                lanes.push(lane);
            }
        }
        lanes.sort_by_key(|lane| lane.target);
        self.automation = lanes;
    }

    /// Removes the lanes of all targets that `gone` applies to.
    pub fn remove_automation(&mut self, gone: impl Fn(AutomationTarget) -> bool) {
        self.automation.retain(|lane| !gone(lane.target));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{EditCommand, EditError};
    use crate::instrument::InstrumentKind;
    use crate::undo::UndoStack;

    use AutomationTarget::{BusGain, MasterGain, TrackGain, TrackPan, TrackSendLevel};

    /// Two tracks and a bus that the first one sends to. The first track and the bus have a
    /// plugin.
    fn arrangement() -> Arrangement {
        let plugin = || crate::plugin::PluginDescriptor {
            format: crate::plugin::PluginFormat::Clap,
            id: "p".into(),
            name: "P".into(),
            vendor: String::new(),
            version: String::new(),
            path: "p.clap".into(),
            is_instrument: false,
        };
        let mut arrangement = Arrangement::default();
        arrangement.add_track(1);
        arrangement.add_track(2);
        arrangement.add_bus(1, "").unwrap();
        arrangement.add_send(1, 1).unwrap();
        for strip in [StripId::Track(1), StripId::Bus(1)] {
            arrangement.add_effect(strip, plugin()).unwrap();
        }
        arrangement
    }

    fn lane(target: AutomationTarget, points: &[(f64, f64)]) -> AutomationLane {
        let points = points.iter();
        AutomationLane {
            target,
            points: points
                .map(|(beat, value)| AutomationPoint {
                    beat: *beat,
                    value: *value,
                })
                .collect(),
            mode: AutomationMode::Read,
        }
    }

    fn add(target: AutomationTarget, beat: f64, value: f64) -> EditCommand {
        EditCommand::AddAutomationPoint {
            target,
            beat,
            value,
        }
    }

    fn points(arrangement: &Arrangement, target: AutomationTarget) -> Vec<(f64, f64)> {
        let lane = arrangement.lane(target);
        let points = lane.map_or(&[][..], |lane| &lane.points).iter();
        points.map(|point| (point.beat, point.value)).collect()
    }

    /// The parameters of an instrument belong to it. Another one begins with its defaults.
    #[test]
    fn automation_goes_with_the_instrument() {
        use crate::instrument::synth::CUTOFF;
        let mut arrangement = arrangement();
        let target = |track_id| AutomationTarget::InstrumentParam {
            track_id,
            param_id: CUTOFF,
        };
        let add = |arrangement: &mut Arrangement, track_id| {
            add(target(track_id), 0.0, 500.0).apply(arrangement)
        };
        // Without an instrument, there is no such parameter.
        assert!(add(&mut arrangement, 1).is_err());
        for track_id in [1, 2] {
            assert!(arrangement.set_instrument(track_id, Some(InstrumentKind::Synth)));
            add(&mut arrangement, track_id).unwrap();
        }
        assert!(arrangement.tracks[0].instrument_params.set(CUTOFF, 900.0));
        // The same one again is no change.
        assert!(!arrangement.set_instrument(1, Some(InstrumentKind::Synth)));
        assert_eq!(arrangement.tracks[0].instrument_params.cutoff, 900.0);
        assert!(arrangement.set_instrument(1, None));
        assert!(arrangement.tracks[0].instrument_params.is_default());
        assert!(arrangement.lane(target(1)).is_none() && arrangement.lane(target(2)).is_some());
        assert!(!arrangement.set_instrument(99, None));
    }

    /// A frequency changes by the same number of octaves in the same time.
    #[test]
    fn frequencies_are_on_straight_lines_in_octaves() {
        use crate::instrument::synth::{CUTOFF, GAIN, WAVEFORM};
        let target = |param_id| AutomationTarget::InstrumentParam {
            track_id: 1,
            param_id,
        };
        let curve = lane(target(CUTOFF), &[(0.0, 100.0), (4.0, 1_600.0)]);
        for (beat, expected) in [(0.0, 100.0), (1.0, 200.0), (2.0, 400.0), (3.0, 800.0)] {
            assert!((curve.value_at(beat).unwrap() - expected).abs() < 1e-9);
        }
        // Everything else changes evenly, and stays within its range.
        let curve = lane(target(GAIN), &[(0.0, 0.0), (4.0, 1.0)]);
        assert_eq!(curve.value_at(1.0), Some(0.25));
        let curve = lane(target(WAVEFORM), &[(0.0, -5.0), (4.0, 99.0)]);
        assert_eq!(
            (curve.value_at(0.0), curve.value_at(9.0)),
            (Some(0.0), Some(3.0))
        );
        assert_eq!(target(CUTOFF).range(), Some((20.0, 20_000.0)));
        assert_eq!(target(99).range(), None);
    }

    #[test]
    fn values_are_on_straight_lines_between_the_points() {
        let curve = lane(MasterGain, &[(2.0, -12.0), (4.0, 0.0), (8.0, -6.0)]);
        for (beat, expected) in [
            // Before the first point and after the last one.
            (0.0, -12.0),
            (2.0, -12.0),
            (100.0, -6.0),
            (8.0, -6.0),
            // In between.
            (2.5, -9.0),
            (3.0, -6.0),
            (4.0, 0.0),
            (5.0, -1.5),
            (6.0, -3.0),
        ] {
            assert_eq!(curve.value_at(beat), Some(expected), "{beat}");
        }
        assert_eq!(lane(MasterGain, &[(3.0, -1.0)]).value_at(0.0), Some(-1.0));
        assert_eq!(AutomationLane::new(MasterGain).value_at(0.0), None);
    }

    #[test]
    fn two_points_at_the_same_beat_are_a_jump() {
        let curve = lane(TrackPan(1), &[(0.0, -1.0), (4.0, -1.0), (4.0, 1.0)]);
        assert_eq!(curve.value_at(3.999), Some(-1.0));
        assert_eq!(curve.value_at(4.0), Some(1.0));
    }

    #[test]
    fn values_stay_within_the_range_of_their_target() {
        let (loud, silent) = (f64::from(MAX_DB), f64::from(SILENCE_DB));
        let gains = [
            MasterGain,
            TrackGain(1),
            BusGain(1),
            TrackSendLevel {
                track_id: 1,
                bus_id: 1,
            },
        ];
        for target in gains {
            assert_eq!(
                (target.limited(99.0), target.limited(-99.0)),
                (loud, silent)
            );
        }
        for strip in [StripId::Track(1), StripId::Bus(1)] {
            let pan = AutomationTarget::pan(strip);
            assert_eq!((pan.limited(-3.0), pan.limited(3.0)), (-1.0, 1.0));
            // Only the plugin knows its range.
            assert_eq!(AutomationTarget::param(strip, 7).limited(440.0), 440.0);
        }
        // Even if a lane from elsewhere has other values.
        assert_eq!(lane(TrackPan(1), &[(0.0, 5.0)]).value_at(0.0), Some(1.0));

        let mut arrangement = arrangement();
        add(TrackGain(1), -4.0, 99.0)
            .apply(&mut arrangement)
            .unwrap();
        assert_eq!(points(&arrangement, TrackGain(1)), [(0.0, loud)]);
        for (beat, value) in [(f64::NAN, 0.0), (0.0, f64::INFINITY)] {
            let result = add(TrackGain(1), beat, value).apply(&mut arrangement);
            let expected = EditError::Automation(AutomationError::InvalidValue);
            assert_eq!(result, Err(expected));
        }
    }

    #[test]
    fn targets_know_what_they_belong_to() {
        let send = TrackSendLevel {
            track_id: 1,
            bus_id: 2,
        };
        assert_eq!(send.strip(), Some(StripId::Track(1)));
        assert!(send.needs_bus(2) && !send.needs_bus(1));
        assert!(BusGain(2).needs_bus(2) && !TrackGain(2).needs_bus(2));
        let param = AutomationTarget::param(StripId::Bus(2), 9);
        assert!(param.needs_bus(2));
        assert_eq!(param.plugin_param(), Some((StripId::Bus(2).into(), 9)));
        assert_eq!(
            (MasterGain.strip(), MasterGain.plugin_param()),
            (None, None)
        );

        let arrangement = arrangement();
        assert!(!arrangement.has_target(send) && arrangement.has_target(TrackPan(2)));
        assert!(!arrangement.has_target(TrackPan(3)) && !arrangement.has_target(BusGain(2)));
        let has_param = |strip| arrangement.has_target(AutomationTarget::param(strip, 0));
        assert!(has_param(StripId::Track(1)) && has_param(StripId::Bus(1)));
        assert!(!has_param(StripId::Track(2)));
    }

    /// Carries out every command, and undoes and redoes all of them.
    #[test]
    fn every_command_can_be_undone_exactly() {
        let mut arrangement = arrangement();
        let mut history = UndoStack::default();
        let send = TrackSendLevel {
            track_id: 1,
            bus_id: 1,
        };
        let param = AutomationTarget::param(StripId::Track(1), 3);
        let target = TrackGain(1);
        let move_to = |index, beat, value| EditCommand::MoveAutomationPoint {
            target,
            index,
            beat,
            value,
        };
        type Points<'a> = &'a [(f64, f64)];
        let steps: [(EditCommand, Points); 13] = [
            (add(target, 4.0, -6.0), &[(4.0, -6.0)]),
            (add(target, 0.0, 0.0), &[(0.0, 0.0), (4.0, -6.0)]),
            // At the same beat as another one, and after it.
            (
                add(target, 0.0, -1.0),
                &[(0.0, 0.0), (0.0, -1.0), (4.0, -6.0)],
            ),
            (
                move_to(1, 2.0, -3.0),
                &[(0.0, 0.0), (2.0, -3.0), (4.0, -6.0)],
            ),
            // Not past its neighbours.
            (
                move_to(1, 9.0, -3.5),
                &[(0.0, 0.0), (4.0, -3.5), (4.0, -6.0)],
            ),
            (
                move_to(0, -5.0, 1.0),
                &[(0.0, 1.0), (4.0, -3.5), (4.0, -6.0)],
            ),
            (
                EditCommand::DeleteAutomationPoint { target, index: 1 },
                &[(0.0, 1.0), (4.0, -6.0)],
            ),
            (
                EditCommand::SetAutomationMode {
                    target,
                    mode: AutomationMode::Off,
                },
                &[(0.0, 1.0), (4.0, -6.0)],
            ),
            (add(send, 1.0, -10.0), &[(0.0, 1.0), (4.0, -6.0)]),
            (add(param, 1.0, 0.25), &[(0.0, 1.0), (4.0, -6.0)]),
            // Takes all lanes of the track along.
            (EditCommand::RemoveTrack { track_id: 1 }, &[]),
            (add(MasterGain, 1.0, -10.0), &[]),
            (
                EditCommand::DeleteAutomationPoint {
                    target: MasterGain,
                    index: 0,
                },
                &[],
            ),
        ];
        let mut states = vec![arrangement.clone()];
        for (command, expected) in &steps {
            history.push(command, &mut arrangement).unwrap();
            assert_eq!(points(&arrangement, target), *expected, "{command:?}");
            states.push(arrangement.clone());
        }
        // A lane without points is gone.
        assert!(arrangement.automation.is_empty());
        assert_eq!(states[10].automation.len(), 3);
        for _ in 0..2 {
            for state in states.iter().rev().skip(1) {
                assert!(history.undo(&mut arrangement).unwrap());
                assert_eq!(arrangement, *state);
            }
            assert!(!history.can_undo());
            for state in states.iter().skip(1) {
                assert!(history.redo(&mut arrangement).unwrap());
                assert_eq!(arrangement, *state);
            }
        }

        // Clearing a lane, which remembers that it was turned off.
        while arrangement.track(1).is_none() {
            history.undo(&mut arrangement).unwrap();
        }
        let before = arrangement.clone();
        let clear = EditCommand::ClearAutomationLane { target };
        history.push(&clear, &mut arrangement).unwrap();
        assert!(arrangement.lane(target).is_none());
        history.undo(&mut arrangement).unwrap();
        assert_eq!(arrangement, before);
        assert_eq!(arrangement.lane(target).unwrap().mode, AutomationMode::Off);
    }

    #[test]
    fn commands_that_change_nothing_are_no_steps() {
        let mut arrangement = arrangement();
        let mut history = UndoStack::default();
        add(MasterGain, 1.0, -3.0).apply(&mut arrangement).unwrap();
        for command in [
            EditCommand::MoveAutomationPoint {
                target: MasterGain,
                index: 0,
                beat: 1.0,
                value: -3.0,
            },
            EditCommand::SetAutomationMode {
                target: MasterGain,
                mode: AutomationMode::Read,
            },
        ] {
            history.push(&command, &mut arrangement).unwrap();
            assert!(!history.can_undo());
        }
    }

    #[test]
    fn what_does_not_exist_cannot_be_changed() {
        let mut arrangement = arrangement();
        let before = arrangement.clone();
        let missing = BusGain(5);
        let target = TrackGain(2);
        let mut check = |command: EditCommand, expected| {
            let expected = Err(EditError::Automation(expected));
            assert_eq!(command.apply(&mut arrangement), expected, "{command:?}");
            assert_eq!(arrangement, before);
        };
        check(add(missing, 0.0, 0.0), AutomationError::TargetNotFound);
        let index = 0;
        for command in [
            EditCommand::DeleteAutomationPoint { target, index },
            EditCommand::ClearAutomationLane { target },
            EditCommand::SetAutomationMode {
                target,
                mode: AutomationMode::Read,
            },
        ] {
            check(command, AutomationError::LaneNotFound);
        }
        add(target, 0.0, 0.0).apply(&mut arrangement).unwrap();
        for command in [
            EditCommand::DeleteAutomationPoint { target, index: 1 },
            EditCommand::MoveAutomationPoint {
                target,
                index: 1,
                beat: 0.0,
                value: 0.0,
            },
        ] {
            let expected = Err(EditError::Automation(AutomationError::PointNotFound));
            assert_eq!(command.apply(&mut arrangement), expected);
        }
    }

    #[test]
    fn lanes_and_points_are_limited() {
        let mut arrangement = arrangement();
        let limit = |command: EditCommand, arrangement: &mut Arrangement, expected, message| {
            let before = arrangement.clone();
            let error = command.apply(arrangement).unwrap_err();
            assert_eq!(error, EditError::Automation(expected));
            assert_eq!(error.to_string(), message);
            assert_eq!(*arrangement, before);
        };
        for index in 0..MAX_POINTS_PER_LANE {
            let command = add(MasterGain, index as f64, 0.0);
            command.apply(&mut arrangement).unwrap();
        }
        limit(
            add(MasterGain, 0.5, 0.0),
            &mut arrangement,
            AutomationError::TooManyPoints,
            "an automation lane can have at most 1024 points",
        );
        let params = 0..MAX_AUTOMATION_LANES as u32 - 1;
        for id in params {
            let target = AutomationTarget::param(StripId::Track(1), id);
            add(target, 0.0, 0.0).apply(&mut arrangement).unwrap();
        }
        assert_eq!(arrangement.automation.len(), MAX_AUTOMATION_LANES);
        let message = "there can be at most 128 automated parameters";
        let too_many = AutomationError::TooManyLanes;
        let one_more = add(TrackPan(2), 0.0, 0.0);
        limit(one_more.clone(), &mut arrangement, too_many, message);

        // A track with automation only comes back if there is room for it.
        let mut history = UndoStack::default();
        let remove = EditCommand::RemoveTrack { track_id: 1 };
        history.push(&remove, &mut arrangement).unwrap();
        assert_eq!(arrangement.automation.len(), 1);
        one_more.apply(&mut arrangement).unwrap();
        let full = arrangement.clone();
        let refused = history.undo(&mut arrangement).unwrap_err();
        assert_eq!(refused, EditError::Automation(too_many));
        assert_eq!(arrangement, full);
        arrangement.remove_automation(|target| target == TrackPan(2));
        assert_eq!(history.undo(&mut arrangement), Ok(true));
    }

    /// A lane that is there to be written can be empty, but one that is only read makes no sense then.
    #[test]
    fn modes_can_be_chosen_before_there_is_a_curve() {
        use AutomationMode::{Latch, Off, Read, Touch};
        let mut arrangement = arrangement();
        let mut history = UndoStack::default();
        let target = TrackGain(1);
        let set = |mode| EditCommand::SetAutomationMode { target, mode };
        let delete = EditCommand::DeleteAutomationPoint { target, index: 0 };
        let steps = [
            (set(Touch), Some((Touch, 0))),
            (set(Latch), Some((Latch, 0))),
            (add(target, 1.0, 0.0), Some((Latch, 1))),
            (delete.clone(), Some((Latch, 0))),
            (set(Read), None),
            (set(Off), Some((Off, 0))),
            (add(target, 1.0, 0.0), Some((Off, 1))),
            (set(Read), Some((Read, 1))),
            (delete, None),
        ];
        let state = |arrangement: &Arrangement| {
            let lane = arrangement.lane(target);
            assert_eq!(
                lane.is_some_and(AutomationLane::is_active),
                lane.is_some_and(|lane| lane.mode != Off && !lane.points.is_empty())
            );
            lane.map(|lane| (lane.mode, lane.points.len()))
        };
        for (command, expected) in &steps {
            history.push(command, &mut arrangement).unwrap();
            assert_eq!(state(&arrangement), *expected, "{command:?}");
        }
        for (_, expected) in steps.iter().rev().skip(1) {
            history.undo(&mut arrangement).unwrap();
            assert_eq!(state(&arrangement), *expected);
        }
        history.undo(&mut arrangement).unwrap();
        assert_eq!(state(&arrangement), None);
        for (_, expected) in &steps {
            history.redo(&mut arrangement).unwrap();
            assert_eq!(state(&arrangement), *expected);
        }
    }

    /// Files from before there were modes are read like before, and older versions of the program can read
    /// what is written now.
    #[test]
    fn modes_are_saved_so_that_older_versions_understand() {
        #[derive(Deserialize)]
        struct Old {
            target: AutomationTarget,
            points: Vec<AutomationPoint>,
            enabled: bool,
        }
        let saved = |mode| {
            let lane = AutomationLane {
                mode,
                ..lane(MasterGain, &[(1.0, -3.0)])
            };
            let text = ron::to_string(&lane).unwrap();
            let loaded: AutomationLane = ron::from_str(&text).unwrap();
            assert_eq!(loaded, lane);
            // What version 0.7 knows of it.
            let old: Old = ron::from_str(&text).unwrap();
            assert_eq!(old.target, MasterGain);
            assert_eq!(old.points, lane.points);
            assert_eq!(old.enabled, mode != AutomationMode::Off);
            text
        };
        let rest = "(target:MasterGain,points:[(beat:1.0,value:-3.0)],enabled:";
        for (mode, text) in [
            (AutomationMode::Off, "false)"),
            (AutomationMode::Read, "true)"),
            (AutomationMode::Touch, "true,mode:Some(Touch))"),
            (AutomationMode::Latch, "true,mode:Some(Latch))"),
            (AutomationMode::Write, "true,mode:Some(Write))"),
        ] {
            assert_eq!(saved(mode), format!("{rest}{text}"));
        }
    }

    /// Also if it is gone without the history knowing about it, such as a plugin that cannot be loaded.
    #[test]
    fn automation_goes_with_what_it_belongs_to() {
        let mut arrangement = arrangement();
        let mut history = UndoStack::default();
        let send = TrackSendLevel {
            track_id: 1,
            bus_id: 1,
        };
        let on_bus = AutomationTarget::param(StripId::Bus(1), 0);
        for target in [TrackGain(1), send, BusGain(1), on_bus] {
            let command = add(target, 0.0, 0.0);
            history.push(&command, &mut arrangement).unwrap();
        }
        let remove = EditCommand::RemoveTrack { track_id: 1 };
        history.push(&remove, &mut arrangement).unwrap();
        arrangement.remove_bus(1).unwrap();
        assert!(arrangement.automation.is_empty());
        history.forget_automation(|target| target.needs_bus(1));
        history.undo(&mut arrangement).unwrap();
        let targets = |arrangement: &Arrangement| -> Vec<_> {
            arrangement.automation.iter().map(|l| l.target).collect()
        };
        assert_eq!(targets(&arrangement), [TrackGain(1)]);
        // The only step that is left is the first one.
        assert_eq!(history.undo(&mut arrangement), Ok(true));
        assert!(targets(&arrangement).is_empty() && !history.can_undo());

        arrangement.add_bus(2, "").unwrap();
        arrangement.add_send(2, 2).unwrap();
        let send = TrackSendLevel {
            track_id: 2,
            bus_id: 2,
        };
        add(send, 0.0, 0.0).apply(&mut arrangement).unwrap();
        arrangement.remove_send(2, 2).unwrap();
        assert!(targets(&arrangement).is_empty());
    }
}
