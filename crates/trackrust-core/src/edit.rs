//! Changes to an arrangement that can be undone.
//!
//! An [`EditCommand`] describes a change, can [`apply`](EditCommand::apply) it, and knows its
//! [`inverse`](EditCommand::inverse). The [`UndoStack`](crate::undo::UndoStack) is built on
//! that. Commands are plain data without any audio, so they can be saved.

use std::collections::BTreeSet;
use std::fmt;

use serde_derive::{Deserialize, Serialize};

use crate::arrangement::{Arrangement, Clip, SnapGrid, TimeSelection, Track};
use crate::automation::{AutomationError, AutomationLane, AutomationTarget, MAX_AUTOMATION_LANES};
use crate::mixer::{MixerError, StripId};

/// A change to an [`Arrangement`].
///
/// Beats are taken as they are. Snapping them to the grid is up to the caller.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum EditCommand {
    MoveClip {
        clip_id: u64,
        track_id: u64,
        start_beat: f64,
    },
    /// See [`Clip::trim_left`].
    TrimClipLeft {
        clip_id: u64,
        new_start_beat: f64,
    },
    /// See [`Clip::trim_right`].
    TrimClipRight {
        clip_id: u64,
        new_length_beats: f64,
    },
    /// Divides a clip in two. The left one keeps the ID.
    SplitClip {
        clip_id: u64,
        at_beat: f64,
    },
    DeleteClips {
        ids: Vec<u64>,
    },
    /// Repeats clips right after the end of the last one.
    DuplicateClips {
        ids: Vec<u64>,
    },
    /// Adds the clips of the clipboard, so that the first one begins at `start_beat` and the
    /// topmost is on the given track. If there are not enough tracks below it for all of
    /// them, they are placed further up.
    PasteClips {
        clipboard: Clipboard,
        track_id: u64,
        start_beat: f64,
    },
    /// Adds clips exactly as they are given, or replaces those with the same ID. This is how
    /// imported clips are added, and how edits are undone that would not be exact otherwise.
    PutClips {
        clips: Vec<Clip>,
    },
    /// Adds a track with its clips and its automation. Leaves out its sends to buses that do
    /// not exist any more, because buses are not part of the history.
    InsertTrack {
        /// How many tracks are above it.
        index: usize,
        track: Box<Track>,
        clips: Vec<Clip>,
        automation: Vec<AutomationLane>,
    },
    /// Removes a track with its clips and its automation.
    RemoveTrack {
        track_id: u64,
    },
    /// See [`Arrangement::set_bpm`].
    SetBpm {
        bpm: f64,
    },
    /// Chooses what to repeat while looping. The start and the end may be in either order.
    SetLoopRange {
        start: f64,
        end: f64,
    },
    /// Repeats the whole arrangement while looping.
    ClearLoopRange,
    SetSnap {
        enabled: bool,
    },
    SetSnapGrid {
        grid: SnapGrid,
    },
    /// Adds a point to the automation of a parameter, which begins with the first one.
    AddAutomationPoint {
        target: AutomationTarget,
        beat: f64,
        value: f64,
    },
    /// Moves a point, but not past the ones next to it.
    MoveAutomationPoint {
        target: AutomationTarget,
        index: usize,
        beat: f64,
        value: f64,
    },
    /// Without its last point, a parameter is not automated any more.
    DeleteAutomationPoint {
        target: AutomationTarget,
        index: usize,
    },
    SetAutomationEnabled {
        target: AutomationTarget,
        enabled: bool,
    },
    /// Removes all automation of a parameter.
    ClearAutomationLane {
        target: AutomationTarget,
    },
    /// Adds a lane exactly as it is given, or replaces the one of the same parameter. This is
    /// how some edits of automation are undone.
    PutAutomationLane {
        lane: AutomationLane,
    },
    /// Several commands that count as one step. Either all of them are carried out or none.
    Batch {
        commands: Vec<EditCommand>,
    },
}

/// Why a command cannot be carried out. The arrangement is unchanged then.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    ClipNotFound,
    TrackNotFound,
    /// A clip can only be split inside, and not too close to its ends.
    CannotSplitThere,
    /// Not a number, or a loop without a length.
    InvalidTime,
    /// A new track is beyond the limits of the mixer.
    Mixer(MixerError),
    Automation(AutomationError),
}

impl From<AutomationError> for EditError {
    fn from(error: AutomationError) -> Self {
        Self::Automation(error)
    }
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ClipNotFound => "the clip does not exist any more",
            Self::TrackNotFound => "the track does not exist",
            Self::CannotSplitThere => "the clip cannot be split there",
            Self::InvalidTime => "the time is not valid",
            Self::Mixer(error) => return error.fmt(f),
            Self::Automation(error) => return error.fmt(f),
        })
    }
}

impl std::error::Error for EditError {}

impl EditCommand {
    /// Several commands as one step. One alone stays as it is.
    pub fn batch(mut commands: Vec<Self>) -> Self {
        match commands.pop() {
            Some(only) if commands.is_empty() => only,
            last => {
                commands.extend(last);
                Self::Batch { commands }
            }
        }
    }

    /// Whether this creates clips. What their IDs will be is only certain once the command
    /// has been carried out.
    pub fn creates_clips(&self) -> bool {
        match self {
            Self::SplitClip { .. } | Self::DuplicateClips { .. } | Self::PasteClips { .. } => true,
            Self::Batch { commands } => commands.iter().any(Self::creates_clips),
            _ => false,
        }
    }

    /// What is left of this command if the automation of some targets is gone for good, or
    /// `None` if that is nothing.
    pub(crate) fn without_automation(
        mut self,
        gone: &impl Fn(AutomationTarget) -> bool,
    ) -> Option<Self> {
        match &mut self {
            Self::AddAutomationPoint { target, .. }
            | Self::MoveAutomationPoint { target, .. }
            | Self::DeleteAutomationPoint { target, .. }
            | Self::SetAutomationEnabled { target, .. }
            | Self::ClearAutomationLane { target }
            | Self::PutAutomationLane {
                lane: AutomationLane { target, .. },
            } if gone(*target) => return None,
            Self::InsertTrack { automation, .. } => automation.retain(|lane| !gone(lane.target)),
            Self::Batch { commands } => {
                let rest = std::mem::take(commands).into_iter();
                commands.extend(rest.filter_map(|command| command.without_automation(gone)));
                if commands.is_empty() {
                    return None;
                }
            }
            _ => {}
        }
        Some(self)
    }

    /// Carries out the change, or returns an error and changes nothing.
    pub fn apply(&self, arrangement: &mut Arrangement) -> Result<(), EditError> {
        let bpm = arrangement.bpm;
        match self {
            Self::MoveClip {
                clip_id,
                track_id,
                start_beat,
            } => {
                let start_beat = valid(*start_beat)?;
                track_exists(arrangement, *track_id)?;
                let clip = clip_mut(arrangement, *clip_id)?;
                clip.track_id = *track_id;
                clip.start_beat = start_beat.max(0.0);
            }
            Self::TrimClipLeft {
                clip_id,
                new_start_beat,
            } => clip_mut(arrangement, *clip_id)?.trim_left(valid(*new_start_beat)?, bpm),
            Self::TrimClipRight {
                clip_id,
                new_length_beats,
            } => clip_mut(arrangement, *clip_id)?.trim_right(valid(*new_length_beats)?, bpm),
            Self::SplitClip { clip_id, at_beat } => {
                let new_id = arrangement.next_clip_id();
                let clip = clip_mut(arrangement, *clip_id)?;
                let right = clip.split_off(*at_beat, bpm, new_id);
                arrangement
                    .clips
                    .push(right.ok_or(EditError::CannotSplitThere)?);
                arrangement.unused_clip_id = new_id + 1;
            }
            Self::DeleteClips { ids } => {
                clips_exist(arrangement, ids)?;
                arrangement.clips.retain(|clip| !ids.contains(&clip.id));
            }
            Self::DuplicateClips { ids } => {
                clips_exist(arrangement, ids)?;
                let clips = arrangement.clips.iter();
                let originals: Vec<Clip> = clips
                    .filter(|clip| ids.contains(&clip.id))
                    .cloned()
                    .collect();
                let length = span(&originals).map_or(0.0, |span| span.end - span.start);
                add_new_clips(arrangement, originals, |clip| clip.start_beat += length);
            }
            Self::PasteClips {
                clipboard,
                track_id,
                start_beat,
            } => {
                let clips = clipboard.placed(arrangement, *track_id, valid(*start_beat)?)?;
                add_new_clips(arrangement, clips, |_| {});
            }
            Self::PutClips { clips } => {
                for clip in clips {
                    track_exists(arrangement, clip.track_id)?;
                }
                put_clips(arrangement, clips);
            }
            Self::InsertTrack {
                index,
                track,
                clips,
                automation,
            } => {
                let index = (*index).min(arrangement.tracks.len());
                let mut track = Track::clone(track);
                let exists = |id| arrangement.bus(id).is_some();
                track.sends.retain(|send| exists(send.bus_id));
                arrangement
                    .check_new_track(&track)
                    .map_err(EditError::Mixer)?;
                if arrangement.automation.len() + automation.len() > MAX_AUTOMATION_LANES {
                    return Err(AutomationError::TooManyLanes.into());
                }
                arrangement.tracks.insert(index, track);
                for lane in automation {
                    // Fails for a send that has been left out.
                    let _ = arrangement.put_lane(lane.clone());
                }
                put_clips(arrangement, clips);
            }
            Self::RemoveTrack { track_id } => {
                track_exists(arrangement, *track_id)?;
                arrangement.remove_track(*track_id);
            }
            Self::SetBpm { bpm } => arrangement.set_bpm(valid(*bpm)?),
            Self::SetLoopRange { start, end } => {
                let old = arrangement.loop_range;
                let (start, end) = (*start, *end);
                arrangement.set_loop_range(Some(TimeSelection { start, end }));
                if arrangement.loop_range.is_none() {
                    arrangement.loop_range = old;
                    return Err(EditError::InvalidTime);
                }
            }
            Self::ClearLoopRange => arrangement.loop_range = None,
            Self::SetSnap { enabled } => arrangement.snap.enabled = *enabled,
            Self::SetSnapGrid { grid } => arrangement.snap.grid = *grid,
            Self::AddAutomationPoint {
                target,
                beat,
                value,
            } => {
                let lane = arrangement.lane(*target).cloned();
                let mut lane = lane.unwrap_or_else(|| AutomationLane::new(*target));
                lane.add_point(*beat, *value)?;
                arrangement.put_lane(lane)?;
            }
            Self::MoveAutomationPoint {
                target,
                index,
                beat,
                value,
            } => {
                let lane = arrangement.lane_mut(*target)?;
                lane.move_point(*index, *beat, *value)?;
            }
            Self::DeleteAutomationPoint { target, index } => {
                let lane = arrangement.lane_mut(*target)?;
                if *index >= lane.points.len() {
                    return Err(AutomationError::PointNotFound.into());
                }
                lane.points.remove(*index);
                if lane.points.is_empty() {
                    arrangement.remove_lane(*target)?;
                }
            }
            Self::SetAutomationEnabled { target, enabled } => {
                arrangement.lane_mut(*target)?.enabled = *enabled;
            }
            Self::ClearAutomationLane { target } => arrangement.remove_lane(*target)?,
            Self::PutAutomationLane { lane } => arrangement.put_lane(lane.clone())?,
            Self::Batch { commands } => {
                let mut changed = arrangement.clone();
                for command in commands {
                    command.apply(&mut changed)?;
                }
                *arrangement = changed;
            }
        }
        Ok(())
    }

    /// The command that undoes this one. `before` is the arrangement that this one is going to
    /// be applied to: what it replaces has to be known, and so do the IDs that new clips get.
    ///
    /// Exact, with one exception: undoing a change of tempo may leave tiny rounding errors in
    /// the lengths of clips, far below a sample.
    pub fn inverse(&self, before: &Arrangement) -> Result<Self, EditError> {
        let put_back = |id: &u64| -> Result<Self, EditError> {
            let clips = before.clip(*id).cloned().map(|clip| vec![clip]);
            let clips = clips.ok_or(EditError::ClipNotFound)?;
            Ok(Self::PutClips { clips })
        };
        let delete_new = |count: usize| Self::DeleteClips {
            ids: (before.next_clip_id()..).take(count).collect(),
        };
        let lane = |target: AutomationTarget| {
            let lane = before.lane(target);
            lane.ok_or(EditError::Automation(AutomationError::LaneNotFound))
        };
        let put_lane_back = |target| -> Result<Self, EditError> {
            let lane = lane(target)?.clone();
            Ok(Self::PutAutomationLane { lane })
        };
        Ok(match self {
            Self::MoveClip { clip_id, .. } => {
                let clip = before.clip(*clip_id).ok_or(EditError::ClipNotFound)?;
                Self::MoveClip {
                    clip_id: clip.id,
                    track_id: clip.track_id,
                    start_beat: clip.start_beat,
                }
            }
            Self::TrimClipLeft { clip_id, .. } | Self::TrimClipRight { clip_id, .. } => {
                put_back(clip_id)?
            }
            Self::SplitClip { clip_id, .. } => Self::Batch {
                commands: vec![delete_new(1), put_back(clip_id)?],
            },
            Self::DeleteClips { ids } => {
                clips_exist(before, ids)?;
                let clips = before.clips.iter();
                Self::PutClips {
                    clips: clips
                        .filter(|clip| ids.contains(&clip.id))
                        .cloned()
                        .collect(),
                }
            }
            Self::DuplicateClips { ids } => {
                clips_exist(before, ids)?;
                let clips = before.clips.iter();
                delete_new(clips.filter(|clip| ids.contains(&clip.id)).count())
            }
            Self::PasteClips { clipboard, .. } => delete_new(clipboard.clips.len()),
            Self::PutClips { clips } => {
                let (old, new): (Vec<_>, Vec<_>) = clips
                    .iter()
                    .partition(|clip| before.clip(clip.id).is_some());
                let ids = new.iter().map(|clip| clip.id).collect();
                let old = old.iter().filter_map(|clip| before.clip(clip.id));
                let old: Vec<Clip> = old.cloned().collect();
                match (old.is_empty(), new.is_empty()) {
                    (true, _) => Self::DeleteClips { ids },
                    (false, true) => Self::PutClips { clips: old },
                    (false, false) => Self::Batch {
                        commands: vec![Self::DeleteClips { ids }, Self::PutClips { clips: old }],
                    },
                }
            }
            Self::InsertTrack { track, .. } => Self::RemoveTrack { track_id: track.id },
            Self::RemoveTrack { track_id } => {
                let index = before.track_index(*track_id);
                let index = index.ok_or(EditError::TrackNotFound)?;
                let clips = before.clips.iter();
                Self::InsertTrack {
                    index,
                    track: Box::new(before.tracks[index].clone()),
                    clips: clips
                        .filter(|clip| clip.track_id == *track_id)
                        .cloned()
                        .collect(),
                    automation: before
                        .automation
                        .iter()
                        .filter(|lane| lane.target.strip() == Some(StripId::Track(*track_id)))
                        .cloned()
                        .collect(),
                }
            }
            Self::SetBpm { .. } => Self::SetBpm { bpm: before.bpm },
            Self::SetLoopRange { .. } | Self::ClearLoopRange => match before.loop_range {
                Some(TimeSelection { start, end }) => Self::SetLoopRange { start, end },
                None => Self::ClearLoopRange,
            },
            Self::SetSnap { .. } => Self::SetSnap {
                enabled: before.snap.enabled,
            },
            Self::SetSnapGrid { .. } => Self::SetSnapGrid {
                grid: before.snap.grid,
            },
            Self::AddAutomationPoint { target, beat, .. } => match before.lane(*target) {
                Some(lane) => Self::DeleteAutomationPoint {
                    target: *target,
                    index: lane.index_for(beat.max(0.0)),
                },
                None => Self::ClearAutomationLane { target: *target },
            },
            Self::MoveAutomationPoint { target, index, .. } => {
                let point = lane(*target)?.points.get(*index);
                let point = point.ok_or(AutomationError::PointNotFound)?;
                Self::MoveAutomationPoint {
                    target: *target,
                    index: *index,
                    beat: point.beat,
                    value: point.value,
                }
            }
            Self::SetAutomationEnabled { target, .. } => Self::SetAutomationEnabled {
                target: *target,
                enabled: lane(*target)?.enabled,
            },
            // The order of points at the same beat would be lost by adding one again.
            Self::DeleteAutomationPoint { target, .. } | Self::ClearAutomationLane { target } => {
                put_lane_back(*target)?
            }
            Self::PutAutomationLane { lane } => match before.lane(lane.target) {
                Some(_) => put_lane_back(lane.target)?,
                None => Self::ClearAutomationLane {
                    target: lane.target,
                },
            },
            Self::Batch { commands } => {
                let mut state = before.clone();
                let mut inverses = Vec::with_capacity(commands.len());
                for command in commands {
                    inverses.push(command.inverse(&state)?);
                    command.apply(&mut state)?;
                }
                inverses.reverse();
                Self::Batch { commands: inverses }
            }
        })
    }
}

fn valid(time: f64) -> Result<f64, EditError> {
    Some(time)
        .filter(|time| time.is_finite())
        .ok_or(EditError::InvalidTime)
}

fn clip_mut(arrangement: &mut Arrangement, id: u64) -> Result<&mut Clip, EditError> {
    arrangement.clip_mut(id).ok_or(EditError::ClipNotFound)
}

fn clips_exist(arrangement: &Arrangement, ids: &[u64]) -> Result<(), EditError> {
    let exists = |id: &u64| arrangement.clip(*id).is_some();
    ids.iter()
        .all(exists)
        .then_some(())
        .ok_or(EditError::ClipNotFound)
}

fn track_exists(arrangement: &Arrangement, id: u64) -> Result<(), EditError> {
    let track = arrangement.track(id);
    track.map(|_| ()).ok_or(EditError::TrackNotFound)
}

/// Adds clips under new IDs, after a last change to each of them.
fn add_new_clips(arrangement: &mut Arrangement, clips: Vec<Clip>, change: impl Fn(&mut Clip)) {
    for mut clip in clips {
        clip.id = arrangement.new_clip_id();
        change(&mut clip);
        arrangement.clips.push(clip);
    }
}

fn put_clips(arrangement: &mut Arrangement, clips: &[Clip]) {
    for clip in clips {
        match arrangement.clip_mut(clip.id) {
            Some(old) => *old = clip.clone(),
            None => {
                let index = arrangement
                    .clips
                    .partition_point(|other| other.id < clip.id);
                arrangement.clips.insert(index, clip.clone());
            }
        }
    }
}

/// From the beginning of the first to the end of the last clip.
fn span<'a>(clips: impl IntoIterator<Item = &'a Clip>) -> Option<TimeSelection> {
    clips
        .into_iter()
        .map(|clip| TimeSelection {
            start: clip.start_beat,
            end: clip.end_beat(),
        })
        .reduce(|a, b| TimeSelection {
            start: a.start.min(b.start),
            end: a.end.max(b.end),
        })
}

/// Copied clips. They stay as they were when they were copied, whatever happens to the
/// originals.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Clipboard {
    /// The tempo that the lengths of the clips refer to.
    bpm: f64,
    clips: Vec<CopiedClip>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct CopiedClip {
    /// How far its track is below the topmost one that was copied from.
    row: usize,
    /// Begins at zero if it is the first one.
    clip: Clip,
}

impl Clipboard {
    pub fn copy(arrangement: &Arrangement, ids: &BTreeSet<u64>) -> Self {
        let clips = arrangement.clips.iter();
        let clips: Vec<&Clip> = clips.filter(|clip| ids.contains(&clip.id)).collect();
        let start = span(clips.iter().copied()).map_or(0.0, |span| span.start);
        let row = |clip: &Clip| arrangement.track_index(clip.track_id).unwrap_or(0);
        let top = clips.iter().map(|clip| row(clip)).min().unwrap_or(0);
        Self {
            bpm: arrangement.bpm,
            clips: clips
                .into_iter()
                .map(|clip| CopiedClip {
                    row: row(clip) - top,
                    clip: Clip {
                        start_beat: clip.start_beat - start,
                        ..clip.clone()
                    },
                })
                .collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
    }

    /// The names of the clips, one per line.
    pub fn names(&self) -> String {
        let names: Vec<String> = self.clips.iter().map(|copied| copied.clip.name()).collect();
        names.join("\n")
    }

    /// The clips as [`EditCommand::PasteClips`] adds them, but with their old IDs.
    fn placed(
        &self,
        arrangement: &Arrangement,
        track_id: u64,
        start_beat: f64,
    ) -> Result<Vec<Clip>, EditError> {
        let target = arrangement.track_index(track_id);
        let target = target.ok_or(EditError::TrackNotFound)?;
        let last = arrangement.tracks.len() - 1;
        let rows = self.clips.iter().map(|copied| copied.row).max();
        let top = target.min(last.saturating_sub(rows.unwrap_or(0)));
        Ok(self
            .clips
            .iter()
            .map(|CopiedClip { row, clip }| Clip {
                track_id: arrangement.tracks[(top + row).min(last)].id,
                start_beat: start_beat.max(0.0) + clip.start_beat,
                // Clips keep their duration when the tempo changes.
                length_beats: clip.length_beats * arrangement.bpm / self.bpm,
                ..clip.clone()
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arrangement::MIN_CLIP_BEATS;
    use std::sync::Arc;

    /// Eight beats of audio. At 120 bpm, a beat is 24000 samples.
    fn clip(id: u64, track_id: u64, start_beat: f64) -> Clip {
        Clip {
            id,
            track_id,
            start_beat,
            length_beats: 8.0,
            source_path: format!("{id}.wav").into(),
            source_id: id * 10,
            source_samples: 8 * 24_000,
            offset_samples: 0,
            sample_rate: 48_000,
            peak: Arc::default(),
        }
    }

    /// Three tracks: clip 1 at beat 0 and clip 2 at beat 10 on the first, clip 3 at beat 4 on
    /// the second.
    fn arrangement() -> Arrangement {
        let mut arrangement = Arrangement::default();
        for id in 1..=3 {
            arrangement.add_track(id);
        }
        arrangement.clips = vec![clip(1, 1, 0.0), clip(2, 1, 10.0), clip(3, 2, 4.0)];
        arrangement
    }

    /// Applies a command, and checks that its inverse restores the previous state, and that
    /// the inverse of that is the command again. Also takes both through RON and back.
    #[track_caller]
    fn check(before: &Arrangement, command: EditCommand) -> Arrangement {
        // IDs are not used again, not even after undoing.
        let same = |a: &Arrangement, b: &Arrangement| {
            let unused_clip_id = 0;
            let a = Arrangement {
                unused_clip_id,
                ..a.clone()
            };
            let b = Arrangement {
                unused_clip_id,
                ..b.clone()
            };
            assert_eq!(a, b);
        };
        let saved = |command: &EditCommand| -> EditCommand {
            let text = ron::to_string(command).unwrap();
            let loaded = ron::from_str(&text).unwrap();
            assert_eq!(command, &loaded);
            loaded
        };
        let inverse = saved(&command.inverse(before).unwrap());
        let mut state = before.clone();
        saved(&command).apply(&mut state).unwrap();
        let after = state.clone();

        let redo = inverse.inverse(&state).unwrap();
        inverse.apply(&mut state).unwrap();
        same(&state, before);
        redo.apply(&mut state).unwrap();
        same(&state, &after);
        after
    }

    fn starts(arrangement: &Arrangement) -> Vec<(u64, u64, f64)> {
        let clips = arrangement.clips.iter();
        clips.map(|c| (c.id, c.track_id, c.start_beat)).collect()
    }

    #[test]
    fn moves_clips_in_time_and_across_tracks() {
        let move_to = |track_id, start_beat| EditCommand::MoveClip {
            clip_id: 2,
            track_id,
            start_beat,
        };
        let after = check(&arrangement(), move_to(3, 1.5));
        assert_eq!(starts(&after), [(1, 1, 0.0), (2, 3, 1.5), (3, 2, 4.0)]);
        // Not before the start.
        assert_eq!(
            check(&arrangement(), move_to(1, -3.0)).clips[1].start_beat,
            0.0
        );
    }

    #[test]
    fn trims_both_ends() {
        let left = EditCommand::TrimClipLeft {
            clip_id: 3,
            new_start_beat: 6.0,
        };
        let trimmed = check(&arrangement(), left);
        let clip = &trimmed.clips[2];
        assert_eq!((clip.start_beat, clip.length_beats), (6.0, 6.0));
        assert_eq!(clip.offset_samples, 48_000);

        let right = |new_length_beats| EditCommand::TrimClipRight {
            clip_id: 3,
            new_length_beats,
        };
        let clip = &check(&trimmed, right(2.5)).clips[2];
        assert_eq!((clip.start_beat, clip.length_beats), (6.0, 2.5));
        assert_eq!(clip.offset_samples, 48_000);
        // To the end of the file, but no further.
        assert_eq!(check(&trimmed, right(50.0)).clips[2].length_beats, 6.0);
        let shortest = check(&trimmed, right(0.0)).clips[2].length_beats;
        assert_eq!(shortest, MIN_CLIP_BEATS);
    }

    #[test]
    fn splits_a_clip_in_two() {
        let split = EditCommand::SplitClip {
            clip_id: 1,
            at_beat: 3.0,
        };
        let after = check(&arrangement(), split);
        let (left, right) = (&after.clips[0], &after.clips[3]);
        assert_eq!((left.id, left.start_beat, left.length_beats), (1, 0.0, 3.0));
        assert_eq!(
            (right.id, right.start_beat, right.length_beats),
            (4, 3.0, 5.0)
        );
        assert_eq!((left.offset_samples, right.offset_samples), (0, 72_000));
        assert_eq!((left.source_id, right.source_id), (10, 10));
        assert_eq!(right.track_id, 1);

        // Splitting the right half counts its offset from the beginning of the file.
        let again = EditCommand::SplitClip {
            clip_id: 4,
            at_beat: 7.0,
        };
        let after = check(&after, again);
        assert_eq!(
            (after.clips[4].id, after.clips[4].offset_samples),
            (5, 168_000)
        );
        assert_eq!(after.clips[4].length_beats, 1.0);
    }

    #[test]
    fn deletes_and_restores_clips_in_their_order() {
        let after = check(&arrangement(), EditCommand::DeleteClips { ids: vec![3, 1] });
        assert_eq!(starts(&after), [(2, 1, 10.0)]);
    }

    #[test]
    fn duplicates_follow_the_selection() {
        let duplicate = |ids: &[u64]| EditCommand::DuplicateClips { ids: ids.to_vec() };
        let after = check(&arrangement(), duplicate(&[1]));
        assert_eq!(starts(&after)[3..], [(4, 1, 8.0)]);
        // From beat 0 to beat 12, on two tracks.
        let after = check(&arrangement(), duplicate(&[3, 1]));
        assert_eq!(starts(&after)[3..], [(4, 1, 12.0), (5, 2, 16.0)]);
        assert_eq!(after.clips[4].source_id, 30);
    }

    #[test]
    fn pastes_what_was_copied() {
        let mut state = arrangement();
        let clipboard = Clipboard::copy(&state, &BTreeSet::from([2, 3]));
        assert!(!clipboard.is_empty());
        assert_eq!(clipboard.names(), "2.wav\n3.wav");
        state.clips.clear();
        let paste = |track_id| EditCommand::PasteClips {
            clipboard: clipboard.clone(),
            track_id,
            start_beat: 20.0,
        };
        // Clip 3 was the first one, on the track below.
        let after = check(&state, paste(2));
        assert_eq!(starts(&after), [(1, 2, 26.0), (2, 3, 20.0)]);
        // There is no track below the last one.
        assert_eq!(check(&state, paste(3)), after);
        // Fewer tracks than were copied from.
        state.tracks.truncate(1);
        let after = check(&state, paste(1));
        assert_eq!(starts(&after), [(1, 1, 26.0), (2, 1, 20.0)]);

        // The same duration at another tempo.
        state.bpm = 60.0;
        assert_eq!(check(&state, paste(1)).clips[0].length_beats, 4.0);
        assert!(Clipboard::copy(&state, &BTreeSet::from([1])).is_empty());
    }

    #[test]
    fn puts_new_and_known_clips_in_place() {
        let changed = Clip {
            length_beats: 1.0,
            ..clip(1, 2, 7.0)
        };
        let put = |clips: Vec<Clip>| EditCommand::PutClips { clips };
        let after = check(&arrangement(), put(vec![clip(9, 3, 1.0)]));
        assert_eq!(starts(&after)[3], (9, 3, 1.0));
        let after = check(&arrangement(), put(vec![clip(9, 3, 1.0), changed.clone()]));
        assert_eq!((after.clips.len(), &after.clips[0]), (4, &changed));
        check(&arrangement(), put(vec![changed]));
    }

    #[test]
    fn removes_and_restores_tracks_with_their_clips() {
        let mut state = arrangement();
        state.tracks[0].set_gain(0.5);
        let after = check(&state, EditCommand::RemoveTrack { track_id: 1 });
        assert_eq!((after.tracks.len(), starts(&after)), (2, vec![(3, 2, 4.0)]));
        let insert = EditCommand::InsertTrack {
            index: 1,
            track: Box::new(Track::new(7, "New")),
            clips: Vec::new(),
            automation: Vec::new(),
        };
        let after = check(&state, insert);
        let ids: Vec<u64> = after.tracks.iter().map(|track| track.id).collect();
        assert_eq!(ids, [1, 7, 2, 3]);
    }

    #[test]
    fn changes_the_settings_of_the_arrangement() {
        let start = arrangement();
        let after = check(&start, EditCommand::SetBpm { bpm: 60.0 });
        assert_eq!((after.bpm, after.clips[0].length_beats), (60.0, 4.0));

        let range = |start, end| EditCommand::SetLoopRange { start, end };
        let looped = check(&start, range(8.0, 4.0));
        let expected = TimeSelection {
            start: 4.0,
            end: 8.0,
        };
        assert_eq!(looped.loop_range, Some(expected));
        check(&looped, range(1.0, 2.0));
        let after = check(&looped, EditCommand::ClearLoopRange);
        assert_eq!(after.loop_range, None);

        let after = check(&start, EditCommand::SetSnap { enabled: false });
        assert_eq!(after.snap_step(), None);
        let grid = SnapGrid::Bar;
        let after = check(&start, EditCommand::SetSnapGrid { grid });
        assert_eq!(after.snap_step(), Some(4.0));
    }

    #[test]
    fn batches_are_one_step() {
        let move_to = |clip_id, start_beat| EditCommand::MoveClip {
            clip_id,
            track_id: 3,
            start_beat,
        };
        let split = |clip_id, at_beat| EditCommand::SplitClip { clip_id, at_beat };
        // Each command depends on those before it.
        let commands = vec![
            split(1, 4.0),
            move_to(4, 20.0),
            split(4, 21.0),
            move_to(1, 2.0),
        ];
        let after = check(&arrangement(), EditCommand::batch(commands));
        assert_eq!(
            starts(&after),
            [
                (1, 3, 2.0),
                (2, 1, 10.0),
                (3, 2, 4.0),
                (4, 3, 20.0),
                (5, 3, 21.0)
            ]
        );
        assert_eq!(EditCommand::batch(vec![split(1, 2.0)]), split(1, 2.0));

        // If one of them fails, nothing happens.
        let mut state = arrangement();
        let failing = EditCommand::batch(vec![move_to(1, 9.0), move_to(99, 1.0)]);
        assert_eq!(failing.apply(&mut state), Err(EditError::ClipNotFound));
        assert_eq!(failing.inverse(&state), Err(EditError::ClipNotFound));
        assert_eq!(state, arrangement());
    }

    #[test]
    fn impossible_commands_change_nothing() {
        let clipboard = Clipboard::copy(&arrangement(), &BTreeSet::from([1]));
        let nan = f64::NAN;
        let move_to = |clip_id, track_id, start_beat| EditCommand::MoveClip {
            clip_id,
            track_id,
            start_beat,
        };
        let paste = |track_id, start_beat| EditCommand::PasteClips {
            clipboard: clipboard.clone(),
            track_id,
            start_beat,
        };
        let split = |at_beat| EditCommand::SplitClip {
            clip_id: 2,
            at_beat,
        };
        for (command, error) in [
            (move_to(9, 1, 0.0), EditError::ClipNotFound),
            (move_to(1, 9, 0.0), EditError::TrackNotFound),
            (move_to(1, 1, nan), EditError::InvalidTime),
            (split(10.0), EditError::CannotSplitThere),
            (split(18.0), EditError::CannotSplitThere),
            (split(nan), EditError::CannotSplitThere),
            (paste(9, 0.0), EditError::TrackNotFound),
            (paste(1, nan), EditError::InvalidTime),
            (
                EditCommand::DeleteClips { ids: vec![1, 9] },
                EditError::ClipNotFound,
            ),
            (
                EditCommand::DuplicateClips { ids: vec![9] },
                EditError::ClipNotFound,
            ),
            (
                EditCommand::TrimClipLeft {
                    clip_id: 1,
                    new_start_beat: nan,
                },
                EditError::InvalidTime,
            ),
            (
                EditCommand::PutClips {
                    clips: vec![clip(1, 1, 5.0), clip(2, 9, 0.0)],
                },
                EditError::TrackNotFound,
            ),
            (
                EditCommand::RemoveTrack { track_id: 9 },
                EditError::TrackNotFound,
            ),
            (EditCommand::SetBpm { bpm: nan }, EditError::InvalidTime),
            (
                EditCommand::SetLoopRange {
                    start: 2.0,
                    end: 2.0,
                },
                EditError::InvalidTime,
            ),
        ] {
            let mut state = arrangement();
            state.unused_clip_id = 4;
            let before = state.clone();
            assert_eq!(command.apply(&mut state), Err(error), "{command:?}");
            assert_eq!(state.clips, before.clips);
            assert_eq!(state.tracks, before.tracks);
            assert_eq!(state.bpm, before.bpm);
        }
    }

    #[test]
    fn only_some_commands_create_clips() {
        let split = EditCommand::SplitClip {
            clip_id: 1,
            at_beat: 1.0,
        };
        let delete = EditCommand::DeleteClips { ids: vec![1] };
        assert!(split.creates_clips() && !delete.creates_clips());
        assert!(EditCommand::batch(vec![delete.clone(), split]).creates_clips());
        assert!(!EditCommand::batch(vec![delete.clone(), delete]).creates_clips());
    }
}
