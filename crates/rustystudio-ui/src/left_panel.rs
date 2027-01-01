//! The panel on the left: what can be done with the edit, with the keys that do the same.
//! Entries for what does not exist yet are there already, but do nothing.

use std::path::{Path, PathBuf};

use egui::{Align2, FontId, ScrollArea, Sense, Ui, vec2};

use crate::action::Action;
use crate::app::ViewState;
use crate::shell::{Pane, Shell};
use crate::theme::colors;
use crate::timeline::Zoom;
use crate::widgets::{Row, icon, separator};

pub(crate) const WIDTH: f32 = 262.0;

const ROW_HEIGHT: f32 = 17.0;
const HEADER_HEIGHT: f32 = 26.0;

enum Entry {
    /// Only a label for now.
    Label(&'static str),
    Do(&'static str, Action),
    /// The name, the keys that are meant for it, and when it comes.
    Later(&'static str, &'static str, &'static str),
    Space(f32),
    Separator,
}

/// For what is not planned for any milestone of version 0.1.
const NOT_YET: &str = "Not available yet";

const ENTRIES: [Entry; 28] = {
    use Entry::{Do, Label, Later, Separator, Space};
    [
        Label("Genre"),
        Label("Info"),
        Space(14.0),
        Separator,
        Later("Edit Tags…", "", NOT_YET),
        Separator,
        Do("Save Edit", Action::SaveProject),
        Separator,
        Do("Insert new MIDI clip", Action::InsertMidiClip),
        Later("Insert new Step clip", "", NOT_YET),
        Separator,
        Do("Insert new track", Action::AddTrack),
        Later("Insert new Folder track", "", NOT_YET),
        Separator,
        Do("Jump to the start of selected clips", Action::JumpToStart),
        Do("Jump to the end of selected clips", Action::JumpToEnd),
        Do("Arm or disarm all inputs", Action::ArmAll),
        Separator,
        Do("Zoom to fit", Action::Zoom(Zoom::Fit)),
        Later("Show or hide big input meters", "F12", NOT_YET),
        Do("Show or hide Mixer", Action::Toggle(Pane::Mixer)),
        Do("Show or hide plugins", Action::Toggle(Pane::Plugins)),
        Later("Show or hide inputs", "SHIFT + F12", NOT_YET),
        Do("Show or hide Browser", Action::Toggle(Pane::Browser)),
        Do("Show or hide Device Settings", Action::Toggle(Pane::Device)),
        Separator,
        Do("Quit RustyStudio", Action::Quit),
        Separator,
        // The paths follow.
    ]
};

/// What stays the same from one frame to the next.
#[derive(Default)]
pub(crate) struct LeftPanel {
    paths_open: bool,
}

impl LeftPanel {
    /// `audio_folder` is where imported files come from. `has_selection` is whether any clip
    /// is selected.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        shell: &Shell,
        view: &ViewState,
        audio_folder: Option<&Path>,
        has_selection: bool,
        actions: &mut Vec<Action>,
    ) {
        ui.spacing_mut().item_spacing.y = 0.0;
        show_header(ui);
        egui::Panel::bottom("macros")
            .exact_size(20.0)
            .frame(egui::Frame::new().fill(colors().button))
            .show_separator_line(false)
            .show(ui, |ui| {
                Row::new("Add Macro")
                    .right(icon::CLOSED)
                    .size(20.0, 12.0)
                    .later(NOT_YET)
                    .show(ui);
            });
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.add_space(4.0);
            for entry in &ENTRIES {
                show_entry(ui, entry, shell, view, has_selection, actions);
            }
            self.show_paths(ui, audio_folder, &view.plugin_folders);
        });
    }

    fn show_paths(&mut self, ui: &mut Ui, audio_folder: Option<&Path>, plugins: &[PathBuf]) {
        let arrow = if self.paths_open {
            icon::OPEN
        } else {
            icon::CLOSED
        };
        let row = Row::new("Audio File Paths").icon(icon::STAR).right(arrow);
        if row.size(ROW_HEIGHT, 12.0).show(ui).clicked() {
            self.paths_open = !self.paths_open;
        }
        if !self.paths_open {
            return;
        }
        let mut list = |title: &str, folders: &[&Path]| {
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                ui.weak(title);
            });
            for folder in folders {
                let text = folder.display().to_string();
                Row::new(&text)
                    .indent(18.0)
                    .size(16.0, 11.0)
                    .hint(&text)
                    .show(ui);
            }
        };
        list("WAV files", &audio_folder.into_iter().collect::<Vec<_>>());
        let plugins: Vec<&Path> = plugins.iter().map(PathBuf::as_path).collect();
        list("Plugins", &plugins);
    }
}

fn show_header(ui: &mut Ui) {
    let size = vec2(ui.available_width(), HEADER_HEIGHT);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 0.0, colors().panel);
    let font = FontId::proportional(12.5);
    let left = rect.left_center() + vec2(8.0, 0.0);
    let text = format!("{}  Edit", icon::EDIT);
    painter.text(left, Align2::LEFT_CENTER, text, font.clone(), colors().text);
    let right = rect.right_center() - vec2(8.0, 0.0);
    let stars = format!("{} {}", icon::PRESET, icon::STAR);
    painter.text(right, Align2::RIGHT_CENTER, stars, font, colors().weak_text);
}

fn show_entry(
    ui: &mut Ui,
    entry: &Entry,
    shell: &Shell,
    view: &ViewState,
    has_selection: bool,
    actions: &mut Vec<Action>,
) {
    let row = |name| Row::new(name).icon(icon::STAR).size(ROW_HEIGHT, 12.0);
    let brackets = |keys: &str| {
        if keys.is_empty() {
            String::new()
        } else {
            format!("[{keys}]")
        }
    };
    match entry {
        Entry::Label(name) => {
            row(name).title().show(ui);
        }
        Entry::Do(name, action) => {
            let keys = brackets(&action.keys().to_uppercase().replace('+', " + "));
            let available = action.is_available(shell, view, has_selection);
            if row(name).right(&keys).enabled(available).show(ui).clicked() {
                actions.push(action.clone());
            }
        }
        Entry::Later(name, keys, milestone) => {
            row(name).right(&brackets(keys)).later(milestone).show(ui);
        }
        Entry::Space(height) => {
            ui.add_space(*height);
        }
        Entry::Separator => separator(ui, 13.0),
    }
}
