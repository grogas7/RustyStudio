//! Which project is open, and what has to be settled before another one can take its place.
//!
//! Opening a project, starting a new one and quitting have in common that unsaved changes would
//! be lost. So all of them are [requested](Projects::request) first. If there are such changes,
//! the user is asked, and may want to save them before anything else happens. That takes until the
//! control thread reports success, and maybe a file dialog. What to do after that is kept as
//! [`Next`] in the meantime.
//!
//! Nothing here acts by itself. The [`app`](crate::app) carries out the [`Step`]s that these
//! methods return.

use std::path::{Path, PathBuf};
use std::time::Duration;

use egui::{Button, Id, Modal, RichText, ScrollArea, Spinner, Ui, vec2};
use rustystudio_core::files::unix_time;
use rustystudio_core::message::{AudioCommand, AudioEvent, ProjectStatus};
use rustystudio_core::project::PROJECT_EXTENSION;
use rustystudio_core::recovery::Recoverable;

use crate::action::Action;
use crate::recent::{RecentFiles, show_list};
use crate::theme::colors;
use crate::widgets::main_button;

/// What the user wants to do instead of going on with the current project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Next {
    New,
    /// Choose a project to open.
    Choose,
    Open(PathBuf),
    Quit,
    /// Install the update that was downloaded, which closes the window.
    Install,
}

/// The dialogs of the system. They take the actual window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dialog {
    ImportWav,
    /// For the sampler of the track with this ID.
    LoadSample(u64),
    OpenProject,
    SaveProject,
    /// For a colour scheme.
    OpenScheme,
    SaveScheme,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Step {
    Send(AudioCommand),
    Show(Dialog),
    /// Close the window, and do not ask again. If the user has `decided` about the project, a copy
    /// of it is not needed any more.
    Quit {
        decided: bool,
    },
    /// See [`Next::Install`].
    Install,
}

/// The second half of a double-click comes within this time, in seconds. It would close the question that the
/// first one has led to.
const DOUBLE_CLICK_TIME: f64 = 0.5;

#[derive(Default)]
pub(crate) struct Projects {
    pub status: ProjectStatus,
    /// The question what to do with unsaved changes is on the screen.
    question: Option<Next>,
    /// Since when, in the time of egui.
    question_since: Option<f64>,
    /// The user wants the changes to be saved first, which has not happened yet.
    after_saving: Option<Next>,
    /// Another project is being opened, which can take a while.
    loading: bool,
    /// About the project that was opened, until the user has read them.
    warnings: Vec<String>,
    /// The copies that the program has found when it started, until the user has decided.
    recoverable: Vec<Recoverable>,
    /// The window is about to close, and everything is settled.
    pub quitting: bool,
}

impl Projects {
    /// What the title of the window should be.
    pub fn title(&self) -> String {
        let star = if self.status.dirty { "*" } else { "" };
        format!("RustyStudio — {}{star}", self.status.name())
    }

    /// Whether something is on the screen that has to be answered or waited for first.
    pub fn is_busy(&self) -> bool {
        self.loading
            || self.question.is_some()
            || !self.warnings.is_empty()
            || !self.recoverable.is_empty()
    }

    /// Goes on with something else, or asks what to do with unsaved changes. `recording` is
    /// whether there is a recording that will become a part of the project when it ends.
    pub fn request(&mut self, next: Next, recording: bool) -> Option<Step> {
        if self.loading && next == Next::Quit {
            // A plugin may take forever. This may be a project that is being recovered, so the
            // copy has to stay.
            return Some(Step::Quit { decided: false });
        }
        if self.is_busy() {
            return None;
        }
        // Forgets what the user wanted to do before a dialog was closed.
        self.after_saving = None;
        if self.status.dirty || recording {
            self.question = Some(next);
            self.question_since = None;
            return None;
        }
        Some(self.proceed(next))
    }

    fn proceed(&mut self, next: Next) -> Step {
        match next {
            Next::New => self.open(AudioCommand::NewProject),
            Next::Choose => Step::Show(Dialog::OpenProject),
            Next::Open(path) => self.open(AudioCommand::OpenProject { path }),
            Next::Quit => Step::Quit { decided: true },
            Next::Install => Step::Install,
        }
    }

    fn open(&mut self, command: AudioCommand) -> Step {
        self.loading = true;
        Step::Send(command)
    }

    /// Saves the project where it is, or asks for a place if it has none yet.
    pub fn save(&self) -> Step {
        match self.status.path.clone() {
            Some(path) => Step::Send(AudioCommand::SaveProject { path }),
            None => Step::Show(Dialog::SaveProject),
        }
    }

    /// Saves the project, and goes on with something else once that has worked.
    pub fn save_first(&mut self, next: Next) -> Step {
        self.after_saving = Some(next);
        self.save()
    }

    /// The user has chosen a project in a dialog, or closed the dialog without that.
    pub fn file_chosen(
        &mut self,
        dialog: Dialog,
        path: Option<PathBuf>,
    ) -> Result<Option<Step>, String> {
        let after_saving = self.after_saving.take();
        let Some(path) = path else {
            return Ok(None);
        };
        Ok(match dialog {
            Dialog::ImportWav | Dialog::LoadSample(_) | Dialog::OpenScheme | Dialog::SaveScheme => {
                None
            }
            Dialog::OpenProject => Some(self.open(AudioCommand::OpenProject { path })),
            Dialog::SaveProject => {
                let path = with_extension(path, PROJECT_EXTENSION)?;
                self.after_saving = after_saving;
                Some(Step::Send(AudioCommand::SaveProject { path }))
            }
        })
    }

    /// Takes note of an event, and returns what to do now that something has finished.
    pub fn apply(&mut self, event: &AudioEvent) -> Option<Step> {
        match event {
            AudioEvent::ProjectChanged(status) => self.status = status.clone(),
            AudioEvent::ProjectOpened { warnings } => {
                self.loading = false;
                self.warnings = warnings.clone();
            }
            AudioEvent::ProjectSaved => {
                let next = self.after_saving.take()?;
                return Some(self.proceed(next));
            }
            AudioEvent::ProjectFailed(_) => {
                self.loading = false;
                self.after_saving = None;
            }
            AudioEvent::RecoveryFound(found) => self.recoverable = found.clone(),
            _ => {}
        }
        None
    }

    /// Shows whatever has to be answered or waited for, above everything else.
    pub fn show(&mut self, ui: &Ui) -> Option<Step> {
        if self.loading {
            show_loading(ui);
        } else if !self.recoverable.is_empty() {
            return self.show_recovery(ui);
        } else if !self.warnings.is_empty() {
            self.show_warnings(ui);
        } else if self.question.is_some() {
            return self.show_question(ui);
        }
        None
    }

    fn show_question(&mut self, ui: &Ui) -> Option<Step> {
        let text = format!(
            "{} has changes that have not been saved.",
            self.status.name()
        );
        let time = ui.input(|input| input.time);
        let since = *self.question_since.get_or_insert(time);
        let is_early = time < since + DOUBLE_CLICK_TIME;
        let clicked_again = is_early && ui.input(|input| input.pointer.any_click());
        let answers = ["Save", "Discard", "Cancel"];
        let answer = ask(ui, "Save changes?", &answers, |ui| {
            ui.label(text);
        });
        match answer? {
            Answer::Button(0) => {
                let next = self.question.take()?;
                Some(self.save_first(next))
            }
            Answer::Button(1) => {
                let next = self.question.take()?;
                Some(self.proceed(next))
            }
            Answer::Closed if clicked_again => None,
            _ => {
                self.question = None;
                None
            }
        }
    }

    /// Asks about one copy after the other, until one of them is opened. The rest is there again
    /// the next time.
    fn show_recovery(&mut self, ui: &Ui) -> Option<Step> {
        let Recoverable { entry, problem } = self.recoverable.first()?.clone();
        let name = entry.name();
        let time = time_ago(unix_time().saturating_sub(entry.saved_at));
        let discard = Step::Send(AudioCommand::DiscardRecovery {
            entry: entry.clone(),
        });
        let Some(problem) = problem else {
            let answer = ask(ui, "Recover project?", &["Recover", "Discard"], |ui| {
                ui.label("RustyStudio has not been closed properly the last time.");
                ui.add_space(6.0);
                ui.label(format!("Recover autosaved project '{name}' from {time}?"));
                if let Some(path) = &entry.project_path {
                    ui.weak(path.display().to_string());
                }
            });
            // There is no way around it, because the copy could be overwritten later.
            return match answer? {
                Answer::Button(0) => {
                    self.recoverable.clear();
                    Some(self.open(AudioCommand::RecoverProject { entry }))
                }
                Answer::Button(1) => {
                    self.recoverable.remove(0);
                    Some(discard)
                }
                _ => None,
            };
        };
        let answer = ask(ui, "Damaged copy", &["Discard", "Keep"], |ui| {
            ui.label(format!(
                "The autosaved copy of '{name}' from {time} cannot be opened: {problem}"
            ));
        });
        let answer = answer?;
        self.recoverable.remove(0);
        (answer == Answer::Button(0)).then_some(discard)
    }

    fn show_warnings(&mut self, ui: &Ui) {
        let warnings = &self.warnings;
        let answer = ask(ui, "Not everything could be opened", &["OK"], |ui| {
            ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for warning in warnings {
                    ui.label(format!("• {warning}."));
                    ui.add_space(4.0);
                }
            });
        });
        if answer.is_some() {
            self.warnings.clear();
        }
    }
}

/// Completes a file name. The dialog usually has done so, and then it has also asked whether to
/// replace a file that exists. If not, nothing may be replaced.
pub(crate) fn with_extension(path: PathBuf, extension: &str) -> Result<PathBuf, String> {
    let is_wanted = |it: &std::ffi::OsStr| it.eq_ignore_ascii_case(extension);
    if path.extension().is_some_and(is_wanted) {
        return Ok(path);
    }
    let mut name = path.into_os_string();
    name.push(".");
    name.push(extension);
    let path = PathBuf::from(name);
    if path.exists() {
        return Err(format!(
            "{} exists already, nothing was saved",
            path.display()
        ));
    }
    Ok(path)
}

/// Tells how long something is ago, since egui does not know the time zone.
pub(crate) fn time_ago(seconds: u64) -> String {
    let (count, unit) = match seconds {
        0..60 => return "less than a minute ago".into(),
        60..3_600 => (seconds / 60, "minute"),
        3_600..86_400 => (seconds / 3_600, "hour"),
        _ => (seconds / 86_400, "day"),
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural} ago")
}

/// How the user has reacted to a question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    /// The index of a button.
    Button(usize),
    /// With the Escape key, or by clicking somewhere else.
    Closed,
}

/// Shows a question in front of everything else, until there is an answer.
pub(crate) fn ask(
    ui: &Ui,
    title: &str,
    buttons: &[&str],
    contents: impl FnOnce(&mut Ui),
) -> Option<Answer> {
    let modal = Modal::new(Id::unique("project question")).show(ui.ctx(), |ui| {
        ui.set_width(420.0);
        ui.label(RichText::new(title).size(18.0).color(colors().heading));
        ui.add_space(8.0);
        contents(ui);
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            let mut answer = None;
            for (index, name) in buttons.iter().enumerate() {
                let button = if index == 0 {
                    main_button(RichText::new(*name))
                } else {
                    Button::new(*name)
                };
                if ui.add(button.min_size(vec2(90.0, 26.0))).clicked() {
                    answer = Some(Answer::Button(index));
                }
            }
            answer
        })
        .inner
    });
    let closed = modal.should_close().then_some(Answer::Closed);
    modal.inner.or(closed)
}

fn show_loading(ui: &Ui) {
    Modal::new(Id::unique("loading")).show(ui.ctx(), |ui| {
        ui.horizontal(|ui| {
            ui.add(Spinner::new());
            ui.label(RichText::new("Loading project…").size(15.0));
        });
    });
    // The result comes at some point.
    ui.ctx().request_repaint_after(Duration::from_millis(50));
}

/// The page with the current project and those that were open before.
pub(crate) fn show_page(
    ui: &mut Ui,
    status: &ProjectStatus,
    recent: &[PathBuf],
    files: &RecentFiles,
    actions: &mut Vec<Action>,
) {
    const WIDTH: f32 = 720.0;
    let side = ((ui.available_width() - WIDTH) / 2.0).max(0.0);
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.add_space(28.0);
        ui.horizontal(|ui| {
            ui.add_space(side);
            ui.vertical(|ui| {
                ui.set_width(WIDTH.min(ui.available_width()));
                show_current(ui, status, actions);
                ui.add_space(24.0);
                ui.label(RichText::new("Recent projects").size(17.0));
                ui.add_space(6.0);
                show_list(ui, recent, files, actions);
            });
        });
    });
}

fn show_current(ui: &mut Ui, status: &ProjectStatus, actions: &mut Vec<Action>) {
    ui.label(RichText::new("Projects").size(26.0).color(colors().heading));
    ui.add_space(10.0);
    let changes = if status.dirty { " (not saved)" } else { "" };
    ui.label(RichText::new(format!("Open now: {}{changes}", status.name())).size(15.0));
    let path = status.path.as_ref();
    ui.weak(path.map_or("No file yet".into(), |path| path.display().to_string()));
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        for (name, action) in [
            ("New Project", Action::NewProject),
            ("Open Project…", Action::OpenProject),
        ] {
            let button = Button::new(RichText::new(name).size(14.0)).min_size(vec2(140.0, 30.0));
            if ui.add(button).clicked() {
                actions.push(action);
            }
        }
    });
}

/// The name of the project in a file, for display.
pub(crate) fn name_of(path: &Path) -> String {
    rustystudio_core::recovery::project_name(Some(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_are_completed_but_nothing_is_replaced() {
        let folder =
            std::env::temp_dir().join(format!("rustystudio-ui-{}-ext", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = |name: &str| folder.join(name);
        let with_extension = |path| with_extension(path, PROJECT_EXTENSION);
        for name in ["a.rustudio", "A.RUSTUDIO"] {
            assert_eq!(with_extension(file(name)), Ok(file(name)));
        }
        let completed = with_extension(file("song v1.2"));
        assert_eq!(completed, Ok(file("song v1.2.rustudio")));
        std::fs::write(file("b.rustudio"), "").unwrap();
        assert!(with_extension(file("b")).is_err());
        // The dialog has asked about this one.
        assert!(with_extension(file("b.rustudio")).is_ok());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn times_are_told_in_the_largest_unit() {
        for (seconds, text) in [
            (0, "less than a minute ago"),
            (60, "1 minute ago"),
            (3_599, "59 minutes ago"),
            (7_200, "2 hours ago"),
            (100_000, "1 day ago"),
        ] {
            assert_eq!(time_ago(seconds), text);
        }
    }

    #[test]
    fn what_was_wanted_is_forgotten_with_the_dialog() {
        let mut projects = Projects::default();
        projects.status.dirty = true;
        assert_eq!(projects.request(Next::New, false), None);
        projects.after_saving = projects.question.take();
        assert_eq!(projects.save(), Step::Show(Dialog::SaveProject));
        assert_eq!(projects.file_chosen(Dialog::SaveProject, None), Ok(None));
        // Saving later does not suddenly open a new project.
        assert_eq!(projects.apply(&AudioEvent::ProjectSaved), None);
    }

    #[test]
    fn a_window_can_be_closed_while_a_project_is_loading() {
        let mut projects = Projects::default();
        assert!(projects.request(Next::New, false).is_some());
        assert_eq!(projects.request(Next::New, false), None);
        let quit = Step::Quit { decided: false };
        assert_eq!(projects.request(Next::Quit, false), Some(quit));
    }
}
