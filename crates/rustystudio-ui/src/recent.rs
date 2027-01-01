//! The list of recent projects, with what is known about their files.
//!
//! The list itself is in the [`Settings`](crate::settings::Settings). Nothing but the user removes a project from
//! it: one whose file is gone stays, and is marked as missing. It may only be on a drive that is not connected.
//!
//! Asking for a file on such a drive, or on a computer in the network that is turned off, can take half a minute.
//! So the window never does that itself. A thread looks for all files, and reports one after the other.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use egui::{Align2, Button, FontId, Id, Popup, Rect, Role, Sense, Ui, WidgetInfo, pos2, vec2};

use crate::action::Action;
use crate::projects::{name_of, time_ago};
use crate::theme::{self, colors};
use crate::widgets::icon;

/// How often to look for the files while the list is visible.
const CHECK_INTERVAL: Duration = Duration::from_secs(3);

const ROW_HEIGHT: f32 = 44.0;
/// For the button at the right end of a row.
const REMOVE_WIDTH: f32 = 28.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileState {
    /// With the time of the last change, if the system knows it.
    Found(Option<SystemTime>),
    Missing,
}

impl FileState {
    /// Can take long, see above.
    fn of(path: &Path) -> Self {
        match fs::metadata(path) {
            Ok(file) if file.is_file() => Self::Found(file.modified().ok()),
            _ => Self::Missing,
        }
    }
}

/// What is known about the files of the recent projects.
#[derive(Default)]
pub(crate) struct RecentFiles {
    known: BTreeMap<PathBuf, FileState>,
    /// The results of a thread that is looking for the files.
    check: Option<Receiver<(PathBuf, FileState)>>,
    /// What it was asked for, and when.
    asked: Vec<PathBuf>,
    last_check: Option<Instant>,
    /// Something may have changed since then.
    outdated: bool,
}

impl RecentFiles {
    /// Takes the results that have arrived, and looks for the files again if it is time. To be called with every
    /// frame.
    pub fn update(&mut self, paths: &[PathBuf], is_visible: bool) {
        if let Some(check) = &self.check {
            loop {
                match check.try_recv() {
                    Ok((path, state)) => {
                        self.known.insert(path, state);
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.check = None;
                        break;
                    }
                }
            }
        }
        let is_old = self
            .last_check
            .is_none_or(|time| time.elapsed() >= CHECK_INTERVAL);
        if self.check.is_none() && (self.outdated || self.asked != paths || is_visible && is_old) {
            self.asked = paths.to_vec();
            self.known.retain(|path, _| paths.contains(path));
            self.last_check = Some(Instant::now());
            self.outdated = false;
            self.check = Some(look_for(paths.to_vec()));
        }
    }

    /// Looks for the files again at the next opportunity.
    pub fn refresh(&mut self) {
        self.outdated = true;
    }

    /// Whether a file is certainly gone.
    pub fn is_missing(&self, path: &Path) -> bool {
        self.known.get(path) == Some(&FileState::Missing)
    }

    #[cfg(test)]
    pub fn is_checking(&self) -> bool {
        self.check.is_some()
    }
}

/// Reports the state of each file as soon as it is known. Without a thread, the channel is closed at once.
fn look_for(paths: Vec<PathBuf>) -> Receiver<(PathBuf, FileState)> {
    let (sender, receiver): (Sender<_>, _) = channel();
    let task = move || {
        for path in paths {
            let state = FileState::of(&path);
            if sender.send((path, state)).is_err() {
                break;
            }
        }
    };
    let _ = thread::Builder::new()
        .name("recent projects".into())
        .spawn(task);
    receiver
}

/// The list. A click opens a project, and the cross at the end of its row removes it from the list.
pub(crate) fn show_list(
    ui: &mut Ui,
    paths: &[PathBuf],
    files: &RecentFiles,
    actions: &mut Vec<Action>,
) {
    if paths.is_empty() {
        ui.weak("Projects appear here once they have been saved or opened.");
    }
    ui.spacing_mut().item_spacing.y = 2.0;
    for path in paths {
        show_row(ui, path, files.known.get(path).copied(), actions);
    }
}

fn show_row(ui: &mut Ui, path: &Path, state: Option<FileState>, actions: &mut Vec<Action>) {
    let is_missing = state == Some(FileState::Missing);
    let name = name_of(path);
    let size = vec2(ui.available_width(), ROW_HEIGHT);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let id = Id::unique("recent project").with(ui.scope_id()).with(path);
    let response = ui.interact(rect, id, Sense::click());
    let label = if is_missing {
        format!("Open {name}, which is missing")
    } else {
        format!("Open {name}")
    };
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
    // Above the row, so that it gets the clicks on it.
    let corner = rect.with_min_x(rect.right() - REMOVE_WIDTH);
    let remove = ui.interact(corner, id.with("remove"), Sense::click());
    let label = format!("Remove {name} from the list");
    remove.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));

    let lit = response.hovered() || response.has_focus() || remove.hovered() || remove.has_focus();
    let fill = if lit {
        colors().raised
    } else {
        colors().header
    };
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, fill);

    let (time, color) = match state {
        Some(FileState::Missing) => ("Missing".into(), colors().error_text),
        Some(FileState::Found(Some(modified))) => {
            // A file from the future is as new as it gets.
            let age = SystemTime::now().duration_since(modified);
            let age = time_ago(age.map_or(0, |age| age.as_secs()));
            (age, colors().weak_text)
        }
        Some(FileState::Found(None)) | None => (String::new(), colors().weak_text),
    };
    let (upper, lower) = (rect.top() + 15.0, rect.top() + 31.0);
    let time = painter.text(
        pos2(corner.left() - 4.0, upper),
        Align2::RIGHT_CENTER,
        time,
        FontId::proportional(11.5),
        color,
    );
    let name_color = match (is_missing, lit) {
        (true, _) => colors().weak_text,
        (false, true) => colors().strong_text,
        (false, false) => colors().text,
    };
    let left = rect.left() + 10.0;
    let text = |right: f32, y: f32, text: String, size: f32, color| {
        let font = FontId::proportional(size);
        let room = Rect::from_x_y_ranges(left..=right, rect.y_range());
        let painter = painter.with_clip_rect(room);
        painter.text(pos2(left, y), Align2::LEFT_CENTER, text, font, color);
    };
    text(time.left() - 8.0, upper, name.clone(), 14.0, name_color);
    let folder = path.display().to_string();
    text(corner.left() - 4.0, lower, folder, 11.0, colors().weak_text);
    let cross = if remove.hovered() || remove.has_focus() {
        colors().strong_text
    } else {
        colors().weak_text
    };
    let font = FontId::proportional(16.0);
    painter.text(
        corner.center(),
        Align2::CENTER_CENTER,
        icon::CLOSE,
        font,
        cross,
    );

    let open = || Action::OpenRecent(path.to_owned());
    let forget = || Action::ForgetProject(path.to_owned());
    Popup::context_menu(&response)
        .id(id.with("menu"))
        .style(theme::menu_style)
        .show(|ui| {
            if ui.add_enabled(!is_missing, Button::new("Open")).clicked() {
                actions.push(open());
            }
            if ui.button("Remove from List").clicked() {
                actions.push(forget());
            }
        });
    if response.clicked() {
        actions.push(open());
    }
    let hint = if is_missing {
        format!(
            "{}\n\nThere is no such file at the moment. It may have been moved, or its drive is not \
             connected.",
            path.display()
        )
    } else {
        path.display().to_string()
    };
    response.on_hover_text(hint);
    if remove
        .on_hover_text("Removes the project from this list. Its file stays where it is.")
        .clicked()
    {
        actions.push(forget());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(files: &mut RecentFiles, paths: &[PathBuf], is_visible: bool) {
        files.update(paths, is_visible);
        while files.is_checking() {
            thread::sleep(Duration::from_millis(1));
            files.update(paths, false);
        }
    }

    #[test]
    fn files_are_looked_for_when_it_is_time() {
        let folder =
            std::env::temp_dir().join(format!("rustystudio-recent-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let (here, gone) = (folder.join("here.rustudio"), folder.join("gone.rustudio"));
        fs::write(&here, "").unwrap();
        // A folder is no project.
        let paths = [here.clone(), gone.clone(), folder.clone()];
        let mut files = RecentFiles::default();
        assert!(!files.is_missing(&gone));
        wait(&mut files, &paths, false);
        assert!(matches!(
            files.known.get(&here),
            Some(FileState::Found(Some(_)))
        ));
        assert!(files.is_missing(&gone) && files.is_missing(&folder));

        // Nothing has changed, and it was only a moment ago.
        files.update(&paths, true);
        assert!(!files.is_checking());
        // Unless there is a reason to look again.
        fs::write(&gone, "").unwrap();
        files.refresh();
        wait(&mut files, &paths, false);
        assert!(!files.is_missing(&gone));
        // Later, only if the list is visible.
        files.last_check = Instant::now().checked_sub(CHECK_INTERVAL);
        files.update(&paths, false);
        assert!(!files.is_checking());
        fs::remove_file(&here).unwrap();
        wait(&mut files, &paths, true);
        assert!(files.is_missing(&here));
        // What is not on the list any more is forgotten.
        wait(&mut files, &paths[1..], false);
        assert!(!files.is_missing(&here));
        fs::remove_dir_all(&folder).unwrap();
    }
}
