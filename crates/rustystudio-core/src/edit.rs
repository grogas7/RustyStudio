//! Changes to an arrangement that can be undone.
//!
//! An [`EditCommand`] describes a change, can [`apply`](EditCommand::apply) it, and knows its
//! [`inverse`](EditCommand::inverse). The [`UndoStack`](crate::undo::UndoStack) is built on
//! that. Commands are plain data without any audio, so they can be saved.
//!
//! Those for the [`mixer`] are in a module of their own.

mod mixer;

use std::collections::BTreeSet;
use std::fmt;

use serde_derive::{Deserialize, Serialize};

use crate::arrangement::{
    AnyClip, Arrangement, ClipRef, MIN_CLIP_BEATS, SnapGrid, TimeSelection, Track,
};
use crate::automation::{
    AutomationError, AutomationLane, AutomationMode, AutomationTarget, MAX_AUTOMATION_LANES,
};
use crate::midi::{MAX_NOTES_PER_CLIP, MAX_VELOCITY, MidiClip, MidiNote};
use crate::mixer::{MixerError, PluginPlace, StripId};
pub use mixer::{MixerEdit, PlacedSend, TrackInstrument};

/// A change to an [`Arrangement`].
///
/// Beats are taken as they are. Snapping them to the grid is up to the caller.
///
/// The commands for clips work on clips with audio and on those with notes. The ones for notes
/// refer to them by their index in the clip. That stays the same for all notes until one before
/// it is deleted, because new notes are added at the end.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum EditCommand {
    MoveClip {
        clip_id: u64,
        track_id: u64,
        start_beat: f64,
    },
    /// See [`AnyClip::trim_left`].
    TrimClipLeft {
        clip_id: u64,
        new_start_beat: f64,
    },
    /// See [`AnyClip::trim_right`].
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
        clips: Vec<AnyClip>,
    },
    /// Adds an empty clip for notes.
    AddMidiClip {
        track_id: u64,
        start_beat: f64,
        length_beats: f64,
        name: String,
    },
    /// Adds clips with notes exactly as they are given. This is how a recording is added.
    AddMidiClips {
        clips: Vec<MidiClip>,
    },
    /// Adds a note after all others of the clip.
    AddNote {
        clip_id: u64,
        note: MidiNote,
    },
    /// The beat is counted from the start of the clip.
    MoveNote {
        clip_id: u64,
        note_index: usize,
        start_beat: f64,
        pitch: u8,
    },
    ResizeNote {
        clip_id: u64,
        note_index: usize,
        length_beats: f64,
    },
    DeleteNotes {
        clip_id: u64,
        note_indices: Vec<usize>,
    },
    SetNotesVelocity {
        clip_id: u64,
        note_indices: Vec<usize>,
        velocity: u8,
    },
    /// Renames a clip with notes. Those with audio are named after their file.
    SetClipName {
        clip_id: u64,
        name: String,
    },
    /// Adds a track with its clips and its automation. Leaves out its sends to buses that do
    /// not exist.
    InsertTrack {
        /// How many tracks are above it.
        index: usize,
        track: Box<Track>,
        clips: Vec<AnyClip>,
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
    /// Without its last point, a parameter is not automated any more, unless its lane is there to be written.
    DeleteAutomationPoint {
        target: AutomationTarget,
        index: usize,
    },
    /// A parameter that is not automated yet gets a lane without any points, which goes again if that is only
    /// read.
    SetAutomationMode {
        target: AutomationTarget,
        mode: AutomationMode,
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
    /// A change to the settings of tracks, buses, sends or the master, or to effects and instruments.
    Mixer(MixerEdit),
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
    /// Not a number.
    InvalidValue,
    /// Notes can only be in a clip that is made for them.
    NotMidi,
    NoteNotFound,
    /// The pitch, velocity, channel or length is not valid.
    InvalidNote,
    /// In a single clip.
    TooManyNotes,
    /// Something does not exist, or is beyond the limits of the mixer.
    Mixer(MixerError),
    Automation(AutomationError),
}

impl From<MixerError> for EditError {
    fn from(error: MixerError) -> Self {
        Self::Mixer(error)
    }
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
            Self::InvalidValue => "the value is not valid",
            Self::NotMidi => "the clip has audio and no notes",
            Self::NoteNotFound => "the note does not exist any more",
            Self::InvalidNote => "the note is not valid",
            Self::TooManyNotes => {
                return write!(f, "a clip can have at most {MAX_NOTES_PER_CLIP} notes");
            }
            Self::Mixer(error) => return error.fmt(f),
            Self::Automation(error) => return error.fmt(f),
        })
    }
}

impl std::error::Error for EditError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Mixer(error) => Some(error),
            Self::Automation(error) => Some(error),
            _ => None,
        }
    }
}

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
            Self::SplitClip { .. }
            | Self::DuplicateClips { .. }
            | Self::PasteClips { .. }
            | Self::AddMidiClip { .. } => true,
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
            | Self::SetAutomationMode { target, .. }
            | Self::ClearAutomationLane { target }
            | Self::PutAutomationLane {
                lane: AutomationLane { target, .. },
            } if gone(*target) => return None,
            Self::InsertTrack { automation, .. } => automation.retain(|lane| !gone(lane.target)),
            Self::Mixer(edit) => {
                if let Some(automation) = edit.automation_mut() {
                    automation.retain(|lane| !gone(lane.target));
                }
            }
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

    /// What is left of this command if a plugin is gone for good, given its
    /// [identity](Arrangement::plugin_identity), or `None` if that is nothing.
    pub(crate) fn without_plugin(mut self, identity: PluginPlace) -> Option<Self> {
        match &mut self {
            Self::Mixer(edit) if edit.is_about_plugin(identity) => return None,
            Self::Batch { commands } => {
                let rest = std::mem::take(commands).into_iter();
                commands.extend(rest.filter_map(|command| command.without_plugin(identity)));
                if commands.is_empty() {
                    return None;
                }
            }
            _ => {}
        }
        Some(self)
    }

    /// Adds the [identities](Arrangement::plugin_identity) of all plugins that the command can bring back.
    pub(crate) fn add_plugins(&self, plugins: &mut BTreeSet<PluginPlace>) {
        match self {
            Self::InsertTrack { track, .. } => {
                mixer::add_effects(StripId::Track(track.id), &track.effects, plugins);
                if track.instrument_plugin.is_some() {
                    let strip = StripId::Instrument(track.id);
                    plugins.insert(PluginPlace::new(strip, track.instrument_slot));
                }
            }
            Self::Mixer(edit) => edit.add_plugins(plugins),
            Self::Batch { commands } => {
                for command in commands {
                    command.add_plugins(plugins);
                }
            }
            _ => {}
        }
    }

    /// The parameter whose value the command sets, if that is all it does. Those of plugins are missing here,
    /// because only whoever knows the plugin can tell what automation calls them.
    pub fn target(&self) -> Option<AutomationTarget> {
        match *self {
            Self::Mixer(ref edit) => edit.target(),
            _ => None,
        }
    }

    /// All parameters of plugins that the command changes: the [identity](Arrangement::plugin_identity) of
    /// the plugin, the ID and the new value. They are not a part of the arrangement, so whoever carries out
    /// the command has to send them to the plugin.
    pub fn plugin_params(&self) -> Vec<(PluginPlace, u32, f64)> {
        match self {
            Self::Mixer(MixerEdit::SetPluginParam {
                plugin,
                param_id,
                to,
                ..
            }) => vec![(*plugin, *param_id, *to)],
            Self::Batch { commands } => commands.iter().flat_map(Self::plugin_params).collect(),
            _ => Vec::new(),
        }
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
                let mut clip = clip(arrangement, *clip_id)?;
                clip.move_to(*track_id, start_beat);
                arrangement.put_clip(clip);
            }
            Self::TrimClipLeft {
                clip_id,
                new_start_beat,
            } => {
                let start_beat = valid(*new_start_beat)?;
                let mut clip = clip(arrangement, *clip_id)?;
                clip.trim_left(start_beat, bpm);
                arrangement.put_clip(clip);
            }
            Self::TrimClipRight {
                clip_id,
                new_length_beats,
            } => {
                let length_beats = valid(*new_length_beats)?;
                let mut clip = clip(arrangement, *clip_id)?;
                clip.trim_right(length_beats, bpm);
                arrangement.put_clip(clip);
            }
            Self::SplitClip { clip_id, at_beat } => {
                let new_id = arrangement.next_clip_id();
                let mut left = clip(arrangement, *clip_id)?;
                let right = left.split_off(*at_beat, bpm, new_id);
                let right = right.ok_or(EditError::CannotSplitThere)?;
                arrangement.put_clip(left);
                arrangement.put_clip(right);
                arrangement.unused_clip_id = new_id + 1;
            }
            Self::DeleteClips { ids } => {
                clips_exist(arrangement, ids)?;
                arrangement.remove_clips(|clip| ids.contains(&clip.id()));
            }
            Self::DuplicateClips { ids } => {
                let originals = clips(arrangement, ids)?;
                let length = span(&originals).map_or(0.0, |span| span.end - span.start);
                for mut clip in originals {
                    let start_beat = clip.as_ref().start_beat() + length;
                    clip.move_to(clip.as_ref().track_id(), start_beat);
                    add_new_clip(arrangement, clip);
                }
            }
            Self::PasteClips {
                clipboard,
                track_id,
                start_beat,
            } => {
                for clip in clipboard.placed(arrangement, *track_id, valid(*start_beat)?)? {
                    add_new_clip(arrangement, clip);
                }
            }
            Self::PutClips { clips } => put_clips(arrangement, clips.iter().map(Into::into))?,
            Self::AddMidiClip {
                track_id,
                start_beat,
                length_beats,
                name,
            } => {
                track_exists(arrangement, *track_id)?;
                let mut clip = MidiClip {
                    id: 0,
                    track_id: *track_id,
                    start_beat: valid(*start_beat)?.max(0.0),
                    length_beats: valid(*length_beats)?.max(MIN_CLIP_BEATS),
                    name: arrangement.new_midi_clip_name(),
                    notes: Vec::new(),
                };
                clip.set_name(name);
                add_new_clip(arrangement, clip.into());
            }
            Self::AddMidiClips { clips } => {
                put_clips(arrangement, clips.iter().map(ClipRef::Midi))?;
            }
            Self::AddNote { clip_id, note } => {
                let clip = midi_clip_mut(arrangement, *clip_id)?;
                if clip.notes.len() >= MAX_NOTES_PER_CLIP {
                    return Err(EditError::TooManyNotes);
                }
                clip.notes.push(valid_note(*note)?);
            }
            Self::MoveNote {
                clip_id,
                note_index,
                start_beat,
                pitch,
            } => {
                let note = note_mut(arrangement, *clip_id, *note_index)?;
                *note = valid_note(MidiNote {
                    start_beat: *start_beat,
                    pitch: *pitch,
                    ..*note
                })?;
            }
            Self::ResizeNote {
                clip_id,
                note_index,
                length_beats,
            } => {
                let note = note_mut(arrangement, *clip_id, *note_index)?;
                *note = valid_note(MidiNote {
                    length_beats: *length_beats,
                    ..*note
                })?;
            }
            Self::DeleteNotes {
                clip_id,
                note_indices,
            } => {
                let clip = clip_with_notes(arrangement, *clip_id, note_indices)?;
                let gone: BTreeSet<usize> = note_indices.iter().copied().collect();
                let mut index = 0..;
                clip.notes
                    .retain(|_| !index.next().is_some_and(|index| gone.contains(&index)));
            }
            Self::SetNotesVelocity {
                clip_id,
                note_indices,
                velocity,
            } => {
                if !(1..=MAX_VELOCITY).contains(velocity) {
                    return Err(EditError::InvalidNote);
                }
                let clip = clip_with_notes(arrangement, *clip_id, note_indices)?;
                for index in note_indices {
                    if let Some(note) = clip.notes.get_mut(*index) {
                        note.velocity = *velocity;
                    }
                }
            }
            Self::SetClipName { clip_id, name } => {
                midi_clip_mut(arrangement, *clip_id)?.set_name(name);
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
                check_notes(clips.iter().map(Into::into))?;
                if arrangement.automation.len() + automation.len() > MAX_AUTOMATION_LANES {
                    return Err(AutomationError::TooManyLanes.into());
                }
                arrangement.tracks.insert(index, track);
                for lane in automation {
                    // Fails for a send that has been left out.
                    let _ = arrangement.put_lane(lane.clone());
                }
                put_clips(arrangement, clips.iter().map(Into::into))?;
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
                if lane.points.is_empty() && !lane.mode.writes() {
                    arrangement.remove_lane(*target)?;
                }
            }
            Self::SetAutomationMode { target, mode } => {
                let (target, mode) = (*target, *mode);
                match arrangement.lane(target) {
                    Some(lane) if lane.points.is_empty() && mode == AutomationMode::Read => {
                        arrangement.remove_lane(target)?;
                    }
                    Some(_) => arrangement.lane_mut(target)?.mode = mode,
                    None if mode == AutomationMode::Read => {
                        return Err(AutomationError::LaneNotFound.into());
                    }
                    None => arrangement.put_lane(AutomationLane {
                        mode,
                        ..AutomationLane::new(target)
                    })?,
                }
            }
            Self::ClearAutomationLane { target } => arrangement.remove_lane(*target)?,
            Self::PutAutomationLane { lane } => arrangement.put_lane(lane.clone())?,
            Self::Mixer(edit) => edit.apply(arrangement)?,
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
            let clips = vec![clip(before, *id)?];
            Ok(Self::PutClips { clips })
        };
        let note = |clip_id: u64, index: usize| -> Result<&MidiNote, EditError> {
            let notes = &midi_clip(before, clip_id)?.notes;
            notes.get(index).ok_or(EditError::NoteNotFound)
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
                let clip = before.any_clip(*clip_id).ok_or(EditError::ClipNotFound)?;
                Self::MoveClip {
                    clip_id: clip.id(),
                    track_id: clip.track_id(),
                    start_beat: clip.start_beat(),
                }
            }
            Self::TrimClipLeft { clip_id, .. } | Self::TrimClipRight { clip_id, .. } => {
                put_back(clip_id)?
            }
            Self::SplitClip { clip_id, .. } => Self::Batch {
                commands: vec![delete_new(1), put_back(clip_id)?],
            },
            Self::DeleteClips { ids } => Self::PutClips {
                clips: clips(before, ids)?,
            },
            Self::DuplicateClips { ids } => delete_new(clips(before, ids)?.len()),
            Self::PasteClips { clipboard, .. } => delete_new(clipboard.clips.len()),
            Self::AddMidiClip { .. } => delete_new(1),
            Self::PutClips { clips } => take_back(before, clips.iter().map(Into::into)),
            Self::AddMidiClips { clips } => take_back(before, clips.iter().map(ClipRef::Midi)),
            Self::AddNote { clip_id, .. } => Self::DeleteNotes {
                clip_id: *clip_id,
                note_indices: vec![midi_clip(before, *clip_id)?.notes.len()],
            },
            Self::MoveNote {
                clip_id,
                note_index,
                ..
            } => {
                let note = note(*clip_id, *note_index)?;
                Self::MoveNote {
                    clip_id: *clip_id,
                    note_index: *note_index,
                    start_beat: note.start_beat,
                    pitch: note.pitch,
                }
            }
            Self::ResizeNote {
                clip_id,
                note_index,
                ..
            } => Self::ResizeNote {
                clip_id: *clip_id,
                note_index: *note_index,
                length_beats: note(*clip_id, *note_index)?.length_beats,
            },
            // The notes have to return to their places among the others, and with the velocity
            // that each of them had.
            Self::DeleteNotes { clip_id, .. } | Self::SetNotesVelocity { clip_id, .. } => {
                put_back(clip_id)?
            }
            Self::SetClipName { clip_id, .. } => Self::SetClipName {
                clip_id: *clip_id,
                name: midi_clip(before, *clip_id)?.name.clone(),
            },
            Self::InsertTrack { track, .. } => Self::RemoveTrack { track_id: track.id },
            Self::RemoveTrack { track_id } => {
                let index = before.track_index(*track_id);
                let index = index.ok_or(EditError::TrackNotFound)?;
                let clips = before.all_clips();
                Self::InsertTrack {
                    index,
                    track: Box::new(before.tracks[index].clone()),
                    clips: clips
                        .filter(|clip| clip.track_id() == *track_id)
                        .map(ClipRef::to_owned)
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
                Some(lane) if lane.points.is_empty() => put_lane_back(*target)?,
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
            Self::SetAutomationMode { target, .. } => match before.lane(*target) {
                Some(lane) if lane.points.is_empty() => put_lane_back(*target)?,
                Some(lane) => Self::SetAutomationMode {
                    target: *target,
                    mode: lane.mode,
                },
                None => Self::ClearAutomationLane { target: *target },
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
            Self::Mixer(edit) => Self::Mixer(edit.inverse(before)?),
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

fn valid_note(note: MidiNote) -> Result<MidiNote, EditError> {
    Some(note)
        .filter(MidiNote::is_valid)
        .ok_or(EditError::InvalidNote)
}

fn clip(arrangement: &Arrangement, id: u64) -> Result<AnyClip, EditError> {
    let clip = arrangement.any_clip(id).map(ClipRef::to_owned);
    clip.ok_or(EditError::ClipNotFound)
}

/// The clips with these IDs, in the order of their IDs.
fn clips(arrangement: &Arrangement, ids: &[u64]) -> Result<Vec<AnyClip>, EditError> {
    clips_exist(arrangement, ids)?;
    let clips = arrangement.all_clips();
    Ok(clips
        .filter(|clip| ids.contains(&clip.id()))
        .map(ClipRef::to_owned)
        .collect())
}

fn clips_exist(arrangement: &Arrangement, ids: &[u64]) -> Result<(), EditError> {
    let exists = |id: &u64| arrangement.any_clip(*id).is_some();
    ids.iter()
        .all(exists)
        .then_some(())
        .ok_or(EditError::ClipNotFound)
}

fn midi_clip(arrangement: &Arrangement, id: u64) -> Result<&MidiClip, EditError> {
    match arrangement.any_clip(id) {
        Some(ClipRef::Midi(clip)) => Ok(clip),
        Some(ClipRef::Audio(_)) => Err(EditError::NotMidi),
        None => Err(EditError::ClipNotFound),
    }
}

fn midi_clip_mut(arrangement: &mut Arrangement, id: u64) -> Result<&mut MidiClip, EditError> {
    midi_clip(arrangement, id)?;
    let mut clips = arrangement.midi_clips.iter_mut();
    clips
        .find(|clip| clip.id == id)
        .ok_or(EditError::ClipNotFound)
}

fn note_mut(
    arrangement: &mut Arrangement,
    clip_id: u64,
    index: usize,
) -> Result<&mut MidiNote, EditError> {
    let notes = &mut midi_clip_mut(arrangement, clip_id)?.notes;
    notes.get_mut(index).ok_or(EditError::NoteNotFound)
}

/// A clip that has notes with all of these indices.
fn clip_with_notes<'a>(
    arrangement: &'a mut Arrangement,
    clip_id: u64,
    indices: &[usize],
) -> Result<&'a mut MidiClip, EditError> {
    let clip = midi_clip_mut(arrangement, clip_id)?;
    if indices.iter().all(|index| *index < clip.notes.len()) {
        Ok(clip)
    } else {
        Err(EditError::NoteNotFound)
    }
}

/// Checks that no clip has more notes than allowed, and that all of them are valid.
fn check_notes<'a>(clips: impl Iterator<Item = ClipRef<'a>>) -> Result<(), EditError> {
    for clip in clips {
        if let ClipRef::Midi(clip) = clip {
            if clip.notes.len() > MAX_NOTES_PER_CLIP {
                return Err(EditError::TooManyNotes);
            }
            if !clip.notes.iter().all(MidiNote::is_valid) {
                return Err(EditError::InvalidNote);
            }
        }
    }
    Ok(())
}

fn track_exists(arrangement: &Arrangement, id: u64) -> Result<(), EditError> {
    let track = arrangement.track(id);
    track.map(|_| ()).ok_or(EditError::TrackNotFound)
}

/// Adds a clip under a new ID.
fn add_new_clip(arrangement: &mut Arrangement, mut clip: AnyClip) {
    clip.set_id(arrangement.new_clip_id());
    arrangement.put_clip(clip);
}

/// Adds clips, or replaces those with the same ID. Either all of them or none.
fn put_clips<'a>(
    arrangement: &mut Arrangement,
    clips: impl Iterator<Item = ClipRef<'a>> + Clone,
) -> Result<(), EditError> {
    for clip in clips.clone() {
        track_exists(arrangement, clip.track_id())?;
    }
    check_notes(clips.clone())?;
    for clip in clips {
        arrangement.put_clip(clip.to_owned());
    }
    Ok(())
}

/// The command that undoes adding or replacing these clips.
fn take_back<'a>(
    before: &Arrangement,
    clips: impl Iterator<Item = ClipRef<'a>> + Clone,
) -> EditCommand {
    let old = |clip: ClipRef| before.any_clip(clip.id()).map(ClipRef::to_owned);
    let new = clips.clone().filter(|clip| old(*clip).is_none());
    let ids: Vec<u64> = new.map(ClipRef::id).collect();
    let old: Vec<AnyClip> = clips.filter_map(old).collect();
    match (old.is_empty(), ids.is_empty()) {
        (true, _) => EditCommand::DeleteClips { ids },
        (false, true) => EditCommand::PutClips { clips: old },
        (false, false) => EditCommand::Batch {
            commands: vec![
                EditCommand::DeleteClips { ids },
                EditCommand::PutClips { clips: old },
            ],
        },
    }
}

/// From the beginning of the first to the end of the last clip.
fn span<'a>(clips: impl IntoIterator<Item = &'a AnyClip>) -> Option<TimeSelection> {
    clips
        .into_iter()
        .map(|clip| TimeSelection {
            start: clip.as_ref().start_beat(),
            end: clip.as_ref().end_beat(),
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
    /// How far it begins after the first one, in beats.
    distance: f64,
    clip: AnyClip,
}

impl Clipboard {
    pub fn copy(arrangement: &Arrangement, ids: &BTreeSet<u64>) -> Self {
        let clips = arrangement.all_clips();
        let clips: Vec<ClipRef> = clips.filter(|clip| ids.contains(&clip.id())).collect();
        let starts = clips.iter().map(|clip| clip.start_beat());
        let start = starts.reduce(f64::min).unwrap_or(0.0);
        let row = |clip: ClipRef| arrangement.track_index(clip.track_id()).unwrap_or(0);
        let top = clips.iter().map(|clip| row(*clip)).min().unwrap_or(0);
        Self {
            bpm: arrangement.bpm,
            clips: clips
                .into_iter()
                .map(|clip| CopiedClip {
                    row: row(clip) - top,
                    distance: clip.start_beat() - start,
                    clip: clip.to_owned(),
                })
                .collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
    }

    /// The names of the clips, one per line.
    pub fn names(&self) -> String {
        let clips = self.clips.iter();
        let names: Vec<_> = clips.map(|copied| copied.clip.as_ref().name()).collect();
        names.join("\n")
    }

    /// The clips as [`EditCommand::PasteClips`] adds them, but with their old IDs.
    fn placed(
        &self,
        arrangement: &Arrangement,
        track_id: u64,
        start_beat: f64,
    ) -> Result<Vec<AnyClip>, EditError> {
        let target = arrangement.track_index(track_id);
        let target = target.ok_or(EditError::TrackNotFound)?;
        let last = arrangement.tracks.len() - 1;
        let rows = self.clips.iter().map(|copied| copied.row).max();
        let top = target.min(last.saturating_sub(rows.unwrap_or(0)));
        Ok(self
            .clips
            .iter()
            .map(|copied| {
                let track = &arrangement.tracks[(top + copied.row).min(last)];
                let mut clip = copied.clip.clone();
                clip.move_to(track.id, start_beat.max(0.0) + copied.distance);
                clip.change_tempo(self.bpm, arrangement.bpm);
                clip
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arrangement::Clip;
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
            missing: false,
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
        let put = |clips: Vec<Clip>| EditCommand::PutClips {
            clips: clips.into_iter().map(Into::into).collect(),
        };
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
                    clips: vec![clip(1, 1, 5.0).into(), clip(2, 9, 0.0).into()],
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

    fn note(pitch: u8, start_beat: f64, length_beats: f64) -> MidiNote {
        MidiNote {
            pitch,
            velocity: 100,
            start_beat,
            length_beats,
            channel: 0,
        }
    }

    /// Like [`arrangement`], and clip 4 with three notes from beat 20 to 28 on the third track.
    fn with_notes() -> Arrangement {
        let mut arrangement = arrangement();
        arrangement.midi_clips = vec![MidiClip {
            id: 4,
            track_id: 3,
            start_beat: 20.0,
            length_beats: 8.0,
            name: "Notes".into(),
            notes: vec![note(60, 0.0, 1.0), note(64, 3.0, 2.0), note(67, 6.0, 1.0)],
        }];
        arrangement
    }

    fn all_starts(arrangement: &Arrangement) -> Vec<(u64, u64, f64)> {
        let clips = arrangement.all_clips();
        clips
            .map(|c| (c.id(), c.track_id(), c.start_beat()))
            .collect()
    }

    #[test]
    fn clip_commands_work_on_notes_as_well() {
        let start = with_notes();
        let moved = check(
            &start,
            EditCommand::MoveClip {
                clip_id: 4,
                track_id: 1,
                start_beat: 2.5,
            },
        );
        assert_eq!(all_starts(&moved)[3], (4, 1, 2.5));
        assert_eq!(moved.midi_clips[0].notes, start.midi_clips[0].notes);

        let trimmed = check(
            &start,
            EditCommand::TrimClipLeft {
                clip_id: 4,
                new_start_beat: 22.0,
            },
        );
        let clip = &trimmed.midi_clips[0];
        assert_eq!((clip.start_beat, clip.length_beats), (22.0, 6.0));
        assert_eq!(clip.notes[1], note(64, 1.0, 2.0));
        let trimmed = check(
            &start,
            EditCommand::TrimClipRight {
                clip_id: 4,
                new_length_beats: 40.0,
            },
        );
        assert_eq!(trimmed.midi_clips[0].length_beats, 40.0);

        // The second note is divided.
        let split = EditCommand::SplitClip {
            clip_id: 4,
            at_beat: 24.0,
        };
        let after = check(&start, split);
        let [left, right] = &after.midi_clips[..] else {
            panic!("{:?}", after.midi_clips);
        };
        assert_eq!((left.id, right.id), (4, 5));
        assert_eq!(left.notes, [note(60, 0.0, 1.0), note(64, 3.0, 1.0)]);
        assert_eq!(right.notes, [note(64, 0.0, 1.0), note(67, 2.0, 1.0)]);

        let after = check(&start, EditCommand::DeleteClips { ids: vec![4, 1] });
        assert_eq!(all_starts(&after), [(2, 1, 10.0), (3, 2, 4.0)]);
        // Clips of both kinds at once: from beat 4 to 28.
        let after = check(&start, EditCommand::DuplicateClips { ids: vec![3, 4] });
        assert_eq!(all_starts(&after)[4..], [(5, 2, 28.0), (6, 3, 44.0)]);
        assert_eq!(after.midi_clips[1].notes, start.midi_clips[0].notes);
        let after = check(&start, EditCommand::RemoveTrack { track_id: 3 });
        assert!(after.midi_clips.is_empty() && after.clips.len() == 3);
    }

    #[test]
    fn copies_clips_of_both_kinds() {
        let start = with_notes();
        let clipboard = Clipboard::copy(&start, &BTreeSet::from([3, 4]));
        assert_eq!(clipboard.names(), "3.wav\nNotes");
        let mut state = start.clone();
        state.set_bpm(60.0);
        let paste = EditCommand::PasteClips {
            clipboard,
            track_id: 1,
            start_beat: 40.0,
        };
        let after = check(&state, paste);
        assert_eq!(all_starts(&after)[4..], [(5, 1, 40.0), (6, 2, 56.0)]);
        // The audio has the same duration at the slower tempo, and the notes the same beats.
        let lengths = (
            after.clips[3].length_beats,
            after.midi_clips[1].length_beats,
        );
        assert_eq!(lengths, (4.0, 8.0));
    }

    #[test]
    fn adds_clips_for_notes() {
        let add = |start_beat, length_beats, name: &str| EditCommand::AddMidiClip {
            track_id: 2,
            start_beat,
            length_beats,
            name: name.into(),
        };
        assert!(add(0.0, 1.0, "").creates_clips());
        let after = check(&with_notes(), add(3.0, 16.0, "Melody"));
        let clip = &after.midi_clips[1];
        assert_eq!((clip.id, clip.track_id), (5, 2));
        assert_eq!((clip.start_beat, clip.length_beats), (3.0, 16.0));
        assert!(clip.name == "Melody" && clip.notes.is_empty());
        let clip = &check(&arrangement(), add(-1.0, 0.0, "")).midi_clips[0];
        assert_eq!((clip.start_beat, clip.length_beats), (0.0, MIN_CLIP_BEATS));
        assert_eq!(clip.name, "MIDI 1");

        // Clips that come with their notes, as from a recording.
        let mut recorded = with_notes().midi_clips[0].clone();
        recorded.id = 9;
        let clips = vec![recorded.clone()];
        let after = check(&with_notes(), EditCommand::AddMidiClips { clips });
        assert_eq!(after.midi_clips[1], recorded);
        assert_eq!(after.next_clip_id(), 10);
    }

    #[test]
    fn changes_notes() {
        let start = with_notes();
        let notes = |after: &Arrangement| after.midi_clips[0].notes.clone();
        let [first, second, third] = [0, 1, 2].map(|index| notes(&start)[index]);

        let new = note(72, 1.0, 0.5);
        let add = EditCommand::AddNote {
            clip_id: 4,
            note: new,
        };
        let after = check(&start, add);
        assert_eq!(notes(&after), [first, second, third, new]);
        let after = check(
            &start,
            EditCommand::MoveNote {
                clip_id: 4,
                note_index: 1,
                start_beat: 0.5,
                pitch: 40,
            },
        );
        assert_eq!(notes(&after), [first, note(40, 0.5, 2.0), third]);
        let after = check(
            &start,
            EditCommand::ResizeNote {
                clip_id: 4,
                note_index: 2,
                length_beats: 0.25,
            },
        );
        assert_eq!(notes(&after), [first, second, note(67, 6.0, 0.25)]);
        let after = check(
            &start,
            EditCommand::DeleteNotes {
                clip_id: 4,
                note_indices: vec![2, 0],
            },
        );
        assert_eq!(notes(&after), [second]);

        let mut mixed = start.clone();
        mixed.midi_clips[0].notes[1].velocity = 20;
        let after = check(
            &mixed,
            EditCommand::SetNotesVelocity {
                clip_id: 4,
                note_indices: vec![0, 1],
                velocity: 64,
            },
        );
        let velocities: Vec<u8> = notes(&after).iter().map(|note| note.velocity).collect();
        assert_eq!(velocities, [64, 64, 100]);
        let rename = EditCommand::SetClipName {
            clip_id: 4,
            name: "Lead".into(),
        };
        assert_eq!(check(&start, rename).midi_clips[0].name, "Lead");
    }

    /// Several notes that are moved or pasted together are one step.
    #[test]
    fn notes_change_in_batches() {
        let start = with_notes();
        let move_note = |note_index, pitch| EditCommand::MoveNote {
            clip_id: 4,
            note_index,
            start_beat: 1.0,
            pitch,
        };
        let commands = vec![
            move_note(2, 50),
            move_note(0, 51),
            EditCommand::AddNote {
                clip_id: 4,
                note: note(1, 2.0, 1.0),
            },
            EditCommand::AddNote {
                clip_id: 4,
                note: note(2, 2.0, 1.0),
            },
            // The one that has just been added.
            move_note(3, 3),
        ];
        let after = check(&start, EditCommand::batch(commands));
        let pitches: Vec<u8> = after.midi_clips[0].notes.iter().map(|n| n.pitch).collect();
        assert_eq!(pitches, [51, 64, 50, 3, 2]);
    }

    #[test]
    fn impossible_note_edits_change_nothing() {
        let add = |clip_id, note| EditCommand::AddNote { clip_id, note };
        let move_note = |note_index, start_beat, pitch| EditCommand::MoveNote {
            clip_id: 4,
            note_index,
            start_beat,
            pitch,
        };
        let resize = |length_beats| EditCommand::ResizeNote {
            clip_id: 4,
            note_index: 0,
            length_beats,
        };
        let velocity = |note_indices, velocity| EditCommand::SetNotesVelocity {
            clip_id: 4,
            note_indices,
            velocity,
        };
        let delete = |clip_id, note_indices| EditCommand::DeleteNotes {
            clip_id,
            note_indices,
        };
        let new_clip = |track_id, start_beat| EditCommand::AddMidiClip {
            track_id,
            start_beat,
            length_beats: 4.0,
            name: String::new(),
        };
        let good = note(60, 0.0, 1.0);
        let full = MidiClip {
            notes: vec![good; MAX_NOTES_PER_CLIP + 1],
            ..with_notes().midi_clips[0].clone()
        };
        let broken = MidiClip {
            notes: vec![note(200, 0.0, 1.0)],
            ..full.clone()
        };
        for (command, error) in [
            (add(9, good), EditError::ClipNotFound),
            (add(1, good), EditError::NotMidi),
            (add(4, note(128, 0.0, 1.0)), EditError::InvalidNote),
            (move_note(3, 0.0, 60), EditError::NoteNotFound),
            (move_note(0, f64::NAN, 60), EditError::InvalidNote),
            (move_note(0, 0.0, 128), EditError::InvalidNote),
            (resize(0.0), EditError::InvalidNote),
            (velocity(vec![0], 0), EditError::InvalidNote),
            (velocity(vec![0], 128), EditError::InvalidNote),
            (velocity(vec![0, 3], 1), EditError::NoteNotFound),
            (delete(4, vec![0, 3]), EditError::NoteNotFound),
            (delete(1, vec![0]), EditError::NotMidi),
            (new_clip(9, 0.0), EditError::TrackNotFound),
            (new_clip(1, f64::NAN), EditError::InvalidTime),
            (
                EditCommand::AddMidiClips { clips: vec![full] },
                EditError::TooManyNotes,
            ),
            (
                EditCommand::AddMidiClips {
                    clips: vec![broken],
                },
                EditError::InvalidNote,
            ),
            (
                EditCommand::SetClipName {
                    clip_id: 1,
                    name: "a".into(),
                },
                EditError::NotMidi,
            ),
        ] {
            let mut state = with_notes();
            let shown = format!("{command:?}");
            let shown = &shown[..shown.len().min(100)];
            assert_eq!(command.apply(&mut state), Err(error), "{shown}");
            assert_eq!(state.midi_clips, with_notes().midi_clips);
            assert_eq!(state.clips, with_notes().clips);
        }

        let mut full = with_notes();
        full.midi_clips[0].notes = vec![good; MAX_NOTES_PER_CLIP];
        let error = add(4, good).apply(&mut full).unwrap_err();
        assert_eq!(error, EditError::TooManyNotes);
        assert_eq!(error.to_string(), "a clip can have at most 4096 notes");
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
