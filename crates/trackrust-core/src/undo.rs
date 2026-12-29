//! The history of edits.

use std::collections::VecDeque;

use crate::arrangement::Arrangement;
use crate::automation::AutomationTarget;
use crate::edit::{EditCommand, EditError};

/// Carries out [`EditCommand`]s and remembers how to undo them.
///
/// It stores the inverse of each command rather than copies of the arrangement. Undoing one
/// takes its inverse in turn, so that redoing restores exactly the same state, including the
/// IDs of clips, which later commands may refer to.
///
/// This only works as long as nothing else edits clips or removes tracks in between. If
/// something has to, [`clear`](Self::clear) the history. Other settings may change freely,
/// such as the gain of a track.
#[derive(Debug, Default)]
pub struct UndoStack {
    /// What undoes the last command is at the end.
    undo: VecDeque<EditCommand>,
    /// What redoes the command that was undone last is at the end.
    redo: Vec<EditCommand>,
}

impl UndoStack {
    /// The oldest step is forgotten if there are more.
    pub const CAPACITY: usize = 200;

    /// Carries out a command. If that works, it becomes the next step to undo, and there is
    /// nothing left to redo.
    ///
    /// Changes of tempo in a row are a single step, because one drag of the pointer consists
    /// of many. A command that leaves everything as it is does not become a step.
    pub fn push(
        &mut self,
        command: &EditCommand,
        arrangement: &mut Arrangement,
    ) -> Result<(), EditError> {
        let inverse = command.inverse(arrangement)?;
        command.apply(arrangement)?;
        if inverse == *command {
            return Ok(());
        }
        self.redo.clear();
        let is_tempo = |command: &EditCommand| matches!(command, EditCommand::SetBpm { .. });
        if is_tempo(command) && self.undo.back().is_some_and(is_tempo) {
            return Ok(());
        }
        if self.undo.len() == Self::CAPACITY {
            self.undo.pop_front();
        }
        self.undo.push_back(inverse);
        Ok(())
    }

    /// Undoes the last step. Returns whether there was one. If that does not work, it remains
    /// the next step to undo.
    pub fn undo(&mut self, arrangement: &mut Arrangement) -> Result<bool, EditError> {
        let Some(command) = self.undo.back() else {
            return Ok(false);
        };
        let redo = command.inverse(arrangement)?;
        command.apply(arrangement)?;
        self.undo.pop_back();
        self.redo.push(redo);
        Ok(true)
    }

    /// Repeats the step that was undone last. Returns whether there was one. If that does not
    /// work, it remains the next step to redo.
    pub fn redo(&mut self, arrangement: &mut Arrangement) -> Result<bool, EditError> {
        let Some(command) = self.redo.last() else {
            return Ok(false);
        };
        let undo = command.inverse(arrangement)?;
        command.apply(arrangement)?;
        self.redo.pop();
        self.undo.push_back(undo);
        Ok(true)
    }

    /// Takes back the last command as if it had never been carried out.
    pub fn cancel(&mut self, arrangement: &mut Arrangement) -> Result<(), EditError> {
        if self.undo(arrangement)? {
            self.redo.pop();
        }
        Ok(())
    }

    /// Forgets the automation of targets that are gone and cannot be restored, such as those of
    /// a plugin that has been replaced. The other steps do not depend on it.
    pub fn forget_automation(&mut self, gone: impl Fn(AutomationTarget) -> bool) {
        let undo = std::mem::take(&mut self.undo).into_iter();
        self.undo = undo
            .filter_map(|command| command.without_automation(&gone))
            .collect();
        let redo = std::mem::take(&mut self.redo).into_iter();
        self.redo = redo
            .filter_map(|command| command.without_automation(&gone))
            .collect();
    }

    /// Forgets everything.
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Whether undoing or redoing could bring back a track that is not there now.
    pub fn can_restore_track(&self, track_id: u64) -> bool {
        let restores = |command: &EditCommand| match command {
            EditCommand::InsertTrack { track, .. } => track.id == track_id,
            _ => false,
        };
        self.undo.iter().chain(&self.redo).any(restores)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arrangement::Clip;
    use std::sync::Arc;

    fn arrangement() -> Arrangement {
        let mut arrangement = Arrangement::default();
        arrangement.add_track(1);
        arrangement.add_track(2);
        let id = arrangement.new_clip_id();
        arrangement.clips.push(Clip {
            id,
            track_id: 1,
            start_beat: 0.0,
            length_beats: 8.0,
            source_path: "a.wav".into(),
            source_id: 1,
            source_samples: 8 * 24_000,
            offset_samples: 0,
            sample_rate: 48_000,
            peak: Arc::default(),
            missing: false,
        });
        arrangement
    }

    fn move_to(clip_id: u64, start_beat: f64) -> EditCommand {
        EditCommand::MoveClip {
            clip_id,
            track_id: 2,
            start_beat,
        }
    }

    fn clips(arrangement: &Arrangement) -> Vec<(u64, f64, f64)> {
        let clips = arrangement.clips.iter();
        clips
            .map(|clip| (clip.id, clip.start_beat, clip.length_beats))
            .collect()
    }

    #[test]
    fn goes_back_and_forth_through_all_states() {
        let mut state = arrangement();
        let mut history = UndoStack::default();
        assert!(!history.can_undo() && !history.can_redo());
        assert_eq!(history.undo(&mut state), Ok(false));
        assert_eq!(history.redo(&mut state), Ok(false));

        let split = EditCommand::SplitClip {
            clip_id: 1,
            at_beat: 4.0,
        };
        let commands = [
            split,
            // Refers to the clip that the split has created.
            move_to(2, 6.0),
            EditCommand::DuplicateClips { ids: vec![1, 2] },
            EditCommand::DeleteClips { ids: vec![2, 3] },
            EditCommand::TrimClipLeft {
                clip_id: 4,
                new_start_beat: 17.0,
            },
            EditCommand::RemoveTrack { track_id: 2 },
            EditCommand::SetLoopRange {
                start: 1.0,
                end: 2.0,
            },
        ];
        let mut states = vec![state.clone()];
        for command in &commands {
            history.push(command, &mut state).unwrap();
            states.push(state.clone());
        }
        let same = |a: &Arrangement, b: &Arrangement| {
            assert_eq!(a.clips, b.clips);
            assert_eq!(a.tracks, b.tracks);
            assert_eq!(a.loop_range, b.loop_range);
        };
        for _ in 0..3 {
            for expected in states.iter().rev().skip(1) {
                assert_eq!(history.undo(&mut state), Ok(true));
                same(&state, expected);
            }
            assert!(!history.can_undo() && history.can_redo());
            for expected in &states[1..] {
                assert_eq!(history.redo(&mut state), Ok(true));
                same(&state, expected);
            }
            assert!(history.can_undo() && !history.can_redo());
        }
    }

    #[test]
    fn a_new_command_replaces_what_could_be_redone() {
        let mut state = arrangement();
        let mut history = UndoStack::default();
        history.push(&move_to(1, 5.0), &mut state).unwrap();
        history.undo(&mut state).unwrap();
        history.push(&move_to(1, 7.0), &mut state).unwrap();
        assert!(!history.can_redo());
        history.undo(&mut state).unwrap();
        assert_eq!(clips(&state), [(1, 0.0, 8.0)]);
        assert!(!history.can_undo());

        history.push(&move_to(1, 7.0), &mut state).unwrap();
        history.push(&move_to(1, 9.0), &mut state).unwrap();
        history.cancel(&mut state).unwrap();
        assert_eq!(clips(&state), [(1, 7.0, 8.0)]);
        assert!(history.can_undo() && !history.can_redo());
        history.clear();
        assert!(!history.can_undo() && !history.can_redo());
    }

    #[test]
    fn failed_commands_are_not_part_of_the_history() {
        let mut state = arrangement();
        let mut history = UndoStack::default();
        history.push(&move_to(1, 5.0), &mut state).unwrap();
        history.undo(&mut state).unwrap();
        let result = history.push(&move_to(9, 5.0), &mut state);
        assert_eq!(result, Err(EditError::ClipNotFound));
        assert!(!history.can_undo() && history.can_redo());
        // Neither are those without an effect.
        let same_place = EditCommand::MoveClip {
            clip_id: 1,
            track_id: 1,
            start_beat: 0.0,
        };
        history.push(&same_place, &mut state).unwrap();
        history
            .push(&EditCommand::SetSnap { enabled: true }, &mut state)
            .unwrap();
        history
            .push(&EditCommand::ClearLoopRange, &mut state)
            .unwrap();
        assert!(!history.can_undo() && history.can_redo());
    }

    #[test]
    fn the_oldest_steps_are_forgotten() {
        let mut state = arrangement();
        let mut history = UndoStack::default();
        for beat in 1..=UndoStack::CAPACITY + 5 {
            history.push(&move_to(1, beat as f64), &mut state).unwrap();
        }
        let mut steps = 0;
        while history.undo(&mut state).unwrap() {
            steps += 1;
        }
        assert_eq!(steps, UndoStack::CAPACITY);
        assert_eq!(state.clips[0].start_beat, 5.0);
    }

    #[test]
    fn dragging_the_tempo_is_one_step() {
        let mut state = arrangement();
        let mut history = UndoStack::default();
        let tempo = |bpm| EditCommand::SetBpm { bpm };
        history.push(&move_to(1, 2.0), &mut state).unwrap();
        for bpm in [121.0, 133.3, 97.1] {
            history.push(&tempo(bpm), &mut state).unwrap();
        }
        history.push(&move_to(1, 3.0), &mut state).unwrap();
        history.push(&tempo(60.0), &mut state).unwrap();
        assert_eq!(clips(&state)[0].1, 3.0);
        let mut tempos = Vec::new();
        while history.undo(&mut state).unwrap() {
            tempos.push((state.bpm, state.clips[0].start_beat));
        }
        assert_eq!(
            tempos,
            [(97.1, 3.0), (97.1, 2.0), (120.0, 2.0), (120.0, 0.0)]
        );
        assert!((state.clips[0].length_beats - 8.0).abs() < 1e-12);
        while history.redo(&mut state).unwrap() {}
        assert_eq!((state.bpm, state.clips[0].start_beat), (60.0, 3.0));
    }

    #[test]
    fn knows_which_tracks_can_come_back() {
        let mut state = arrangement();
        let mut history = UndoStack::default();
        let remove = EditCommand::RemoveTrack { track_id: 1 };
        history.push(&remove, &mut state).unwrap();
        assert!(history.can_restore_track(1) && !history.can_restore_track(2));
        history.undo(&mut state).unwrap();
        assert!(!history.can_restore_track(1));

        let insert = EditCommand::InsertTrack {
            index: 2,
            track: Box::new(state.new_track(3)),
            clips: Vec::new(),
            automation: Vec::new(),
        };
        history.push(&insert, &mut state).unwrap();
        assert!(!history.can_restore_track(3));
        history.undo(&mut state).unwrap();
        assert!(history.can_restore_track(3));
        history.push(&move_to(1, 1.0), &mut state).unwrap();
        assert!(!history.can_restore_track(3));
    }
}
