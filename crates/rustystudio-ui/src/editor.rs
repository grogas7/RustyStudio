//! Editing clips: which ones are selected, the clipboard, what the pointer is dragging, and
//! the keyboard shortcuts.
//!
//! The [timeline](crate::timeline) finds out what the pointer is on and draws everything. This
//! module decides what that means for the arrangement. The result is always an
//! [`EditCommand`] for the control thread, and one gesture is one command, so that it can be
//! undone in one step.

use std::collections::BTreeSet;

use egui::{Event, Key, Modifiers, Ui};
use rustystudio_core::arrangement::{AnyClip, Arrangement, ClipRef, TimeSelection};
use rustystudio_core::edit::{Clipboard, EditCommand};
use rustystudio_core::message::AudioCommand;

use crate::action::keys_are_free;
use crate::app::ViewState;

#[derive(Default)]
pub(crate) struct Editor {
    /// Some of these may have been deleted in the meantime.
    selected: BTreeSet<u64>,
    clipboard: Clipboard,
    drag: Option<Drag>,
    /// The time that was selected in the ruler.
    pub time_selection: Option<TimeSelection>,
    /// The clip under the pointer, and where on it the pointer is.
    pub hovered: Option<(u64, f64)>,
    /// Where the open context menu belongs to.
    pub menu_beat: f64,
    /// Whether the user is editing the notes of a clip. Then the keys for selecting, copying and
    /// deleting are for those, see the [piano roll](crate::piano_roll).
    pub keys_are_for_notes: bool,
}

/// A place in the timeline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Place {
    pub beat: f64,
    /// The track, counted from the top. The fraction tells where in its row.
    pub row: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Edge {
    Left,
    Right,
}

/// What happens while the button of the mouse is held down.
#[derive(Debug, Clone, PartialEq)]
enum Drag {
    /// Moves the selected clips. `grabbed` is the one that was under the pointer, at
    /// `from_beat`.
    Move { grabbed: u64, from_beat: f64 },
    Trim {
        clip_id: u64,
        edge: Edge,
        from_beat: f64,
    },
    /// Selects the clips that a rectangle touches, in addition to `kept`.
    Marquee { from: Place, kept: BTreeSet<u64> },
    /// Selects time in the ruler.
    SelectTime { from_beat: f64 },
}

/// Clicks with one of these change the selection instead of replacing it.
fn extends_selection(modifiers: Modifiers) -> bool {
    modifiers.command || modifiers.shift
}

impl Editor {
    pub fn is_selected(&self, clip_id: u64) -> bool {
        self.selected.contains(&clip_id)
    }

    /// A new editor that can paste what was copied in this one.
    pub fn with_same_clipboard(&self) -> Self {
        Self {
            clipboard: self.clipboard.clone(),
            ..Self::default()
        }
    }

    pub fn has_clipboard(&self) -> bool {
        !self.clipboard.is_empty()
    }

    /// The selected clips that exist, in the order of their IDs.
    fn selection(&self, arrangement: &Arrangement) -> Vec<u64> {
        let clips = arrangement.all_clips().map(ClipRef::id);
        clips.filter(|id| self.is_selected(*id)).collect()
    }

    pub fn has_selection(&self, arrangement: &Arrangement) -> bool {
        !self.selection(arrangement).is_empty()
    }

    pub fn select_all(&mut self, arrangement: &Arrangement) {
        self.selected = arrangement.all_clips().map(ClipRef::id).collect();
    }

    pub fn clear_selection(&mut self) {
        self.selected.clear();
        self.time_selection = None;
    }

    /// From the start of the first to the end of the last selected clip.
    pub fn selected_time(&self, arrangement: &Arrangement) -> Option<TimeSelection> {
        let clips = arrangement.all_clips();
        clips
            .filter(|clip| self.is_selected(clip.id()))
            .map(|clip| (clip.start_beat(), clip.end_beat()))
            .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
            .map(|(start, end)| TimeSelection { start, end })
    }

    /// Selects clips that are new, such as imported, pasted and duplicated ones and the
    /// second half of a split one, so that they can be edited right away.
    pub fn arrangement_changed(&mut self, old: &Arrangement, new: &Arrangement) {
        let known: BTreeSet<u64> = old.all_clips().map(ClipRef::id).collect();
        let ids = || new.all_clips().map(ClipRef::id);
        let created: BTreeSet<u64> = ids().filter(|id| !known.contains(id)).collect();
        if created.is_empty() {
            let existing: BTreeSet<u64> = ids().collect();
            self.selected.retain(|id| existing.contains(id));
        } else {
            self.selected = created;
        }
    }

    pub fn click_clip(&mut self, clip_id: u64, modifiers: Modifiers) {
        if !extends_selection(modifiers) {
            self.selected = BTreeSet::from([clip_id]);
        } else if !self.selected.remove(&clip_id) {
            self.selected.insert(clip_id);
        }
    }

    pub fn click_lane(&mut self, modifiers: Modifiers) {
        if !extends_selection(modifiers) {
            self.selected.clear();
        }
    }

    /// The menu is for all selected clips if this is one of them.
    pub fn open_clip_menu(&mut self, clip_id: u64, beat: f64) {
        if !self.is_selected(clip_id) {
            self.selected = BTreeSet::from([clip_id]);
        }
        self.menu_beat = beat;
    }

    /// Begins to move the selected clips, or only this one if it is not selected.
    pub fn grab(&mut self, clip_id: u64, from_beat: f64, modifiers: Modifiers) {
        if !self.is_selected(clip_id) {
            if !extends_selection(modifiers) {
                self.selected.clear();
            }
            self.selected.insert(clip_id);
        }
        self.drag = Some(Drag::Move {
            grabbed: clip_id,
            from_beat,
        });
    }

    pub fn grab_edge(&mut self, clip_id: u64, edge: Edge, from_beat: f64) {
        if !self.is_selected(clip_id) {
            self.selected = BTreeSet::from([clip_id]);
        }
        self.drag = Some(Drag::Trim {
            clip_id,
            edge,
            from_beat,
        });
    }

    pub fn begin_marquee(&mut self, from: Place, modifiers: Modifiers) {
        if !extends_selection(modifiers) {
            self.selected.clear();
        }
        let kept = self.selected.clone();
        self.drag = Some(Drag::Marquee { from, kept });
    }

    pub fn begin_time_selection(&mut self, from_beat: f64) {
        self.drag = Some(Drag::SelectTime { from_beat });
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Whether the drag can go to other tracks.
    pub fn is_dragging_across_tracks(&self) -> bool {
        matches!(self.drag, Some(Drag::Move { .. } | Drag::Marquee { .. }))
    }

    /// Whether a clip is about to be somewhere else.
    pub fn is_lifted(&self, clip_id: u64) -> bool {
        match &self.drag {
            Some(Drag::Move { .. }) => self.is_selected(clip_id),
            Some(Drag::Trim { clip_id: id, .. }) => *id == clip_id,
            _ => false,
        }
    }

    /// The edge of a clip that is being dragged.
    pub fn dragged_edge(&self) -> Option<(u64, Edge)> {
        match self.drag {
            Some(Drag::Trim { clip_id, edge, .. }) => Some((clip_id, edge)),
            _ => None,
        }
    }

    /// Where the rectangle that selects clips has begun.
    pub fn marquee(&self) -> Option<Place> {
        match self.drag {
            Some(Drag::Marquee { from, .. }) => Some(from),
            _ => None,
        }
    }

    /// Continues the current drag. If the button has been released, carries it out and ends
    /// it. Returns the clips that it changes, as they are or would be afterwards.
    pub fn update_drag(
        &mut self,
        view: &ViewState,
        pointer: Place,
        released: bool,
        commands: &mut Vec<AudioCommand>,
    ) -> Vec<AnyClip> {
        let arrangement = &view.arrangement;
        let mut preview = Vec::new();
        match &self.drag {
            None => return preview,
            Some(Drag::Move { grabbed, from_beat }) => {
                preview = self.moved(arrangement, *grabbed, *from_beat, pointer);
                if released {
                    commands.extend(move_command(arrangement, &preview));
                }
            }
            Some(Drag::Trim {
                clip_id,
                edge,
                from_beat,
            }) => {
                let shift = pointer.beat - from_beat;
                let trimmed = trimmed(arrangement, *clip_id, *edge, shift);
                if released {
                    let command = trimmed
                        .as_ref()
                        .and_then(|clip| trim_command(arrangement, clip, *edge));
                    commands.extend(command);
                }
                preview.extend(trimmed);
            }
            Some(Drag::Marquee { from, kept }) => {
                let touched = touched(arrangement, *from, pointer);
                self.selected = kept.iter().copied().chain(touched).collect();
            }
            Some(Drag::SelectTime { from_beat }) => {
                let ends =
                    [*from_beat, pointer.beat].map(|beat| arrangement.snapped(beat.max(0.0)));
                let range = TimeSelection {
                    start: ends[0].min(ends[1]),
                    end: ends[0].max(ends[1]),
                };
                self.time_selection = Some(range).filter(|range| range.start < range.end);
                // While looping, the selection is what is repeated.
                if let (true, true, Some(range)) =
                    (released, view.telemetry.looping, self.time_selection)
                {
                    commands.push(set_loop_range(range));
                }
            }
        }
        if released {
            self.drag = None;
        }
        preview
    }

    /// The selected clips after moving them along with the pointer. They keep their distances
    /// and stay within the arrangement.
    fn moved(
        &self,
        arrangement: &Arrangement,
        grabbed: u64,
        from_beat: f64,
        pointer: Place,
    ) -> Vec<AnyClip> {
        let Some(grabbed) = arrangement.any_clip(grabbed) else {
            return Vec::new();
        };
        let clips = arrangement.all_clips();
        let clips: Vec<ClipRef> = clips.filter(|clip| self.is_selected(clip.id())).collect();
        let row = |clip: ClipRef| arrangement.track_index(clip.track_id()).unwrap_or(0) as i64;
        let (mut first, mut top, mut bottom) = (grabbed.start_beat(), row(grabbed), row(grabbed));
        for clip in &clips {
            first = first.min(clip.start_beat());
            top = top.min(row(*clip));
            bottom = bottom.max(row(*clip));
        }

        let target = grabbed.start_beat() + pointer.beat - from_beat;
        let target = arrangement.snapped_from(grabbed.start_beat(), target);
        let shift = (target - grabbed.start_beat()).max(-first);
        let last = arrangement.tracks.len() as i64 - 1;
        let down = (pointer.row.floor() as i64 - row(grabbed)).clamp(-top, last - bottom);
        clips
            .into_iter()
            .map(|clip| {
                let track_id = arrangement.tracks[(row(clip) + down) as usize].id;
                // Adding the difference may miss the grid by a tiny bit.
                let start_beat = if clip.id() == grabbed.id() && shift > -first {
                    target
                } else {
                    clip.start_beat() + shift
                };
                let mut clip = clip.to_owned();
                clip.move_to(track_id, start_beat);
                clip
            })
            .collect()
    }

    /// Handles all shortcuts but those for zooming. To be called once per frame.
    pub fn handle_keys(
        &mut self,
        ui: &Ui,
        view: &ViewState,
        selected_track: Option<u64>,
        playhead: f64,
        commands: &mut Vec<AudioCommand>,
    ) {
        if !keys_are_free(ui) {
            return;
        }
        let arrangement = &view.arrangement;
        for event in ui.input(|input| input.events.clone()) {
            let (key, modifiers, repeat) = match event {
                Event::Key {
                    key,
                    modifiers,
                    repeat,
                    pressed: true,
                    ..
                } => (key, modifiers, repeat),
                // What Ctrl+C, X and V arrive as.
                Event::Copy => (Key::C, Modifiers::COMMAND, false),
                Event::Cut => (Key::X, Modifiers::COMMAND, false),
                Event::Paste(_) | Event::PasteImage(_) => (Key::V, Modifiers::COMMAND, false),
                _ => continue,
            };
            if self.is_dragging() {
                if key == Key::Escape {
                    self.drag = None;
                }
                continue;
            }
            let edits_clips = match key {
                Key::Delete | Key::Backspace | Key::Escape => true,
                Key::C | Key::X | Key::V | Key::D => modifiers.command,
                // The pointer says clearly enough what is meant.
                Key::S => self.hovered.is_none(),
                _ => false,
            };
            if self.keys_are_for_notes && edits_clips {
                continue;
            }
            match (key, modifiers.command, modifiers.shift) {
                (Key::Z, true, false) => commands.push(AudioCommand::Undo),
                (Key::Z, true, true) | (Key::Y, true, _) => commands.push(AudioCommand::Redo),
                // Holding the other keys down does not repeat them.
                _ if repeat || modifiers.alt => {}
                (Key::Space, false, _) => commands.push(if view.telemetry.playing {
                    AudioCommand::Pause
                } else {
                    AudioCommand::Play
                }),
                (Key::S, false, _) => {
                    commands.extend(self.split(arrangement, selected_track, playhead));
                }
                (Key::Delete | Key::Backspace, false, _) => {
                    commands.extend(self.delete(arrangement));
                }
                (Key::D, true, _) => commands.extend(self.duplicate(arrangement)),
                (Key::C, true, _) => self.copy(ui, arrangement),
                (Key::X, true, _) => {
                    self.copy(ui, arrangement);
                    commands.extend(self.delete(arrangement));
                }
                (Key::V, true, _) => {
                    let paste = |track| self.paste(arrangement, track, playhead);
                    commands.extend(selected_track.and_then(paste));
                }
                (Key::Escape, ..) => self.clear_selection(),
                _ => {}
            }
        }
    }

    /// Splits the clip under the pointer there. If there is none, splits at the playhead: the
    /// selected clips, or else those on the selected track.
    fn split(
        &self,
        arrangement: &Arrangement,
        selected_track: Option<u64>,
        playhead: f64,
    ) -> Option<AudioCommand> {
        if let Some((clip_id, beat)) = self.hovered {
            return split_at(arrangement, clip_id, beat);
        }
        let split = |wanted: &dyn Fn(ClipRef) -> bool| {
            let clips = arrangement.all_clips().filter(|clip| wanted(*clip));
            let splits: Vec<EditCommand> = clips
                .filter_map(|clip| {
                    let at_beat = arrangement.split_beat(clip, playhead)?;
                    let clip_id = clip.id();
                    Some(EditCommand::SplitClip { clip_id, at_beat })
                })
                .collect();
            (!splits.is_empty()).then(|| AudioCommand::Edit(EditCommand::batch(splits)))
        };
        split(&|clip| self.is_selected(clip.id()))
            .or_else(|| split(&|clip| Some(clip.track_id()) == selected_track))
    }

    pub fn delete(&self, arrangement: &Arrangement) -> Option<AudioCommand> {
        let ids = Some(self.selection(arrangement)).filter(|ids| !ids.is_empty())?;
        Some(AudioCommand::Edit(EditCommand::DeleteClips { ids }))
    }

    pub fn duplicate(&self, arrangement: &Arrangement) -> Option<AudioCommand> {
        let ids = Some(self.selection(arrangement)).filter(|ids| !ids.is_empty())?;
        Some(AudioCommand::Edit(EditCommand::DuplicateClips { ids }))
    }

    /// Also puts the names on the system's clipboard. Pasting would not work otherwise, as
    /// Ctrl+V only arrives here if there is something on it.
    pub fn copy(&mut self, ui: &Ui, arrangement: &Arrangement) {
        let copied = Clipboard::copy(arrangement, &self.selected);
        if !copied.is_empty() {
            ui.ctx().copy_text(copied.names());
            self.clipboard = copied;
        }
    }

    pub fn paste(
        &self,
        arrangement: &Arrangement,
        track_id: u64,
        beat: f64,
    ) -> Option<AudioCommand> {
        self.has_clipboard().then(|| {
            AudioCommand::Edit(EditCommand::PasteClips {
                clipboard: self.clipboard.clone(),
                track_id,
                start_beat: arrangement.snapped(beat),
            })
        })
    }
}

/// Splits a clip on the grid line that is closest to `beat`, or exactly there without one.
pub(crate) fn split_at(arrangement: &Arrangement, clip_id: u64, beat: f64) -> Option<AudioCommand> {
    let at_beat = arrangement.split_beat(arrangement.any_clip(clip_id)?, beat)?;
    Some(AudioCommand::Edit(EditCommand::SplitClip {
        clip_id,
        at_beat,
    }))
}

pub(crate) fn set_loop_range(range: TimeSelection) -> AudioCommand {
    let TimeSelection { start, end } = range;
    AudioCommand::Edit(EditCommand::SetLoopRange { start, end })
}

/// The command for clips that have been moved, or `None` if they are where they were.
fn move_command(arrangement: &Arrangement, moved: &[AnyClip]) -> Option<AudioCommand> {
    let moves: Vec<EditCommand> = moved
        .iter()
        .map(AnyClip::as_ref)
        .filter(|clip| arrangement.any_clip(clip.id()) != Some(*clip))
        .map(|clip| EditCommand::MoveClip {
            clip_id: clip.id(),
            track_id: clip.track_id(),
            start_beat: clip.start_beat(),
        })
        .collect();
    (!moves.is_empty()).then(|| AudioCommand::Edit(EditCommand::batch(moves)))
}

/// A clip with one edge moved by `shift` beats, as far as that is possible.
fn trimmed(arrangement: &Arrangement, clip_id: u64, edge: Edge, shift: f64) -> Option<AnyClip> {
    let clip = arrangement.any_clip(clip_id)?;
    let snapped = |beat: f64| arrangement.snapped_from(beat, beat + shift);
    let mut trimmed = clip.to_owned();
    match edge {
        Edge::Left => trimmed.trim_left(snapped(clip.start_beat()), arrangement.bpm),
        Edge::Right => {
            let length = snapped(clip.end_beat()) - clip.start_beat();
            trimmed.trim_right(length, arrangement.bpm);
        }
    }
    Some(trimmed)
}

/// The command for a clip that has been trimmed, or `None` if it has not changed.
fn trim_command(arrangement: &Arrangement, trimmed: &AnyClip, edge: Edge) -> Option<AudioCommand> {
    let trimmed = trimmed.as_ref();
    let clip_id = trimmed.id();
    if arrangement.any_clip(clip_id) == Some(trimmed) {
        return None;
    }
    Some(AudioCommand::Edit(match edge {
        Edge::Left => EditCommand::TrimClipLeft {
            clip_id,
            new_start_beat: trimmed.start_beat(),
        },
        Edge::Right => EditCommand::TrimClipRight {
            clip_id,
            new_length_beats: trimmed.length_beats(),
        },
    }))
}

/// The clips that a rectangle between two places touches.
fn touched(arrangement: &Arrangement, from: Place, to: Place) -> impl Iterator<Item = u64> {
    let beats = from.beat.min(to.beat)..from.beat.max(to.beat);
    let rows = from.row.min(to.row)..from.row.max(to.row);
    arrangement
        .all_clips()
        .filter(move |clip| {
            let row = arrangement.track_index(clip.track_id()).unwrap_or(0) as f32;
            clip.start_beat() < beats.end
                && clip.end_beat() > beats.start
                && row < rows.end
                && row + 1.0 > rows.start
        })
        .map(ClipRef::id)
}
