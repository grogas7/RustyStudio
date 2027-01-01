//! The history of edits.

use std::collections::{BTreeSet, VecDeque};

use crate::arrangement::Arrangement;
use crate::automation::AutomationTarget;
use crate::edit::{EditCommand, EditError};
use crate::mixer::PluginPlace;

/// Carries out [`EditCommand`]s and remembers how to undo them.
///
/// It stores the inverse of each command rather than copies of the arrangement. Undoing one
/// takes its inverse in turn, so that redoing restores exactly the same state, including the
/// IDs of clips, which later commands may refer to.
///
/// This only works as long as nothing else makes changes in between that are edits. If something has to,
/// [`clear`](Self::clear) the history, or let it [forget](Self::forget_plugin) what is gone. What no edit is
/// about may change freely, such as whether a track is armed.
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
        let is_tempo = |command: &EditCommand| matches!(command, EditCommand::SetBpm { .. });
        if is_tempo(command) && self.undo.back().is_some_and(is_tempo) {
            self.redo.clear();
            return Ok(());
        }
        self.add(inverse);
        Ok(())
    }

    /// Adds a step for a change that was carried out already, given the command that undoes it. Several
    /// changes in a row can become a single step like this. If that command would not change anything,
    /// there is nothing to undo, and no step.
    pub fn push_done(
        &mut self,
        inverse: EditCommand,
        arrangement: &Arrangement,
    ) -> Result<(), EditError> {
        if inverse.inverse(arrangement)? != inverse {
            self.add(inverse);
        }
        Ok(())
    }

    /// Takes the last step out again, so that something that follows can become a part of it, and returns the
    /// command that undoes it. Only if it `belongs` to what follows, and nothing was undone since then.
    pub fn take_last(&mut self, belongs: impl FnOnce(&EditCommand) -> bool) -> Option<EditCommand> {
        let is_last = self.redo.is_empty() && self.undo.back().is_some_and(belongs);
        is_last.then(|| self.undo.pop_back()).flatten()
    }

    fn add(&mut self, inverse: EditCommand) {
        self.redo.clear();
        if self.undo.len() == Self::CAPACITY {
            self.undo.pop_front();
        }
        self.undo.push_back(inverse);
    }

    /// The command that [`undo`](Self::undo) will carry out.
    pub fn next_undo(&self) -> Option<&EditCommand> {
        self.undo.back()
    }

    /// The command that [`redo`](Self::redo) will carry out.
    pub fn next_redo(&self) -> Option<&EditCommand> {
        self.redo.last()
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

    /// Forgets everything that is only about a plugin that is gone and cannot be restored, given its
    /// [identity](Arrangement::plugin_identity). Its automation is a matter of
    /// [`forget_automation`](Self::forget_automation).
    pub fn forget_plugin(&mut self, identity: PluginPlace) {
        let undo = std::mem::take(&mut self.undo).into_iter();
        self.undo = undo
            .filter_map(|command| command.without_plugin(identity))
            .collect();
        let redo = std::mem::take(&mut self.redo).into_iter();
        self.redo = redo
            .filter_map(|command| command.without_plugin(identity))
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

    /// The [identities](Arrangement::plugin_identity) of all plugins that undoing or redoing could bring
    /// back. Some of them may be there at the moment.
    pub fn plugins(&self) -> BTreeSet<PluginPlace> {
        let mut plugins = BTreeSet::new();
        for command in self.undo.iter().chain(&self.redo) {
            command.add_plugins(&mut plugins);
        }
        plugins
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

    /// Many small changes, such as those of a drag, can become one step afterwards.
    #[test]
    fn changes_that_were_made_already_can_become_a_step() {
        use crate::edit::MixerEdit;
        let gain =
            |gain: f32| -> EditCommand { MixerEdit::SetTrackGain { track_id: 1, gain }.into() };
        let mut state = arrangement();
        let mut history = UndoStack::default();
        history.push(&move_to(1, 5.0), &mut state).unwrap();
        history.undo(&mut state).unwrap();
        let inverse = gain(0.9).inverse(&state).unwrap();
        for value in [0.9, 0.5, 0.25] {
            gain(value).apply(&mut state).unwrap();
        }
        history.push_done(inverse.clone(), &state).unwrap();
        assert!(!history.can_redo());
        assert_eq!(history.next_undo(), Some(&inverse));
        history.undo(&mut state).unwrap();
        assert_eq!((state.tracks[0].gain, history.can_undo()), (1.0, false));
        assert_eq!(history.next_redo(), Some(&gain(0.25)));
        history.redo(&mut state).unwrap();
        assert_eq!(state.tracks[0].gain, 0.25);
        // Back to where it was: nothing has changed, so there is no step.
        let inverse = gain(0.5).inverse(&state).unwrap();
        history.undo(&mut state).unwrap();
        gain(0.25).apply(&mut state).unwrap();
        history.push_done(inverse, &state).unwrap();
        assert!(!history.can_undo() && history.can_redo());
    }
}
