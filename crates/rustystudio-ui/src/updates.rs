//! Offers new versions of the program, downloads them and starts to install them.
//!
//! All of the work is up to an [`UpdateService`], which blocks. So every task runs on a thread of its own,
//! and reports through a channel that is looked at with every frame. Neither the window nor the control
//! thread nor the audio ever waits for it, and playback goes on behind the questions.
//!
//! The program looks for a new version when it starts, but only once a day. Whatever goes wrong with that
//! is nobody's business but the console's. If there is a new version, the question about it waits until the
//! user can deal with it: not in the first seconds, not while a project is opened, not while something else
//! asks a question or the mouse is in use, and never during a recording.
//!
//! Like in [`projects`](crate::projects), what has to happen to the rest of the program is returned as a
//! [`Wish`].

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::thread;

use egui::{ProgressBar, Spinner, Ui};
use rustystudio_core::files::unix_time;
use rustystudio_core::message::{AudioEvent, ProjectStatus};
use rustystudio_core::updater::{
    CURRENT_VERSION, Downloaded, Progress, ReleaseInfo, UpdateAvailable, UpdateError,
    UpdateService, is_check_due, is_newer,
};

use crate::action::has_question;
use crate::projects::{Answer, ask, time_ago};
use crate::settings::UpdateSettings;
use crate::theme::colors;

/// The seconds after the start in which nobody is asked anything.
const QUIET_TIME: f64 = 3.0;

/// The seconds in which the last question does not take an answer yet. It appears by itself, maybe right
/// where somebody is about to cancel the download.
const REACTION_TIME: f64 = 0.5;

/// How much of the description of a release is shown.
const NOTE_LINES: usize = 5;
const NOTE_LENGTH: usize = 160;

/// What the rest of the program has to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wish {
    /// Call [`Updates::install`]. Whether there are unsaved changes does not matter any more.
    Install,
    /// The same, as soon as the project is saved.
    SaveAndInstall,
    /// Close the window. The installer waits for that.
    Quit,
}

type Check = Receiver<Result<Option<UpdateAvailable>, UpdateError>>;

enum Message {
    Progress(Progress),
    Done(Result<Downloaded, UpdateError>),
}

/// What is on the screen, or waits for its turn.
#[derive(Default)]
enum Stage {
    #[default]
    Idle,
    Offer(UpdateAvailable),
    Downloading {
        version: String,
        progress: Progress,
        /// Dropped when nobody waits any more.
        messages: Receiver<Message>,
        _cancel: CancelOnDrop,
    },
    /// The installer is there, and the user has to agree that the program closes.
    Ready {
        update: Downloaded,
        /// Since when that is on the screen.
        since: Option<f64>,
    },
    /// Windows asks for its permission.
    Installing(Receiver<Result<(), UpdateError>>),
    /// The window closes any moment.
    Leaving,
    Failed(String),
}

/// The result of the last check, for the settings.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum Status {
    /// There was none since the start.
    #[default]
    Unknown,
    UpToDate,
    Available(String),
    /// There is a new version, but not for this system.
    NotInstallable(String),
    Failed(String),
}

#[derive(Default)]
pub(crate) struct Updates {
    /// `None` if the program has no folder for the installers.
    service: Option<Arc<dyn UpdateService>>,
    /// When the first frame was shown.
    start: Option<f64>,
    /// The control thread has not opened the first project yet.
    opens_project: bool,
    check: Option<Check>,
    /// The user wants to know the result of the check, whatever it is.
    is_manual: bool,
    /// The result is shown in a window of its own.
    in_window: bool,
    status: Status,
    stage: Stage,
    /// Whether the stage is on the screen already, and does not have to wait for its turn.
    is_visible: bool,
}

impl Updates {
    pub fn new(service: Arc<dyn UpdateService>, opens_project: bool) -> Self {
        Self {
            service: Some(service),
            opens_project,
            ..Self::default()
        }
    }

    /// Takes note of an event from the control thread.
    pub fn apply(&mut self, event: &AudioEvent) {
        if let AudioEvent::ProjectOpened { .. } | AudioEvent::ProjectFailed(_) = event {
            self.opens_project = false;
        }
    }

    /// Whether [`check_now`](Self::check_now) would do anything.
    pub fn can_check(&self) -> bool {
        self.service.is_some()
            && matches!(self.stage, Stage::Idle)
            && !(self.check.is_some() && self.is_manual)
    }

    /// Looks for a new version, no matter when that has happened for the last time.
    pub fn check_now(&mut self) {
        if self.can_check() {
            self.is_manual = true;
            self.start_check();
        }
    }

    /// The same, with the result in a window of its own.
    pub fn check_from_menu(&mut self) {
        self.check_now();
        // Otherwise, there is a question about an update already.
        self.in_window = matches!(self.stage, Stage::Idle);
    }

    fn start_check(&mut self) {
        // The one that runs already is just as good.
        if let (None, Some(service)) = (&self.check, self.service.clone()) {
            self.check = Some(run(move || service.check()));
        }
    }

    /// Starts to install what was downloaded.
    pub fn install(&mut self) {
        if let (Stage::Ready { update, .. }, Some(service)) = (&self.stage, self.service.clone()) {
            let update = update.clone();
            self.stage = Stage::Installing(run(move || service.install(&update)));
        }
    }

    /// What is known about new versions, for the settings.
    pub fn status(&self, settings: &UpdateSettings) -> String {
        if self.service.is_none() {
            return "There is no folder for updates on this computer.".into();
        }
        if self.check.is_some() && self.is_manual {
            return "Asking GitHub…".into();
        }
        match &self.status {
            Status::UpToDate => "RustyStudio is up to date.".into(),
            Status::Available(version) => format!("Version {version} is available."),
            Status::NotInstallable(version) => {
                format!("Version {version} is available, but not as an installer for this system.")
            }
            Status::Failed(error) => format!("Could not check for updates: {error}."),
            Status::Unknown => {
                let seen = settings.last_seen_version.as_deref();
                let seen = seen.filter(|version| is_newer(version, CURRENT_VERSION));
                match (seen, settings.last_check) {
                    (Some(version), _) => format!("Version {version} is available."),
                    (None, Some(time)) => {
                        let time = time_ago(unix_time().saturating_sub(time));
                        format!("Last checked {time}.")
                    }
                    (None, None) => "Not checked yet.".into(),
                }
            }
        }
    }

    /// Does everything that is due with this frame, and shows the current question if there is one. `is_free`
    /// is whether nothing forbids that at the moment, such as a recording.
    pub fn show(
        &mut self,
        ui: &Ui,
        settings: &mut UpdateSettings,
        project: &ProjectStatus,
        is_free: bool,
    ) -> Option<Wish> {
        let time = ui.input(|input| input.time);
        if self.start.is_none() {
            self.start = Some(time);
            if settings.check_on_startup && is_check_due(settings.last_check, unix_time()) {
                self.start_check();
            }
        }
        self.receive_check(settings);
        let wish = self.receive_work();
        if wish.is_some() {
            return wish;
        }
        if !is_free || !(self.is_visible || self.may_appear(ui, time)) {
            self.is_visible = false;
            return None;
        }
        self.is_visible = !matches!(self.stage, Stage::Idle) || self.in_window;
        self.show_stage(ui, settings, project, time)
    }

    /// Whether a question can come up without bothering anybody.
    fn may_appear(&self, ui: &Ui, time: f64) -> bool {
        let is_quiet =
            self.opens_project || self.start.is_none_or(|start| time < start + QUIET_TIME);
        let is_in_use = has_question(ui) || ui.input(|input| input.pointer.any_down());
        // Who has asked for it does not have to wait for the first seconds.
        (self.is_manual || self.in_window || !is_quiet) && !is_in_use
    }

    fn receive_check(&mut self, settings: &mut UpdateSettings) {
        let Some(result) = self.check.as_ref().and_then(take) else {
            return;
        };
        self.check = None;
        let update = match result.unwrap_or(Err(stopped())) {
            Ok(update) => update,
            Err(error) if self.is_manual => {
                self.status = Status::Failed(error.to_string());
                return;
            }
            Err(error) => {
                // Being offline is nothing special. The next start tries it again.
                eprintln!("could not check for updates: {error}");
                return;
            }
        };
        settings.last_check = Some(unix_time());
        let version = update.as_ref().map(|update| &*update.release.version);
        settings.last_seen_version = Some(version.unwrap_or(CURRENT_VERSION).into());
        let Some(update) = update else {
            self.status = Status::UpToDate;
            return;
        };
        let UpdateAvailable { release, .. } = &update;
        let version = release.version.clone();
        let service = self.service.as_ref();
        if !service.is_some_and(|service| service.can_install(release)) {
            self.status = Status::NotInstallable(version);
            return;
        }
        let is_skipped = settings.skipped_version.as_ref() == Some(&version);
        self.status = Status::Available(version);
        if (self.is_manual || !is_skipped) && matches!(self.stage, Stage::Idle) {
            self.in_window = false;
            self.stage = Stage::Offer(update);
        }
    }

    /// Looks for the results of downloading and installing.
    fn receive_work(&mut self) -> Option<Wish> {
        match &mut self.stage {
            Stage::Downloading {
                progress, messages, ..
            } => {
                while let Some(message) = take(messages) {
                    match message.unwrap_or(Message::Done(Err(stopped()))) {
                        Message::Progress(now) => *progress = now,
                        Message::Done(Ok(update)) => {
                            let since = None;
                            self.stage = Stage::Ready { update, since };
                            break;
                        }
                        Message::Done(Err(error)) => {
                            self.stage =
                                Stage::Failed(format!("The download has failed: {error}."));
                            break;
                        }
                    }
                }
            }
            Stage::Installing(result) => match take(result)?.unwrap_or(Err(stopped())) {
                Ok(()) => {
                    self.stage = Stage::Leaving;
                    return Some(Wish::Quit);
                }
                Err(error) => {
                    self.stage = Stage::Failed(format!("The update was not installed: {error}."));
                }
            },
            _ => {}
        }
        None
    }

    fn show_stage(
        &mut self,
        ui: &Ui,
        settings: &mut UpdateSettings,
        project: &ProjectStatus,
        time: f64,
    ) -> Option<Wish> {
        match &mut self.stage {
            Stage::Idle if self.in_window => {
                let status = self.status(settings);
                let is_busy = self.check.is_some();
                let answer = ask(ui, "Check for updates", &["Close"], |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if is_busy {
                            ui.add(Spinner::new());
                        }
                        ui.label(status);
                    });
                });
                if answer.is_some() {
                    self.in_window = false;
                }
            }
            Stage::Idle | Stage::Leaving => {}
            Stage::Offer(UpdateAvailable { current, release }) => {
                let answers = ["Update now", "Skip this version", "Remind me later"];
                match ask(ui, "Update available", &answers, |ui| {
                    show_offer(ui, current, release);
                })? {
                    Answer::Button(0) => {
                        let release = release.clone();
                        self.download(release);
                    }
                    Answer::Button(1) => {
                        settings.skipped_version = Some(release.version.clone());
                        self.stage = Stage::Idle;
                    }
                    _ => self.stage = Stage::Idle,
                }
            }
            Stage::Downloading {
                version, progress, ..
            } => {
                let answer = ask(ui, "Downloading the update", &["Cancel"], |ui| {
                    ui.label(format!("RustyStudio {version}"));
                    ui.add_space(6.0);
                    show_progress(ui, *progress);
                });
                // A click next to the window does not cancel anything.
                if answer == Some(Answer::Button(0)) {
                    self.stage = Stage::Idle;
                }
            }
            Stage::Ready { update, since } => {
                let since = *since.get_or_insert(time);
                let answer = ask_to_continue(ui, update, project);
                if time < since + REACTION_TIME {
                    return None;
                }
                match (answer?, project.dirty) {
                    (Answer::Button(0), true) => return Some(Wish::SaveAndInstall),
                    (Answer::Button(0), false) | (Answer::Button(1), true) => {
                        return Some(Wish::Install);
                    }
                    _ => self.stage = Stage::Idle,
                }
            }
            Stage::Installing(_) => {
                ask(ui, "Installing the update", &[], |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.add(Spinner::new());
                        ui.label("Windows asks whether RustyStudio may install the update.");
                    });
                });
            }
            Stage::Failed(error) => {
                let answer = ask(ui, "No update", &["OK"], |ui| {
                    ui.label(&*error);
                });
                if answer.is_some() {
                    self.stage = Stage::Idle;
                }
            }
        }
        None
    }

    fn download(&mut self, release: ReleaseInfo) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let version = release.version.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let (sender, messages) = channel();
        let is_cancelled = cancelled.clone();
        spawn(move || {
            // Nobody listens any more after cancelling.
            let mut report = |progress| {
                let _ = sender.send(Message::Progress(progress));
            };
            let result = service.download(&release, &mut report, &is_cancelled);
            let _ = sender.send(Message::Done(result));
        });
        self.stage = Stage::Downloading {
            version,
            progress: Progress::default(),
            messages,
            _cancel: CancelOnDrop(cancelled),
        };
    }
}

/// Ends the download as soon as nobody waits for it any more, which includes the end of the program. Its thread
/// deletes the file then.
struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Without a thread, the channel is closed, and [`take`] says so.
fn spawn(task: impl FnOnce() + Send + 'static) {
    let _ = thread::Builder::new().name("updates".into()).spawn(task);
}

/// Runs a task on a thread of its own. The result comes through the channel.
fn run<T: Send + 'static>(task: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (sender, receiver) = channel();
    spawn(move || {
        let _ = sender.send(task());
    });
    receiver
}

/// What a thread has reported, if anything. `Some(None)` if it has ended without that.
fn take<T>(receiver: &Receiver<T>) -> Option<Option<T>> {
    match receiver.try_recv() {
        Ok(value) => Some(Some(value)),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => Some(None),
    }
}

fn stopped() -> UpdateError {
    UpdateError::NotStarted("a part of RustyStudio has stopped unexpectedly".into())
}

fn show_offer(ui: &mut Ui, current: &str, release: &ReleaseInfo) {
    let ReleaseInfo {
        version,
        notes,
        html_url,
        ..
    } = release;
    ui.label(format!(
        "RustyStudio {version} is available. This is {current}."
    ));
    ui.add_space(8.0);
    for line in excerpt(notes) {
        ui.weak(line);
        ui.add_space(2.0);
    }
    // Encrypted, and nothing that could start a program.
    if html_url.starts_with("https://") {
        ui.add_space(4.0);
        ui.hyperlink_to("Everything that is new", html_url);
    }
}

fn show_progress(ui: &mut Ui, Progress { received, total }: Progress) {
    let megabytes = |bytes: u64| bytes as f64 / 1e6;
    let (part, text) = match total {
        Some(total) if total > 0 => (
            (received as f64 / total as f64) as f32,
            format!("{:.1} of {:.1} MB", megabytes(received), megabytes(total)),
        ),
        _ => (0.0, format!("{:.1} MB", megabytes(received))),
    };
    ui.add(ProgressBar::new(part).fill(colors().highlight));
    ui.add_space(4.0);
    ui.weak(text);
}

/// The last question before the program closes.
fn ask_to_continue(ui: &Ui, update: &Downloaded, project: &ProjectStatus) -> Option<Answer> {
    let version = &update.version;
    let answers: &[&str] = match project.dirty {
        true => &["Save first", "Discard and continue", "Cancel"],
        false => &["Continue", "Cancel"],
    };
    ask(ui, "Install the update?", answers, |ui| {
        ui.label(if update.verified {
            "The download is complete, and its checksum is that of the release."
        } else {
            "The download is complete. The release has no checksums, so it could not be verified."
        });
        ui.add_space(6.0);
        ui.label(format!(
            "RustyStudio will close and install version {version}. Unsaved changes will be lost. Continue?"
        ));
        if project.dirty {
            ui.add_space(6.0);
            let name = project.name();
            let text = format!("{name} has changes that have not been saved.");
            ui.colored_label(colors().error_text, text);
        }
        ui.add_space(6.0);
        ui.weak(
            "Windows asks for the permission of an administrator. RustyStudio starts again afterwards.",
        );
    })
}

/// The first lines of the description of a release, without the marks of Markdown.
fn excerpt(notes: &str) -> Vec<String> {
    let lines = notes.lines().map(str::trim).filter(|line| !line.is_empty());
    let plain = lines.map(|line| {
        let line = line.trim_start_matches('#').trim_start();
        let item = line.strip_prefix("- ").or(line.strip_prefix("* "));
        let text = item.unwrap_or(line).replace("**", "").replace('`', "");
        let mark = if item.is_some() { "• " } else { "" };
        let mut short: String = text.chars().take(NOTE_LENGTH).collect();
        if short.len() < text.len() {
            short.push('…');
        }
        format!("{mark}{short}")
    });
    plain.take(NOTE_LINES).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_beginning_of_the_notes_is_shown() {
        let notes = "Several effects.\n\n### New\r\n\n- **Chains** of `8`\n* More\n\nfive\nsix";
        let expected = ["Several effects.", "New", "• Chains of 8", "• More", "five"];
        assert_eq!(excerpt(notes), expected);
        assert!(excerpt("\n \n").is_empty());
        let long = excerpt(&"ü".repeat(NOTE_LENGTH + 1)).remove(0);
        assert_eq!(long.chars().count(), NOTE_LENGTH + 1);
        assert!(long.ends_with('…'));
        assert_eq!(excerpt(&"ü".repeat(NOTE_LENGTH)), ["ü".repeat(NOTE_LENGTH)]);
    }

    #[test]
    fn a_thread_that_fails_is_noticed() {
        let receiver = run(|| 5);
        let wait = |receiver: &Receiver<i32>| loop {
            if let Some(value) = take(receiver) {
                return value;
            }
        };
        assert_eq!(wait(&receiver), Some(5));
        assert_eq!(wait(&receiver), None);
    }
}
