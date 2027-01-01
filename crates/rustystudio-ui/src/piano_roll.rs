//! The MIDI editor below the timeline: the notes of one clip, with a row for each pitch.
//!
//! Time is shown exactly as in the [timeline](crate::timeline) above it, with the same zoom and
//! scroll position, so every line of the grid continues below. What the user does with notes
//! becomes [`EditCommand`]s, and one gesture is one command, as for clips.
//!
//! While the user works here, the keys for copying, deleting and the like are for notes. A click
//! into the timeline gives them back to the clips, see
//! [`Editor::keys_are_for_notes`](crate::editor::Editor::keys_are_for_notes).

use std::collections::BTreeSet;
use std::ops::RangeInclusive;

use egui::{
    Align, Align2, Button, CornerRadius, CursorIcon, DragValue, Event, FontId, Id, Key, Label,
    Layout, Modifiers, Painter, Pos2, Rangef, Rect, RichText, Role, ScrollArea, Sense, Stroke,
    StrokeKind, TextEdit, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};
use rustystudio_core::arrangement::Arrangement;
use rustystudio_core::edit::EditCommand;
use rustystudio_core::message::AudioCommand;
use rustystudio_core::midi::{MAX_PITCH, MAX_VELOCITY, MIN_NOTE_BEATS, MidiClip, MidiNote};

use crate::action::keys_are_free;
use crate::app::ViewState;
use crate::automation::format_beat;
use crate::clip::note_opacity;
use crate::theme::colors;
use crate::timeline::{
    COLOR_STRIP, HEADER_WIDTH, RIGHT_MARGIN, Scale, Timeline, drag_origin, modifiers, paint_grid,
    take_keyboard, visible_loop,
};
use crate::widgets::icon;

const HEIGHT: f32 = 320.0;
const MIN_HEIGHT: f32 = 190.0;
/// What it leaves for the timeline, if there is any choice.
const TIMELINE_HEIGHT: f32 = 260.0;
const HEADER_HEIGHT: f32 = 26.0;

/// The height of a pitch.
const ROW_HEIGHT: f32 = 12.0;
/// How close to the right end of a note the pointer has to be to change its length.
const EDGE_WIDTH: f32 = 6.0;

const MIDDLE_C: u8 = 60;
const NEW_NOTE_VELOCITY: u8 = 100;

/// How high it is if there is room for `available`.
pub(crate) fn height(available: f32) -> f32 {
    (available - TIMELINE_HEIGHT).clamp(MIN_HEIGHT, HEIGHT)
}

/// What stays the same from one frame to the next.
#[derive(Default)]
pub(crate) struct PianoRoll {
    /// The clip that is shown. It may have been deleted in the meantime.
    clip_id: Option<u64>,
    /// Whether to open the next clip that is created.
    awaits_clip: bool,
    /// The indices of the selected notes.
    selected: BTreeSet<usize>,
    drag: Option<Drag>,
    /// Copied notes. The first one begins at zero.
    clipboard: Vec<MidiNote>,
    /// Brings a pitch into view in the next frame.
    show_pitch: Option<f32>,
    /// The velocity while it is being dragged.
    velocity: Option<u8>,
    /// The new name so far, while the user is typing.
    renaming: Option<String>,
}

/// What happens while the button of the mouse is held down. It is for all selected notes.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drag {
    /// The note under the pointer.
    grabbed: usize,
    kind: DragKind,
    /// Where the pointer has grabbed it.
    from: Place,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragKind {
    Move,
    /// Moves the right end.
    Resize,
}

/// A place in the grid. The beat is one of the arrangement.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Place {
    beat: f64,
    pitch: u8,
}

/// Where the pitches are on the screen.
#[derive(Debug, Clone, Copy)]
struct Rows {
    /// The upper end of the highest one.
    top: f32,
}

impl Rows {
    const HEIGHT: f32 = (MAX_PITCH as f32 + 1.0) * ROW_HEIGHT;

    fn y(self, pitch: u8) -> Rangef {
        let top = self.top + f32::from(MAX_PITCH - pitch.min(MAX_PITCH)) * ROW_HEIGHT;
        Rangef::new(top, top + ROW_HEIGHT)
    }

    fn pitch(self, y: f32) -> u8 {
        let row = ((y - self.top) / ROW_HEIGHT).floor();
        MAX_PITCH - row.clamp(0.0, f32::from(MAX_PITCH)) as u8
    }

    /// The pitches that can be seen.
    fn visible(self, y: Rangef) -> RangeInclusive<u8> {
        self.pitch(y.max)..=self.pitch(y.min)
    }
}

impl PianoRoll {
    /// Closes the clip, because another project has been opened. What was copied can still be
    /// pasted.
    pub fn forget_project(&mut self) {
        *self = Self {
            clipboard: std::mem::take(&mut self.clipboard),
            ..Self::default()
        };
    }

    pub fn is_open(&self) -> bool {
        self.clip_id.is_some()
    }

    pub fn close(&mut self) {
        self.clip_id = None;
        self.drag = None;
        self.renaming = None;
    }

    /// Opens the next clip that is created.
    pub fn await_clip(&mut self) {
        self.awaits_clip = true;
    }

    /// Whether a new clip is the one that it has been waiting for.
    pub fn take_awaited(&mut self) -> bool {
        std::mem::take(&mut self.awaits_clip)
    }

    /// Shows the notes of a clip, and scrolls to where they are.
    pub fn open(&mut self, clip: &MidiClip, timeline: &mut Timeline) {
        timeline.editor.keys_are_for_notes = true;
        if self.clip_id == Some(clip.id) {
            return;
        }
        self.close();
        self.clip_id = Some(clip.id);
        self.selected.clear();
        let heard = clip.notes.iter();
        let pitches = || {
            let heard = heard.clone();
            let heard = heard.filter(|note| clip.audible_part(note).is_some());
            heard.map(|note| note.pitch)
        };
        let lowest = pitches().min().unwrap_or(MIDDLE_C);
        let highest = pitches().max().unwrap_or(MIDDLE_C + 11);
        self.show_pitch = Some((f32::from(lowest) + f32::from(highest)) / 2.0);
        timeline.reveal(clip.start_beat);
    }

    /// Undoing and redoing can give another note the index of a selected one.
    pub fn clear_selection(&mut self) {
        self.selected.clear();
        self.drag = None;
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        view: &ViewState,
        timeline: &mut Timeline,
        commands: &mut Vec<AudioCommand>,
    ) {
        let arrangement = &view.arrangement;
        let clip = self.clip_id.and_then(|id| arrangement.midi_clip(id));
        let Some(clip) = clip else {
            return self.close();
        };
        self.selected.retain(|index| *index < clip.notes.len());

        let rect = ui.available_rect_before_wrap();
        let (header, body) = rect.split_top_bottom_at_y(rect.top() + HEADER_HEIGHT);
        if ui.input(|input| input.pointer.any_pressed()) && ui.rect_contains_pointer(rect) {
            timeline.editor.keys_are_for_notes = true;
        }
        take_keyboard(ui, body);
        ui.painter().rect_filled(rect, 0.0, colors().timeline);
        ui.painter().rect_filled(header, 0.0, colors().header);
        ui.painter()
            .hline(rect.x_range(), rect.top(), (1.0, colors().separator));
        ui.scope_builder(
            UiBuilder::new().max_rect(header.shrink2(vec2(8.0, 0.0))),
            |ui| self.show_header(ui, view, clip, commands),
        );

        let left = body.left() + HEADER_WIDTH;
        let lanes = Rangef::new(left, (body.right() - RIGHT_MARGIN).max(left));
        let grid = Rect::from_x_y_ranges(lanes, body.y_range());
        timeline.handle_wheel(ui, grid);
        let scale = timeline.scale(lanes);
        ui.scope_builder(UiBuilder::new().max_rect(body), |ui| {
            ui.set_clip_rect(body.intersect(ui.clip_rect()));
            let mut area = ScrollArea::vertical()
                .id_salt("piano roll")
                .auto_shrink(false);
            if let Some(pitch) = self.show_pitch.take() {
                let middle = (f32::from(MAX_PITCH) + 0.5 - pitch) * ROW_HEIGHT;
                let furthest = (Rows::HEIGHT - body.height()).max(0.0);
                let offset = (middle - body.height() / 2.0).clamp(0.0, furthest);
                area = area.vertical_scroll_offset(offset);
            }
            area.show(ui, |ui| {
                let size = vec2(body.width() - RIGHT_MARGIN, Rows::HEIGHT);
                let (_, all) = ui.allocate_space(size);
                let rows = Rows { top: all.top() };
                self.show_grid(ui, grid, rows, &scale, view, clip, commands);
                let keys = body.with_max_x(lanes.min);
                paint_keys(ui, keys, rows, view.clip_color(clip.track_id), grid);
            });
        });
        if timeline.editor.keys_are_for_notes {
            self.handle_keys(ui, view, clip, grid, &scale, commands);
        }
    }

    /// The name of the clip, the velocity of the selected notes, the grid, and the button to
    /// close all of this.
    fn show_header(
        &mut self,
        ui: &mut Ui,
        view: &ViewState,
        clip: &MidiClip,
        commands: &mut Vec<AudioCommand>,
    ) {
        ui.horizontal_centered(|ui| {
            self.show_name(ui, clip, commands);
            ui.separator();
            self.show_velocity(ui, clip, commands);
            ui.separator();
            let snap = view.arrangement.snap;
            let text = if snap.enabled {
                format!("Snap: {}", snap.grid.label())
            } else {
                "Snap: off".into()
            };
            ui.weak(text)
                .on_hover_text("The same as in the timeline, change it in the bar above");
            let track = view.arrangement.track(clip.track_id);
            if let Some(track) = track.filter(|track| track.instrument.is_none()) {
                ui.separator();
                ui.colored_label(
                    colors().red,
                    format!("{} has no instrument, so it is silent", track.name),
                );
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let close = Button::new(RichText::new(icon::CLOSE).size(15.0)).frame(false);
                if ui
                    .add(close)
                    .accessible_name("Close the MIDI editor")
                    .on_hover_text("Closes the MIDI editor")
                    .clicked()
                {
                    self.close();
                }
            });
        });
    }

    /// A double click changes the name.
    fn show_name(&mut self, ui: &mut Ui, clip: &MidiClip, commands: &mut Vec<AudioCommand>) {
        if let Some(text) = &mut self.renaming {
            let edit = TextEdit::singleline(text).desired_width(150.0);
            let response = ui.add(edit).accessible_name("New name of the clip");
            if response.lost_focus() {
                let name = text.trim().to_owned();
                self.renaming = None;
                let cancelled = ui.input(|input| input.key_pressed(Key::Escape));
                if !cancelled && !name.is_empty() && name != clip.name {
                    let clip_id = clip.id;
                    let command = EditCommand::SetClipName { clip_id, name };
                    commands.push(AudioCommand::Edit(command));
                }
            } else if !response.has_focus() {
                response.request_focus();
            }
            return;
        }
        let name = RichText::new(format!("{}  {}", icon::MIDI, clip.name)).strong();
        let label = Label::new(name).truncate().sense(Sense::click());
        ui.scope(|ui| {
            ui.set_max_width(180.0);
            let response = ui.add(label).on_hover_text("Double-click to rename");
            if response.double_clicked() {
                self.renaming = Some(clip.name.clone());
            }
        });
    }

    /// The velocity of the first selected note. Changing it applies to all of them, in one step
    /// when the pointer lets go.
    fn show_velocity(&mut self, ui: &mut Ui, clip: &MidiClip, commands: &mut Vec<AudioCommand>) {
        ui.weak("Velocity");
        let first = self
            .selected
            .first()
            .and_then(|index| clip.notes.get(*index));
        let Some(first) = first else {
            self.velocity = None;
            ui.weak("–").on_hover_text("Select notes to change it");
            return;
        };
        let mut velocity = self.velocity.unwrap_or(first.velocity);
        let field = DragValue::new(&mut velocity)
            .range(1..=MAX_VELOCITY)
            .update_while_editing(false);
        let response = ui
            .add(field)
            .accessible_name("Velocity of the selected notes")
            .on_hover_text("How loud the selected notes are, from 1 to 127");
        if response.changed() {
            self.velocity = Some(velocity);
        }
        if !response.dragged()
            && let Some(velocity) = self.velocity.take()
        {
            let note = |index: &usize| clip.notes.get(*index);
            let is_new = |index| note(index).is_some_and(|note| note.velocity != velocity);
            if self.selected.iter().any(is_new) {
                commands.push(AudioCommand::Edit(EditCommand::SetNotesVelocity {
                    clip_id: clip.id,
                    note_indices: self.selected.iter().copied().collect(),
                    velocity,
                }));
            }
        }
        let count = self.selected.len();
        if count > 1 {
            ui.weak(format!("{count} notes"));
        }
    }

    #[expect(clippy::too_many_arguments, reason = "all of these say where")]
    fn show_grid(
        &mut self,
        ui: &Ui,
        grid: Rect,
        rows: Rows,
        scale: &Scale,
        view: &ViewState,
        clip: &MidiClip,
        commands: &mut Vec<AudioCommand>,
    ) {
        let response = ui.interact(grid, Id::unique("notes"), Sense::click_and_drag());
        let name = format!("Notes of {}", clip.name);
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
        let modifiers = modifiers(ui);
        let painter = ui.painter_at(grid);
        paint_background(&painter, grid, rows, scale, view, clip);
        if clip.notes.is_empty() {
            let font = FontId::proportional(12.0);
            let text = "Double-click to add a note";
            let anchor = Align2::CENTER_CENTER;
            painter.text(grid.center(), anchor, text, font, colors().weak_text);
        }

        if response.clicked() && !extends_selection(modifiers) {
            self.selected.clear();
        }
        if response.double_clicked()
            && let Some(pointer) = response.interact_pointer_pos()
        {
            self.add_note(
                &view.arrangement,
                clip,
                place(pointer, rows, scale),
                commands,
            );
        }

        // Notes that are being moved are already shown in their new places.
        let changed = self.update_drag(ui, rows, scale, view, clip, commands);
        let color = view.clip_color(clip.track_id);
        let visible = rows.visible(grid.y_range());
        for (index, note) in clip.notes.iter().enumerate() {
            let shown = match changed.binary_search_by_key(&index, |(index, _)| *index) {
                Ok(place) => &changed[place].1,
                Err(_) => note,
            };
            let Some((start, end)) = clip.audible_part(shown) else {
                continue;
            };
            let start = scale.x(clip.start_beat + start);
            let end = scale.x(clip.start_beat + end).max(start + 3.0);
            let rect = Rect::from_x_y_ranges(start..=end, rows.y(shown.pitch));
            if !visible.contains(&shown.pitch) || !rect.intersects(grid) {
                continue;
            }
            self.show_note(
                ui,
                rect.intersect(grid),
                rect,
                rows,
                scale,
                view,
                index,
                shown,
            );
            let is_selected = self.selected.contains(&index);
            paint_note(&painter, rect, shown.velocity, color, is_selected);
        }

        let playhead = scale.x(view.playhead());
        if grid.x_range().contains(playhead) {
            painter.vline(playhead, grid.y_range(), (1.5, colors().playhead));
        }
    }

    /// `rect` is the whole note, of which `visible` is in view.
    #[expect(clippy::too_many_arguments, reason = "all of these say where")]
    fn show_note(
        &mut self,
        ui: &Ui,
        visible: Rect,
        rect: Rect,
        rows: Rows,
        scale: &Scale,
        view: &ViewState,
        index: usize,
        note: &MidiNote,
    ) {
        let id = Id::unique("note").with((self.clip_id, index));
        let response = ui.interact(visible, id, Sense::click_and_drag());
        let name = pitch_name(note.pitch);
        let selected = self.selected.contains(&index);
        response.widget_info(|| {
            let label = format!("Note {name}, velocity {}", note.velocity);
            WidgetInfo::selected(Role::Button, true, selected, label)
        });
        let modifiers = modifiers(ui);
        let edge = EDGE_WIDTH.min(rect.width() / 3.0);
        let kind_at = |pointer: Pos2| {
            if pointer.x > rect.right() - edge {
                DragKind::Resize
            } else {
                DragKind::Move
            }
        };
        if response.clicked() {
            if !extends_selection(modifiers) {
                self.selected = BTreeSet::from([index]);
            } else if !self.selected.remove(&index) {
                self.selected.insert(index);
            }
        }
        if let Some(origin) = drag_origin(ui, &response) {
            if !selected {
                if !extends_selection(modifiers) {
                    self.selected.clear();
                }
                self.selected.insert(index);
            }
            self.drag = Some(Drag {
                grabbed: index,
                kind: kind_at(origin),
                from: place(origin, rows, scale),
            });
        }
        let is_grabbed = self.drag.filter(|drag| drag.grabbed == index);
        if let Some(drag) = is_grabbed {
            let arrangement = &view.arrangement;
            let clip = self.clip_id.and_then(|id| arrangement.midi_clip(id));
            let start = clip.map_or(0.0, |clip| clip.start_beat) + note.start_beat;
            let text = match drag.kind {
                DragKind::Move => format!("{name}, {}", format_beat(arrangement, start)),
                DragKind::Resize => format!("{name}, {} beats", rounded(note.length_beats)),
            };
            response.show_tooltip_text(text);
        }
        let kind = is_grabbed.map(|drag| drag.kind);
        let kind = kind.or_else(|| response.hover_pos().map(kind_at));
        response.on_hover_and_drag_cursor(match kind {
            Some(DragKind::Resize) => CursorIcon::ResizeHorizontal,
            _ => CursorIcon::Grab,
        });
    }

    /// Fills the cell of the grid that was clicked with a new note.
    fn add_note(
        &mut self,
        arrangement: &Arrangement,
        clip: &MidiClip,
        place: Place,
        commands: &mut Vec<AudioCommand>,
    ) {
        let Some(start_beat) = cell_start(arrangement, clip, place.beat) else {
            return;
        };
        let length = arrangement.grid_step().min(clip.length_beats - start_beat);
        commands.push(AudioCommand::Edit(EditCommand::AddNote {
            clip_id: clip.id,
            note: MidiNote {
                pitch: place.pitch,
                velocity: NEW_NOTE_VELOCITY,
                start_beat,
                length_beats: length.max(MIN_NOTE_BEATS),
                channel: 0,
            },
        }));
        // It is added at the end.
        self.selected = BTreeSet::from([clip.notes.len()]);
    }

    /// Continues the current drag, and carries it out if the button has been released. Returns
    /// the notes that it changes, as they are or would be afterwards, in the order of their
    /// indices.
    fn update_drag(
        &mut self,
        ui: &Ui,
        rows: Rows,
        scale: &Scale,
        view: &ViewState,
        clip: &MidiClip,
        commands: &mut Vec<AudioCommand>,
    ) -> Vec<(usize, MidiNote)> {
        let (pointer, released) = ui.input(|input| {
            let pointer = &input.pointer;
            (pointer.latest_pos(), !pointer.primary_down())
        });
        let (Some(drag), Some(pointer)) = (self.drag, pointer) else {
            return Vec::new();
        };
        let to = place(pointer, rows, scale);
        let arrangement = &view.arrangement;
        let changed = match drag.kind {
            DragKind::Move => moved(arrangement, clip, &self.selected, drag, to),
            DragKind::Resize => resized(arrangement, clip, &self.selected, drag, to),
        };
        if released {
            self.drag = None;
            let clip_id = clip.id;
            let edits: Vec<EditCommand> = changed
                .iter()
                .filter(|(index, note)| clip.notes.get(*index).is_some_and(|old| old != note))
                .map(|(index, note)| match drag.kind {
                    DragKind::Move => EditCommand::MoveNote {
                        clip_id,
                        note_index: *index,
                        start_beat: note.start_beat,
                        pitch: note.pitch,
                    },
                    DragKind::Resize => EditCommand::ResizeNote {
                        clip_id,
                        note_index: *index,
                        length_beats: note.length_beats,
                    },
                })
                .collect();
            if !edits.is_empty() {
                commands.push(AudioCommand::Edit(EditCommand::batch(edits)));
            }
        }
        changed
    }

    fn handle_keys(
        &mut self,
        ui: &Ui,
        view: &ViewState,
        clip: &MidiClip,
        grid: Rect,
        scale: &Scale,
        commands: &mut Vec<AudioCommand>,
    ) {
        if !keys_are_free(ui) {
            return;
        }
        for event in ui.input(|input| input.events.clone()) {
            let (key, modifiers) = match event {
                Event::Key {
                    key,
                    modifiers,
                    repeat: false,
                    pressed: true,
                    ..
                } => (key, modifiers),
                // What Ctrl+C, X and V arrive as.
                Event::Copy => (Key::C, Modifiers::COMMAND),
                Event::Cut => (Key::X, Modifiers::COMMAND),
                Event::Paste(_) | Event::PasteImage(_) => (Key::V, Modifiers::COMMAND),
                _ => continue,
            };
            if self.drag.is_some() {
                if key == Key::Escape {
                    self.drag = None;
                }
                continue;
            }
            match (key, modifiers.command) {
                _ if modifiers.alt => {}
                (Key::Escape, _) => self.selected.clear(),
                (Key::Delete | Key::Backspace, false) => commands.extend(self.delete(clip)),
                (Key::A, true) => {
                    let notes = clip.notes.iter().enumerate();
                    let heard = notes.filter(|(_, note)| clip.audible_part(note).is_some());
                    self.selected = heard.map(|(index, _)| index).collect();
                }
                (Key::C, true) => self.copy(ui, clip),
                (Key::X, true) => {
                    self.copy(ui, clip);
                    commands.extend(self.delete(clip));
                }
                (Key::V, true) => {
                    let pointer = ui.input(|input| input.pointer.hover_pos());
                    let pointer = pointer.filter(|_| ui.rect_contains_pointer(grid));
                    let pointer = pointer.map(|pointer| scale.beat(pointer.x));
                    commands.extend(self.paste(view, clip, pointer));
                }
                _ => {}
            }
        }
    }

    fn delete(&mut self, clip: &MidiClip) -> Option<AudioCommand> {
        let note_indices: Vec<usize> = std::mem::take(&mut self.selected).into_iter().collect();
        if note_indices.is_empty() {
            return None;
        }
        Some(AudioCommand::Edit(EditCommand::DeleteNotes {
            clip_id: clip.id,
            note_indices,
        }))
    }

    /// Also puts the names of the notes on the system's clipboard. Pasting would not work
    /// otherwise, as Ctrl+V only arrives here if there is something on it.
    fn copy(&mut self, ui: &Ui, clip: &MidiClip) {
        let notes = self.selected.iter();
        let mut notes: Vec<MidiNote> = notes.filter_map(|i| clip.notes.get(*i).copied()).collect();
        let starts = notes.iter().map(|note| note.start_beat);
        let Some(first) = starts.reduce(f64::min) else {
            return;
        };
        let names: Vec<String> = notes.iter().map(|note| pitch_name(note.pitch)).collect();
        ui.ctx().copy_text(names.join(" "));
        for note in &mut notes {
            note.start_beat -= first;
        }
        self.clipboard = notes;
    }

    /// Adds the copied notes where the pointer is, or else at the playhead, whichever is in the
    /// clip. Leaves out notes that would begin after the end of the clip.
    fn paste(
        &mut self,
        view: &ViewState,
        clip: &MidiClip,
        pointer: Option<f64>,
    ) -> Option<AudioCommand> {
        let start = [pointer, Some(view.playhead())]
            .into_iter()
            .flatten()
            .find_map(|beat| cell_start(&view.arrangement, clip, beat))?;
        let notes = self.clipboard.iter().map(|note| MidiNote {
            start_beat: start + note.start_beat,
            ..*note
        });
        let edits: Vec<EditCommand> = notes
            .filter(|note| note.start_beat < clip.length_beats)
            .map(|note| EditCommand::AddNote {
                clip_id: clip.id,
                note,
            })
            .collect();
        if edits.is_empty() {
            return None;
        }
        let first = clip.notes.len();
        self.selected = (first..first + edits.len()).collect();
        Some(AudioCommand::Edit(EditCommand::batch(edits)))
    }
}

/// Clicks with one of these change the selection instead of replacing it.
fn extends_selection(modifiers: Modifiers) -> bool {
    modifiers.command || modifiers.shift
}

fn place(pos: Pos2, rows: Rows, scale: &Scale) -> Place {
    Place {
        beat: scale.beat(pos.x),
        pitch: rows.pitch(pos.y),
    }
}

/// The start of the cell of the grid that contains a beat of the arrangement, counted from the
/// start of the clip. The beat itself if snapping is off, and `None` if it is not in the clip.
fn cell_start(arrangement: &Arrangement, clip: &MidiClip, beat: f64) -> Option<f64> {
    if !(clip.start_beat..clip.end_beat()).contains(&beat) {
        return None;
    }
    let start = match arrangement.snap_step() {
        // Without the small addition, a line could belong to the cell before it.
        Some(step) => (beat / step + 1e-6).floor() * step,
        None => beat,
    };
    Some((start - clip.start_beat).max(0.0))
}

/// The selected notes after moving them along with the pointer. They keep their distances and
/// stay within the clip.
fn moved(
    arrangement: &Arrangement,
    clip: &MidiClip,
    selected: &BTreeSet<usize>,
    drag: Drag,
    to: Place,
) -> Vec<(usize, MidiNote)> {
    let Some(grabbed) = clip.notes.get(drag.grabbed) else {
        return Vec::new();
    };
    let notes = || {
        let indices = selected.iter().copied();
        indices.filter_map(|index| Some((index, *clip.notes.get(index)?)))
    };
    let starts = || notes().map(|(_, note)| note.start_beat);
    let first = starts().fold(grabbed.start_beat, f64::min);
    let last = starts().fold(grabbed.start_beat, f64::max);
    let origin = clip.start_beat + grabbed.start_beat;
    let target = arrangement.snapped_from(origin, origin + to.beat - drag.from.beat);
    // Those that begin before the clip do not have to move.
    let shift = (target - origin)
        .min((clip.length_beats - MIN_NOTE_BEATS - last).max(0.0))
        .max(-first.max(0.0));

    let pitches = || notes().map(|(_, note)| i16::from(note.pitch));
    let lowest = pitches().fold(grabbed.pitch.into(), i16::min);
    let highest = pitches().fold(grabbed.pitch.into(), i16::max);
    let up = i16::from(to.pitch) - i16::from(drag.from.pitch);
    let up = up.clamp(-lowest, i16::from(MAX_PITCH) - highest);
    notes()
        .map(|(index, note)| {
            let moved = MidiNote {
                start_beat: note.start_beat + shift,
                pitch: (i16::from(note.pitch) + up) as u8,
                ..note
            };
            (index, moved)
        })
        .collect()
}

/// The selected notes after moving their right ends along with the pointer.
fn resized(
    arrangement: &Arrangement,
    clip: &MidiClip,
    selected: &BTreeSet<usize>,
    drag: Drag,
    to: Place,
) -> Vec<(usize, MidiNote)> {
    let Some(grabbed) = clip.notes.get(drag.grabbed) else {
        return Vec::new();
    };
    let origin = clip.start_beat + grabbed.end_beat();
    let target = arrangement.snapped_from(origin, origin + to.beat - drag.from.beat);
    let shift = target - origin;
    let indices = selected.iter().copied();
    let notes = indices.filter_map(|index| Some((index, *clip.notes.get(index)?)));
    notes
        .map(|(index, note)| {
            // On the grid, a note cannot get shorter than one step, unless it is already.
            let shortest = arrangement.snap_step().unwrap_or(MIN_NOTE_BEATS);
            let shortest = shortest.min(note.length_beats);
            let longest = (clip.length_beats - note.start_beat).max(note.length_beats);
            let length_beats = (note.length_beats + shift).min(longest).max(shortest);
            let resized = MidiNote {
                length_beats,
                ..note
            };
            (index, resized)
        })
        .collect()
}

fn is_black(pitch: u8) -> bool {
    matches!(pitch % 12, 1 | 3 | 6 | 8 | 10)
}

/// Such as `C4`, which is the pitch 60.
pub(crate) fn pitch_name(pitch: u8) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let octave = i16::from(pitch) / 12 - 1;
    format!("{}{octave}", NAMES[usize::from(pitch % 12)])
}

/// The pitch with a name such as `C4` or `f#2`.
pub(crate) fn pitch_of(name: &str) -> Option<u8> {
    (0..=MAX_PITCH).find(|pitch| pitch_name(*pitch).eq_ignore_ascii_case(name))
}

/// A number of beats with at most three decimals.
fn rounded(beats: f64) -> f64 {
    (beats * 1000.0).round() / 1000.0
}

/// The rows, the lines of the grid, the loop, and what is outside the clip.
fn paint_background(
    painter: &Painter,
    grid: Rect,
    rows: Rows,
    scale: &Scale,
    view: &ViewState,
    clip: &MidiClip,
) {
    painter.rect_filled(grid, 0.0, colors().lane);
    for pitch in rows.visible(grid.y_range()) {
        let row = Rect::from_x_y_ranges(grid.x_range(), rows.y(pitch));
        if is_black(pitch) {
            painter.rect_filled(row, 0.0, colors().background.gamma_multiply(0.6));
        }
        if pitch % 12 == 0 {
            painter.hline(grid.x_range(), row.bottom(), (1.0, colors().grid_bar));
        }
    }
    paint_grid(painter, grid, scale, &view.arrangement);
    if let Some(range) = visible_loop(view) {
        let faint = if view.telemetry.looping { 0.35 } else { 0.15 };
        let x = scale.x(range.start)..=scale.x(range.end);
        let band = Rect::from_x_y_ranges(x, grid.y_range());
        painter.rect_filled(band, 0.0, colors().accent_tint.gamma_multiply(faint));
    }
    let start = scale.x(clip.start_beat);
    let end = scale.x(clip.end_beat());
    let outside = colors().shell.gamma_multiply(0.6);
    for (from, to) in [(grid.left(), start), (end, grid.right())] {
        if from < to {
            painter.rect_filled(
                Rect::from_x_y_ranges(from..=to, grid.y_range()),
                0.0,
                outside,
            );
        }
    }
    let color = view.clip_color(clip.track_id);
    for x in [start, end] {
        painter.vline(x, grid.y_range(), Stroke::new(1.0, color));
    }
}

fn paint_note(painter: &Painter, rect: Rect, velocity: u8, color: egui::Color32, selected: bool) {
    let rect = rect.shrink2(vec2(0.5, 0.5));
    let (fill, outline) = if selected {
        (colors().accent, colors().strong_text)
    } else {
        (color, color)
    };
    let opaque = colors().lane;
    let corners = CornerRadius::same(2);
    painter.rect(
        rect,
        corners,
        opaque.lerp_to_gamma(fill, note_opacity(velocity)),
        Stroke::new(1.0, outline),
        StrokeKind::Inside,
    );
}

/// The keys on the left, as on a piano that stands on its side. The one that the pointer is on is
/// lit.
fn paint_keys(ui: &Ui, area: Rect, rows: Rows, color: egui::Color32, grid: Rect) {
    let painter = ui.painter_at(area);
    let strip = area.with_max_x(area.left() + COLOR_STRIP);
    let keys = area.with_min_x(strip.right() + 2.0);
    painter.rect_filled(keys, 0.0, colors().white_key);
    let pointer = ui.input(|input| input.pointer.hover_pos());
    let pointer = pointer.filter(|_| ui.rect_contains_pointer(area.union(grid)));
    let lit = pointer.map(|pointer| rows.pitch(pointer.y));
    for pitch in rows.visible(area.y_range()) {
        let row = Rect::from_x_y_ranges(keys.x_range(), rows.y(pitch));
        if is_black(pitch) {
            let key = row.with_max_x(row.left() + row.width() * 0.6);
            painter.rect_filled(key, 1.0, colors().black_key);
            // The white keys around it touch in its middle.
            let rest = Rangef::new(key.right(), row.right());
            painter.hline(rest, row.center().y, (1.0, colors().black_key));
        } else if matches!(pitch % 12, 0 | 5) {
            painter.hline(row.x_range(), row.bottom(), (1.0, colors().black_key));
        }
        if lit == Some(pitch) {
            painter.rect_filled(row, 0.0, colors().accent.gamma_multiply(0.45));
        }
        if pitch % 12 == 0 {
            painter.text(
                pos2(row.right() - 4.0, row.center().y),
                Align2::RIGHT_CENTER,
                pitch_name(pitch),
                FontId::proportional(10.0),
                colors().black_key,
            );
        }
    }
    painter.rect_filled(strip, 1.0, color);
}

#[cfg(test)]
impl PianoRoll {
    pub fn clip_id(&self) -> Option<u64> {
        self.clip_id
    }

    pub fn selected(&self) -> Vec<usize> {
        self.selected.iter().copied().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustystudio_core::arrangement::SnapGrid;

    fn note(pitch: u8, start_beat: f64, length_beats: f64) -> MidiNote {
        MidiNote {
            pitch,
            velocity: 100,
            start_beat,
            length_beats,
            channel: 0,
        }
    }

    /// From beat 4 to 12.
    fn clip(notes: &[MidiNote]) -> MidiClip {
        MidiClip {
            id: 1,
            track_id: 1,
            start_beat: 4.0,
            length_beats: 8.0,
            name: "a".into(),
            notes: notes.to_vec(),
        }
    }

    /// Drags the first note from beat 5 and pitch 60 with all notes selected. Returns the pitch,
    /// the start and the length of each.
    fn drag(
        clip: &MidiClip,
        kind: DragKind,
        beat: f64,
        pitch: u8,
        snap: bool,
    ) -> Vec<(u8, f64, f64)> {
        let mut arrangement = Arrangement::default();
        arrangement.snap.enabled = snap;
        let drag = Drag {
            grabbed: 0,
            kind,
            from: Place {
                beat: 5.0,
                pitch: 60,
            },
        };
        let selected = (0..clip.notes.len()).collect();
        let to = Place { beat, pitch };
        let notes = match kind {
            DragKind::Move => moved(&arrangement, clip, &selected, drag, to),
            DragKind::Resize => resized(&arrangement, clip, &selected, drag, to),
        };
        let notes = notes.into_iter();
        notes
            .map(|(_, note)| (note.pitch, note.start_beat, note.length_beats))
            .collect()
    }

    #[test]
    fn rows_and_pitches_convert_both_ways() {
        let rows = Rows { top: 50.0 };
        for pitch in [0, 1, 60, 126, 127] {
            assert_eq!(rows.pitch(rows.y(pitch).center()), pitch);
        }
        assert_eq!(rows.y(127).min, 50.0);
        assert_eq!((rows.pitch(-999.0), rows.pitch(9999.0)), (127, 0));
        let visible = rows.visible(Rangef::new(rows.y(64).center(), rows.y(60).center()));
        assert_eq!(visible, 60..=64);
    }

    #[test]
    fn pitches_have_names() {
        let names = [0, 59, 60, 61, 69, 127].map(pitch_name);
        assert_eq!(names, ["C-1", "B3", "C4", "C#4", "A4", "G9"]);
        assert!(is_black(61) && !is_black(60) && !is_black(64));
    }

    #[test]
    fn cells_begin_on_the_grid_of_the_arrangement() {
        let mut arrangement = Arrangement::default();
        let mut clip = clip(&[]);
        let cell =
            |arrangement: &Arrangement, clip: &MidiClip, beat| cell_start(arrangement, clip, beat);
        assert_eq!(cell(&arrangement, &clip, 5.9), Some(1.0));
        assert_eq!(cell(&arrangement, &clip, 6.0), Some(2.0));
        assert_eq!(cell(&arrangement, &clip, 3.9), None);
        assert_eq!(cell(&arrangement, &clip, 12.0), None);
        arrangement.snap.grid = SnapGrid::Eighth;
        assert_eq!(cell(&arrangement, &clip, 5.9), Some(1.5));
        // A clip that is not on the grid itself.
        clip.start_beat = 4.3;
        assert_eq!(cell(&arrangement, &clip, 4.4), Some(0.0));
        let start = cell(&arrangement, &clip, 4.6).unwrap();
        assert!((start - 0.2).abs() < 1e-9);
        arrangement.snap.enabled = false;
        assert_eq!(cell(&arrangement, &clip, 5.3), Some(5.3 - 4.3));
    }

    #[test]
    fn notes_move_together_and_stay_in_the_clip() {
        let clip = clip(&[note(60, 1.0, 1.0), note(64, 3.0, 2.0)]);
        let to = |beat, pitch| drag(&clip, DragKind::Move, beat, pitch, true);
        assert_eq!(to(6.2, 62), [(62, 2.0, 1.0), (66, 4.0, 2.0)]);
        // Close to where it was.
        assert_eq!(to(5.3, 60), [(60, 1.0, 1.0), (64, 3.0, 2.0)]);
        assert_eq!(to(-50.0, 0), [(0, 0.0, 1.0), (4, 2.0, 2.0)]);
        let far = to(99.0, 127);
        assert_eq!((far[0].0, far[1].0), (123, 127));
        assert_eq!(far[1].1, 8.0 - MIN_NOTE_BEATS);
        assert_eq!(far[0].1, far[1].1 - 2.0);
        let free = drag(&clip, DragKind::Move, 5.3, 60, false);
        assert!((free[0].1 - 1.3).abs() < 1e-9);
    }

    #[test]
    fn notes_get_longer_and_shorter() {
        let clip = clip(&[note(60, 1.0, 1.0), note(64, 3.0, 2.0)]);
        let to = |beat| drag(&clip, DragKind::Resize, beat, 80, true);
        assert_eq!(to(6.9), [(60, 1.0, 3.0), (64, 3.0, 4.0)]);
        // One step of the grid is left, and nothing goes on after the end of the clip.
        assert_eq!(to(0.0), [(60, 1.0, 1.0), (64, 3.0, 1.0)]);
        assert_eq!(to(99.0), [(60, 1.0, 7.0), (64, 3.0, 5.0)]);
        let free = drag(&clip, DragKind::Resize, 0.0, 60, false);
        assert_eq!(free[0].2, MIN_NOTE_BEATS);
    }

    /// Trimming a clip hides notes, but they are still there.
    #[test]
    fn notes_that_begin_before_the_clip_can_be_moved() {
        let clip = clip(&[note(60, -0.5, 2.0)]);
        // Not further away from the clip.
        assert_eq!(drag(&clip, DragKind::Move, 1.0, 60, false)[0].1, -0.5);
        assert_eq!(drag(&clip, DragKind::Move, 6.0, 60, false)[0].1, 0.5);
    }

    #[test]
    fn the_timeline_keeps_some_room() {
        assert_eq!(height(800.0), HEIGHT);
        assert_eq!(height(500.0), 240.0);
        assert_eq!(height(300.0), MIN_HEIGHT);
    }
}
