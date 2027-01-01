//! Records the movements of faders and sliders as automation while playing.
//!
//! The [`AutomationMode`] of a lane decides when it is written:
//!
//! | Mode | From | To |
//! |---|---|---|
//! | Touch | the first movement while the user holds the control | letting go of it |
//! | Latch | the first movement | the end of playback |
//! | Write | the start of playback | the end of playback |
//!
//! Choosing another mode ends it as well. A parameter without a lane has the mode that the user has chosen
//! for all of these, and gets a lane as soon as it is written. It has to be moved for that in any case.
//!
//! # How it works
//!
//! All of this happens on the control thread. Whenever it has a moment, it looks where the playhead is, and
//! gives the value that the user has set to the [`AutomationPass`] of each parameter that is being written.
//! That decides which points it takes. So the timing is as exact as a block of audio is long, like that of
//! MIDI input.
//!
//! In the meantime, the audio thread plays the value that the user has set: the snapshot does not
//! contain the lanes that are being written. So it does not matter what the curve was, and when the pass is
//! over, the next snapshot has the new one. Lanes that are written all the time are never in there, so that
//! not even the first block after the start has the old value.
//!
//! The arrangement only changes at the end of a pass. The UI gets the unfinished lanes in addition, see
//! [`Player::take_written`].
//!
//! # The history
//!
//! A pass is one step to undo, together with all movements of the control during it. With Touch, that is
//! from taking hold of the control to letting go of it, and otherwise to the end of playback. What
//! changes the meaning of beats or parameters, such as another tempo or an unloaded plugin, needs the lanes
//! as they are before that. So it ends all passes, and they go on with new ones. Undoing ends them as well,
//! and nothing goes on by itself then: whoever takes something back does not want it to be written over
//! right away.
//!
//! # Loops and jumps
//!
//! When the loop starts over, the pass goes on from there, and overwrites what it has written in the last
//! round. It stays a single step, however many rounds there are. Moving the playhead leaves out what is
//! in between.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use rustystudio_core::arrangement::{Arrangement, samples_to_beats};
use rustystudio_core::automation::write::{AutomationPass, ValueRange, WRITE_INTERVAL};
use rustystudio_core::automation::{
    AutomationError, AutomationLane, AutomationMode, AutomationTarget, MAX_AUTOMATION_LANES,
};
use rustystudio_core::edit::{EditCommand, MixerEdit};
use rustystudio_core::error::RustyStudioError;
use rustystudio_core::mixer::gain_to_db;

use super::Player;
use crate::audio::AudioError;

/// How often the UI gets what has been written so far.
const REPORT_INTERVAL: Duration = Duration::from_millis(50);

/// What is being written, and what it takes to know that.
#[derive(Default)]
pub(super) struct Writing {
    /// The mode of parameters without a lane.
    mode: AutomationMode,
    passes: BTreeMap<AutomationTarget, Pass>,
    /// The parameters that the user has moved since playback began, if their mode goes on after that.
    latched: BTreeSet<AutomationTarget>,
    /// Whether lanes that are written all the time wait for the next start of playback.
    is_waiting: bool,
    /// A parameter that there is no room for. The user gets to know that once for each movement.
    refused: Option<AutomationTarget>,
    /// See [`PlaybackEngine::playhead`](crate::audio::PlaybackEngine::playhead).
    playhead: (usize, u16),
    was_playing: bool,
    /// When the UI got the lanes last. `None` if it has to get them again in any case.
    reported: Option<Instant>,
    /// Whether the UI has any lanes.
    is_reported: bool,
}

/// A parameter that is being written.
struct Pass {
    pass: AutomationPass,
    /// The value that the user has set.
    value: f64,
    /// What undoes the movements of the control since the pass began.
    before: Option<EditCommand>,
    playhead: (usize, u16),
    /// Where the playhead was when the pass got the last value.
    sampled: usize,
}

impl Writing {
    /// What is left of it with another project: only the choice of the user.
    pub fn reset(&mut self) {
        *self = Self {
            mode: self.mode,
            is_reported: self.is_reported,
            ..Self::default()
        };
    }
}

impl Player {
    /// Chooses what happens when the user moves the control of a parameter without a lane while playing.
    pub fn set_automation_mode(&mut self, mode: AutomationMode) {
        self.writing.mode = mode;
        self.update_writing();
    }

    /// The user takes hold of another control, or of the same one again.
    pub(super) fn begin_movement(&mut self) {
        self.writing.refused = None;
    }

    /// Whether any automation is being written.
    pub fn is_writing(&self) -> bool {
        !self.writing.passes.is_empty()
    }

    /// The lanes that are being written, as they are so far, if it is time to show them again.
    pub fn take_written(&mut self) -> Option<Vec<AutomationLane>> {
        let Writing {
            passes,
            reported,
            is_reported,
            ..
        } = &mut self.writing;
        if passes.is_empty() {
            return std::mem::take(is_reported).then(Vec::new);
        }
        if reported.is_some_and(|last| last.elapsed() < REPORT_INTERVAL) {
            return None;
        }
        *reported = Some(Instant::now());
        *is_reported = true;
        Some(passes.values().map(|pass| pass.pass.lane()).collect())
    }

    /// Goes on with everything that is being written, up to where the playhead is now. To be called regularly,
    /// and before anything that moves the playhead.
    pub fn update_writing(&mut self) {
        let playhead = self.engine.playhead();
        let is_playing = self.engine.is_playing();
        let last = std::mem::replace(&mut self.writing.playhead, playhead);
        let was_playing = std::mem::replace(&mut self.writing.was_playing, is_playing);
        if !is_playing {
            if was_playing {
                self.advance_passes(playhead);
                self.finish_passes();
                self.writing.latched.clear();
                if std::mem::take(&mut self.writing.is_waiting) {
                    self.snapshot_outdated = true;
                }
            }
            return;
        }
        let mut start = playhead;
        if !was_playing {
            // Some blocks may have been played since the last look.
            if last.1 == playhead.1 {
                start = last;
            }
            if let Some(target) = self.moved_target()
                && self.mode_of(target).writes()
            {
                self.writing.latched.insert(target);
            }
        }
        self.advance_passes(playhead);
        let passes = self.writing.passes.keys().copied();
        let over: Vec<AutomationTarget> = passes.filter(|t| !self.is_due(*t)).collect();
        for target in over {
            self.writing.latched.remove(&target);
            self.finish_pass(target);
        }
        for target in self.due_targets() {
            self.begin_pass(target, start, None);
        }
        if start != playhead {
            self.advance_passes(playhead);
        }
    }

    /// The mode that a parameter has, whether it has a lane or not.
    fn mode_of(&self, target: AutomationTarget) -> AutomationMode {
        let lane = self.arrangement.lane(target);
        lane.map_or(self.writing.mode, |lane| lane.mode)
    }

    /// Whether a parameter has to be written right now, given that it is playing.
    fn is_due(&self, target: AutomationTarget) -> bool {
        let Writing {
            latched,
            is_waiting,
            ..
        } = &self.writing;
        match self.mode_of(target) {
            AutomationMode::Off | AutomationMode::Read => false,
            AutomationMode::Touch => self.moved_target() == Some(target),
            AutomationMode::Latch => latched.contains(&target),
            AutomationMode::Write => {
                let has_lane = self.arrangement.lane(target).is_some();
                has_lane && !is_waiting || latched.contains(&target)
            }
        }
    }

    /// Those that have to be written but are not yet.
    fn due_targets(&self) -> Vec<AutomationTarget> {
        let lanes = self.arrangement.automation.iter().map(|lane| lane.target);
        let others = self.writing.latched.iter().copied();
        let targets: BTreeSet<AutomationTarget> =
            lanes.chain(others).chain(self.moved_target()).collect();
        let passes = &self.writing.passes;
        let targets = targets.into_iter();
        targets
            .filter(|target| !passes.contains_key(target) && self.is_due(*target))
            .collect()
    }

    /// Whether changing a parameter now is a part of its automation, and so no step of its own.
    pub(super) fn is_written_by(&mut self, target: AutomationTarget) -> bool {
        self.update_writing();
        let goes_on = matches!(
            self.mode_of(target),
            AutomationMode::Latch | AutomationMode::Write
        );
        self.writing.passes.contains_key(&target) || self.writing.was_playing && goes_on
    }

    /// The user has changed a parameter. `inverse` undoes that. Returns it if the parameter is not being
    /// written.
    pub(super) fn write_change(
        &mut self,
        target: AutomationTarget,
        movement: &EditCommand,
        inverse: EditCommand,
    ) -> Option<EditCommand> {
        if !self.writing.was_playing {
            return Some(inverse);
        }
        if matches!(
            self.mode_of(target),
            AutomationMode::Latch | AutomationMode::Write
        ) {
            self.writing.latched.insert(target);
        }
        if !self.writing.passes.contains_key(&target) {
            if !self.is_due(target) {
                return Some(inverse);
            }
            return self.begin_pass(target, self.writing.playhead, Some(inverse));
        }
        let value = self.manual_value(target);
        if let Some(pass) = self.writing.passes.get_mut(&target) {
            pass.value = value.unwrap_or(pass.value);
            super::edits::goes_on(pass.before.get_or_insert(inverse), movement);
        }
        None
    }

    /// Begins to write a parameter with the value that it has now. `before` undoes the change that is the
    /// reason for it, if there is one, and comes back if this is not possible.
    fn begin_pass(
        &mut self,
        target: AutomationTarget,
        playhead: (usize, u16),
        before: Option<EditCommand>,
    ) -> Option<EditCommand> {
        let (Some(value), Some(range)) = (self.manual_value(target), self.value_range(target))
        else {
            self.writing.latched.remove(&target);
            return before;
        };
        let lane = match self.arrangement.lane(target) {
            Some(lane) => lane.clone(),
            None if self.has_room_for_lane() => AutomationLane {
                mode: self.writing.mode,
                ..AutomationLane::new(target)
            },
            None => {
                self.writing.latched.remove(&target);
                self.forget_movement();
                if self.writing.refused.replace(target) != Some(target) {
                    self.report_automation(AutomationError::TooManyLanes);
                }
                return before;
            }
        };
        // The user may have moved it before playback began.
        let before = self.take_movement(target).or(before);
        let manual = before.as_ref().and_then(value_of).unwrap_or(value);
        let beat = self.beat_at(playhead.0);
        let pass = Pass {
            pass: AutomationPass::new(lane, manual, range, beat, value),
            value,
            before,
            playhead,
            sampled: playhead.0,
        };
        self.writing.passes.insert(target, pass);
        self.writing.reported = None;
        // From now on, something would be lost without saving.
        self.project.touch();
        self.snapshot_outdated = true;
        self.sync();
        None
    }

    fn has_room_for_lane(&self) -> bool {
        let lanes = self.arrangement.automation.len();
        let passes = self.writing.passes.keys();
        let new = passes.filter(|target| self.arrangement.lane(**target).is_none());
        lanes + new.count() < MAX_AUTOMATION_LANES
    }

    /// Gives all passes the values that the user has set, up to the playhead.
    fn advance_passes(&mut self, playhead: (usize, u16)) {
        if self.writing.passes.is_empty() {
            return;
        }
        let sample_rate = self.engine.device_info().sample_rate;
        let bpm = self.arrangement.bpm;
        let beat_at = |position| samples_to_beats(position, bpm, sample_rate);
        let interval = (WRITE_INTERVAL * f64::from(sample_rate)) as usize;
        let loop_range = self.arrangement.effective_loop();
        let (position, jumps) = playhead;
        let now = beat_at(position);
        // The ends of the loop are rounded to samples.
        let sample = beat_at(1);
        for pass in self.writing.passes.values_mut() {
            let (last, last_jumps) = pass.playhead;
            let value = pass.value;
            pass.playhead = playhead;
            if jumps != last_jumps {
                pass.pass.write(beat_at(last), value);
                pass.pass.jump(now, value);
            } else if position < last {
                // The loop has started over.
                let last = beat_at(last);
                let range = loop_range
                    .filter(|range| last <= range.end + sample && range.start <= now + sample);
                pass.pass
                    .write(range.map_or(last, |range| range.end), value);
                pass.pass
                    .jump(range.map_or(now, |range| range.start), value);
                pass.pass.write(now, value);
            } else if position - pass.sampled.min(position) >= interval {
                pass.pass.write(now, value);
            } else {
                continue;
            }
            pass.sampled = position;
        }
    }

    /// Ends all passes. Those that still have to be written begin again with the next update.
    pub(super) fn finish_passes(&mut self) {
        let targets: Vec<AutomationTarget> = self.writing.passes.keys().copied().collect();
        for target in targets {
            self.finish_pass(target);
        }
    }

    /// Ends a pass where the playhead was when somebody has looked last, and makes one step of it.
    fn finish_pass(&mut self, target: AutomationTarget) {
        let Some(mut pass) = self.writing.passes.remove(&target) else {
            return;
        };
        pass.pass.write(self.beat_at(pass.playhead.0), pass.value);
        let mut steps = Vec::new();
        match pass.pass.finish() {
            Ok(Some(lane)) => {
                let put = EditCommand::PutAutomationLane { lane };
                let result = put.inverse(&self.arrangement);
                let result = result.and_then(|inverse| {
                    put.apply(&mut self.arrangement)?;
                    Ok(inverse)
                });
                match result {
                    Ok(inverse) => steps.push(inverse),
                    Err(error) => self.problem = Some(AudioError::from(error).into()),
                }
            }
            Ok(None) => {}
            Err(error) => self.report_automation(error),
        }
        steps.extend(pass.before);
        // What does not change anything would keep the rest from being recognized as such.
        let arrangement = &self.arrangement;
        steps.retain(|step| {
            step.inverse(arrangement)
                .is_ok_and(|inverse| inverse != *step)
        });
        if !steps.is_empty() {
            let step = EditCommand::batch(steps);
            let _ = self.history.push_done(step, &self.arrangement);
            self.forget_plugins();
        }
        self.writing.reported = None;
        self.changed();
    }

    /// Ends all passes before something is undone or repeated, and waits for the user to begin again.
    pub(super) fn stop_writing(&mut self) {
        self.update_writing();
        self.finish_passes();
        self.writing.latched.clear();
        self.forget_movement();
        if self.writing.was_playing && !self.writing.is_waiting {
            self.writing.is_waiting = true;
            self.snapshot_outdated = true;
        }
    }

    /// Ends all passes before an edit that they would get in the way of.
    pub(super) fn make_way_for(&mut self, command: &EditCommand) {
        if self.is_writing() && affects_automation(command) {
            self.update_writing();
            self.finish_passes();
        }
    }

    /// The arrangement as the audio thread is to play it: without the lanes that are being written.
    pub(super) fn without_written<'a>(
        &self,
        arrangement: Cow<'a, Arrangement>,
    ) -> Cow<'a, Arrangement> {
        let is_written = |lane: &AutomationLane| {
            let all_the_time = lane.mode == AutomationMode::Write && !self.writing.is_waiting;
            lane.is_active() && (all_the_time || self.writing.passes.contains_key(&lane.target))
        };
        if !arrangement.automation.iter().any(is_written) {
            return arrangement;
        }
        let mut arrangement = arrangement.into_owned();
        arrangement.automation.retain(|lane| !is_written(lane));
        Cow::Owned(arrangement)
    }

    fn beat_at(&self, position: usize) -> f64 {
        let sample_rate = self.engine.device_info().sample_rate;
        samples_to_beats(position, self.arrangement.bpm, sample_rate)
    }

    fn report_automation(&mut self, error: AutomationError) {
        let error = AudioError::EditError(error.into());
        self.problem = Some(RustyStudioError::Audio(error));
    }

    /// The value that the user has set for a parameter, in the unit of its automation.
    fn manual_value(&mut self, target: AutomationTarget) -> Option<f64> {
        if let Some((place, param_id)) = self.automated_param(target) {
            return self.param_value(place, param_id);
        }
        let arrangement = &self.arrangement;
        Some(match target {
            AutomationTarget::MasterGain => gain_to_db(arrangement.master.gain).into(),
            AutomationTarget::TrackGain(id) => gain_to_db(arrangement.track(id)?.gain).into(),
            AutomationTarget::TrackPan(id) => arrangement.track(id)?.pan.into(),
            AutomationTarget::TrackSendLevel { track_id, bus_id } => {
                arrangement.track(track_id)?.send(bus_id)?.level_db.into()
            }
            AutomationTarget::BusGain(id) => arrangement.bus(id)?.gain_db.into(),
            AutomationTarget::BusPan(id) => arrangement.bus(id)?.pan.into(),
            AutomationTarget::InstrumentParam { track_id, param_id } => {
                arrangement.track(track_id)?.instrument_param(param_id)?
            }
            AutomationTarget::TrackPluginParam { .. } | AutomationTarget::BusPluginParam { .. } => {
                return None;
            }
        })
    }

    fn value_range(&mut self, target: AutomationTarget) -> Option<ValueRange> {
        let Some((place, param_id)) = self.automated_param(target) else {
            return ValueRange::of(target);
        };
        let params = self.plugins.get_mut(&place)?.slot.params();
        let info = params.iter().find(|param| param.id == param_id)?;
        Some(ValueRange {
            min: info.min,
            max: info.max,
            stepped: info.stepped,
            logarithmic: false,
        })
    }
}

/// The value that a command sets, in the unit of automation.
fn value_of(command: &EditCommand) -> Option<f64> {
    let EditCommand::Mixer(edit) = command else {
        return None;
    };
    Some(match *edit {
        MixerEdit::SetTrackGain { gain, .. } | MixerEdit::SetMasterGain { gain } => {
            gain_to_db(gain).into()
        }
        MixerEdit::SetTrackPan { pan, .. } | MixerEdit::SetBusPan { pan, .. } => pan.into(),
        MixerEdit::SetBusGain { gain_db, .. } => gain_db.into(),
        MixerEdit::SetSend { level_db, .. } => level_db.into(),
        MixerEdit::SetInstrumentParam { value, .. } => value,
        MixerEdit::SetPluginParam { to, .. } => to,
        _ => return None,
    })
}

/// Whether a command is about lanes, about what they belong to, or about what their beats mean.
fn affects_automation(command: &EditCommand) -> bool {
    match command {
        EditCommand::SetBpm { .. }
        | EditCommand::AddAutomationPoint { .. }
        | EditCommand::MoveAutomationPoint { .. }
        | EditCommand::DeleteAutomationPoint { .. }
        | EditCommand::SetAutomationMode { .. }
        | EditCommand::ClearAutomationLane { .. }
        | EditCommand::PutAutomationLane { .. }
        | EditCommand::InsertTrack { .. }
        | EditCommand::RemoveTrack { .. } => true,
        EditCommand::Mixer(edit) => matches!(
            edit,
            MixerEdit::InsertBus { .. }
                | MixerEdit::RemoveBus { .. }
                | MixerEdit::AddSend { .. }
                | MixerEdit::PutSend { .. }
                | MixerEdit::RemoveSend { .. }
                | MixerEdit::InsertEffect { .. }
                | MixerEdit::RemoveEffect { .. }
                | MixerEdit::SetInstrument { .. }
                | MixerEdit::PutInstrument { .. }
        ),
        EditCommand::Batch { commands } => commands.iter().any(affects_automation),
        _ => false,
    }
}
