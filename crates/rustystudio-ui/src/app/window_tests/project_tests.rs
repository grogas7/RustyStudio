//! The File menu, the questions about unsaved changes, and what is remembered.

use std::fs;

use rustystudio_core::message::Preferences;
use rustystudio_core::recovery::{Recoverable, RecoveryEntry};

use super::*;

/// A new empty folder that is deleted in the end.
pub(super) struct TestFolder(PathBuf);

impl TestFolder {
    pub fn new(name: &str) -> Self {
        let name = format!("rustystudio-window-{}-{name}", std::process::id());
        let path = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    /// An empty file, which is enough to be on the list of recent projects.
    pub fn project(&self, name: &str) -> PathBuf {
        let path = self.0.join(format!("{name}.rustudio"));
        fs::write(&path, "").unwrap();
        path
    }

    pub fn folders(&self) -> AppFolders {
        AppFolders {
            config: self.0.join("config"),
            data: self.0.join("data"),
        }
    }
}

impl Drop for TestFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Window {
    pub(super) fn tell(&mut self, event: AudioEvent) {
        self.events.send(event).unwrap();
        self.frame(Vec::new());
        self.frame(Vec::new());
    }

    /// Reports like the control thread that a project was opened or saved.
    pub(super) fn is_open(&mut self, path: Option<&Path>, dirty: bool) {
        self.tell(AudioEvent::ProjectChanged(ProjectStatus {
            path: path.map(Path::to_owned),
            dirty,
        }));
    }

    /// Edits something.
    fn change(&mut self) {
        self.key(Modifiers::NONE, Key::T);
        assert_eq!(self.carry_out(), [AudioCommand::AddTrack]);
    }
}

pub(super) fn open(path: &Path) -> AudioCommand {
    AudioCommand::OpenProject {
        path: path.to_owned(),
    }
}

fn save(path: &Path) -> AudioCommand {
    AudioCommand::SaveProject {
        path: path.to_owned(),
    }
}

const QUESTION: &str = "Save changes?";

#[test]
fn the_title_tells_about_the_project() {
    let folder = TestFolder::new("title");
    let path = folder.project("My song");
    let mut window = Window::new();
    assert_eq!(window.title, "RustyStudio — Untitled");
    // The star does not wait for the control thread.
    window.key(Modifiers::NONE, Key::T);
    assert_eq!(window.title, "RustyStudio — Untitled*");
    // Which has the last word.
    window.is_open(None, false);
    assert_eq!(window.title, "RustyStudio — Untitled");
    window.carry_out();

    window.change();
    // Without a file, saving asks for one.
    window.menu("File", "Save");
    assert_eq!(window.dialog.take(), Some(Dialog::SaveProject));
    window
        .app
        .file_chosen(Dialog::SaveProject, Some(path.clone()));
    window.frame(Vec::new());
    assert_eq!(window.sent_commands(), [save(&path)]);
    window.is_open(Some(&path), false);
    window.tell(AudioEvent::ProjectSaved);
    assert_eq!(window.title, "RustyStudio — My song");

    // From now on, it does not. The key and the left panel do the same.
    window.change();
    assert_eq!(window.title, "RustyStudio — My song*");
    window.key(CTRL, Key::S);
    window.click("Save Edit");
    assert_eq!(window.sent_commands(), [save(&path), save(&path)]);
    assert_eq!(window.dialog, None);
    let ctrl_shift = Modifiers {
        shift: true,
        ..CTRL
    };
    window.key(ctrl_shift, Key::S);
    assert_eq!(window.dialog.take(), Some(Dialog::SaveProject));
    window.menu("File", "Save As…");
    assert_eq!(window.dialog.take(), Some(Dialog::SaveProject));
    // The user has changed their mind.
    window.app.file_chosen(Dialog::SaveProject, None);
    window.frame(Vec::new());
    assert!(window.sent_commands().is_empty());
}

#[test]
fn without_changes_there_are_no_questions() {
    let mut window = Window::new();
    window.menu("File", "New");
    assert_eq!(window.sent_commands(), [AudioCommand::NewProject]);
    assert!(window.shows("Loading project…"));
    window.tell(AudioEvent::ProjectOpened { warnings: vec![] });
    assert!(!window.shows("Loading project…"));
    window.key(CTRL, Key::N);
    assert_eq!(
        window.sent_commands().last(),
        Some(&AudioCommand::NewProject)
    );
}

#[test]
fn unsaved_changes_are_not_lost_without_asking() {
    let folder = TestFolder::new("question");
    let path = folder.project("song");
    let mut window = Window::new();
    window.is_open(Some(&path), false);
    window.change();
    window.key(CTRL, Key::N);
    assert!(window.shows(QUESTION) && window.sent_commands().is_empty());
    // The keys of the edit are off in the meantime.
    window.key(Modifiers::NONE, Key::T);
    window.key(CTRL, Key::A);
    window.key(Modifiers::NONE, Key::Delete);
    window.key(CTRL, Key::S);
    assert!(window.sent_commands().is_empty() && window.shows(QUESTION));
    window.click("Cancel");
    assert!(!window.shows(QUESTION) && window.sent_commands().is_empty());
    window.key(CTRL, Key::N);
    window.key(Modifiers::NONE, Key::Escape);
    assert!(!window.shows(QUESTION) && window.sent_commands().is_empty());

    window.menu("File", "New");
    window.click("Discard");
    assert_eq!(window.sent_commands(), [AudioCommand::NewProject]);
    window.tell(AudioEvent::ProjectFailed("no".into()));

    // After saving, it goes on where it was.
    window.key(CTRL, Key::N);
    window.click("Save");
    assert_eq!(window.sent_commands(), [save(&path)]);
    window.is_open(Some(&path), false);
    window.tell(AudioEvent::ProjectSaved);
    assert_eq!(window.sent_commands(), [AudioCommand::NewProject]);
}

#[test]
fn projects_can_be_saved_while_typing() {
    let path = PathBuf::from("song.rustudio");
    let mut window = Window::new();
    window.is_open(Some(&path), false);
    window.scan();
    let field = window.places("Search")[1];
    window.click_at(field);
    // This one is for the text.
    window.key(CTRL, Key::A);
    window.key(CTRL, Key::S);
    assert_eq!(window.sent_commands(), [save(&path)]);
    assert!(!window.app.timeline.editor.is_selected(1));
}

#[test]
fn a_failed_save_keeps_the_project() {
    let folder = TestFolder::new("failed");
    let path = folder.project("song");
    let mut window = Window::new();
    window.is_open(Some(&path), false);
    window.change();
    window.key(CTRL, Key::Q);
    window.click("Save");
    assert_eq!(window.sent_commands(), [save(&path)]);
    window.tell(AudioEvent::ProjectFailed("the disk is full".into()));
    assert!(window.shows("the disk is full"));
    assert!(!window.closing);
    assert_eq!(window.sent_commands(), []);
    // It does not come back to that later.
    window.tell(AudioEvent::ProjectSaved);
    assert!(!window.closing && window.sent_commands().is_empty());
}

#[test]
fn quitting_asks_in_the_same_way() {
    let close: [fn(&mut Window); 3] = [
        |window| window.key(CTRL, Key::Q),
        |window| window.menu("File", "Quit"),
        |window| {
            window.close = true;
            window.frame(Vec::new());
            window.frame(Vec::new());
        },
    ];
    for close in close {
        // Tells the control thread that this is no crash.
        let mut window = Window::new();
        close(&mut window);
        assert!(window.closing);
        assert_eq!(window.sent_commands(), [AudioCommand::CloseProject]);

        let mut window = Window::new();
        window.change();
        close(&mut window);
        assert!(!window.closing, "{:?}", window.app.projects.status);
        assert!(window.shows(QUESTION));
        window.click("Cancel");
        assert!(!window.closing && window.sent_commands().is_empty());
        close(&mut window);
        window.click("Discard");
        assert!(window.closing);
        assert_eq!(window.sent_commands(), [AudioCommand::CloseProject]);

        // Saving takes a name first here.
        let mut window = Window::new();
        window.change();
        close(&mut window);
        window.click("Save");
        assert_eq!(window.dialog.take(), Some(Dialog::SaveProject));
        assert!(!window.closing);
        let path = PathBuf::from("song.rustudio");
        window
            .app
            .file_chosen(Dialog::SaveProject, Some(path.clone()));
        window.frame(Vec::new());
        assert_eq!(window.sent_commands(), [save(&path)]);
        window.tell(AudioEvent::ProjectSaved);
        assert!(window.closing);
        assert_eq!(window.sent_commands(), [AudioCommand::CloseProject]);
    }
}

#[test]
fn a_recording_counts_as_a_change() {
    let mut window = Window::new();
    window.telemetry.write(Telemetry {
        sample_rate: 48_000,
        playing: true,
        recording: true,
        ..Telemetry::default()
    });
    window.frame(Vec::new());
    window.key(CTRL, Key::N);
    // It ends, so that it can be saved.
    assert_eq!(window.sent_commands(), [AudioCommand::StopRecord]);
    assert!(window.shows(QUESTION));
}

#[test]
fn another_project_starts_afresh() {
    let folder = TestFolder::new("afresh");
    let path = folder.project("song");
    let mut window = Window::new();
    window.click("clip1.wav");
    window.key(CTRL, Key::C);
    window.click("Track 3");
    window.app.timeline.follow = false;
    window.key(Modifiers::NONE, Key::Plus);
    window.app.view.error = Some("something from before".into());
    let descriptor = window.scan().remove(0);
    window.sent_commands();
    window.tell(AudioEvent::PluginLoaded {
        place: StripId::Track(1).into(),
        descriptor,
        params: Vec::new(),
        editor: EditorState::Closed,
        latency: Some(7),
    });
    window.menu("File", "Open…");
    assert_eq!(window.dialog.take(), Some(Dialog::OpenProject));
    window
        .app
        .file_chosen(Dialog::OpenProject, Some(path.clone()));
    window.frame(Vec::new());
    assert_eq!(window.sent_commands(), [open(&path)]);

    // All of it arrives at once. The clip is new, but has not been imported.
    let music = window.app.browser.audio_folder().map(Path::to_owned);
    window.arrangement.clips.remove(1);
    window.arrangement.clips[0].source_path = folder.0.join("kick.wav");
    window
        .events
        .send(AudioEvent::ProjectOpened { warnings: vec![] })
        .unwrap();
    window.history = UndoStack::default();
    window.report();
    window.is_open(Some(&path), false);
    assert_eq!(window.title, "RustyStudio — song");
    assert!(window.shows("kick.wav") && !window.shows("something from before"));
    let app = &window.app;
    assert!(!app.timeline.editor.has_selection(&app.view.arrangement));
    assert_eq!(app.selected_track, Some(1));
    assert!(app.view.loaded_plugins.is_empty() && !app.timeline.follow);
    assert_eq!(app.browser.audio_folder().map(Path::to_owned), music);
    // The selected track is reported again, and the clipboard is still there.
    let strip = StripId::Track(1);
    assert_eq!(
        window.sent_commands(),
        [AudioCommand::SelectPlugin {
            place: StripId::into(strip),
        }]
    );
    window.key(CTRL, Key::V);
    let pasted = window.sent_commands();
    assert!(matches!(
        &pasted[..],
        [AudioCommand::Edit(EditCommand::PasteClips { .. })]
    ));
}

#[test]
fn warnings_are_shown_until_they_are_read() {
    let mut window = Window::new();
    // The project may have been opened together with the program.
    window.tell(AudioEvent::Error("Not using ASIO".into()));
    let warnings = vec!["The clip a.wav is silent".into(), "Amp is missing".into()];
    window.tell(AudioEvent::ProjectOpened { warnings });
    assert!(window.shows("• The clip a.wav is silent.") && window.shows("• Amp is missing."));
    window.click("OK");
    assert!(!window.shows("• Amp is missing.") && window.shows("Not using ASIO"));
}

#[test]
fn recent_projects_are_on_the_page_and_in_the_menu() {
    let folder = TestFolder::new("recent");
    let (first, second) = (folder.project("first"), folder.project("second"));
    let mut window = Window::new();
    window.click("Projects");
    assert!(window.shows("Open now: Untitled") && window.shows("No file yet"));
    window.is_open(Some(&first), false);
    window.is_open(Some(&second), false);
    assert!(window.shows("Open now: second"));
    // Above each other, the latest first, with their paths.
    assert!(window.find("second").y < window.find("first").y);
    assert!(window.shows(&first.display().to_string()));
    window.click("first");
    assert_eq!(window.sent_commands(), [open(&first)]);
    window.tell(AudioEvent::ProjectOpened { warnings: vec![] });
    assert_eq!(window.app.shell.tab, Tab::Edit);

    window.click("Projects");
    window.click("New Project");
    assert_eq!(
        window.sent_commands().last(),
        Some(&AudioCommand::NewProject)
    );
    window.tell(AudioEvent::ProjectOpened { warnings: vec![] });
    window.sent_commands();
    window.click("Projects");
    window.click("Open Project…");
    assert_eq!(window.dialog.take(), Some(Dialog::OpenProject));

    window.click("File");
    window.click("Recent Projects");
    window.click_at(*window.places("first").first().unwrap());
    assert_eq!(window.sent_commands(), [open(&first)]);
    window.tell(AudioEvent::ProjectOpened { warnings: vec![] });

    // One that is gone is marked, but stays until the user removes it.
    fs::remove_file(&first).unwrap();
    window.click("Projects");
    window.look_for_files();
    assert!(window.shows("first") && window.shows("second"));
    assert_eq!(window.places("Missing").len(), 1);
    fs::remove_file(&second).unwrap();
    window.tell(AudioEvent::ProjectFailed("not found".into()));
    window.look_for_files();
    assert_eq!(window.places("Missing").len(), 2);
    assert_eq!(window.app.view.settings.recent_projects.len(), 2);
}

#[test]
fn autosaved_copies_are_offered_one_by_one() {
    let saved_at = rustystudio_core::files::unix_time() - 150;
    let entry = |name: Option<&str>| RecoveryEntry {
        project_path: name.map(|name| format!("{name}.rustudio").into()),
        autosave_file: "a.rustudio".into(),
        saved_at,
    };
    let found = |name, problem: Option<&str>| Recoverable {
        entry: entry(name),
        problem: problem.map(str::to_owned),
    };
    let mut window = Window::new();
    window.tell(AudioEvent::RecoveryFound(vec![
        found(Some("broken"), Some("the project is damaged")),
        found(None, None),
        found(Some("song"), None),
    ]));
    let broken = "The autosaved copy of 'broken' from 2 minutes ago cannot be opened: the project \
                  is damaged";
    assert!(window.shows(broken));
    window.click("Discard");
    let discard = |name| AudioCommand::DiscardRecovery { entry: entry(name) };
    assert_eq!(window.sent_commands(), [discard(Some("broken"))]);
    assert!(window.shows("Recover autosaved project 'Untitled' from 2 minutes ago?"));
    // It cannot be overlooked.
    window.key(Modifiers::NONE, Key::Escape);
    window.click("Discard");
    assert_eq!(window.sent_commands(), [discard(None)]);
    assert!(window.shows("Recover autosaved project 'song' from 2 minutes ago?"));
    window.click("Recover");
    let entry = entry(Some("song"));
    assert_eq!(
        window.sent_commands(),
        [AudioCommand::RecoverProject { entry }]
    );
    assert!(window.shows("Loading project…"));
    // Closing the window now must not cost the user the copy, which nobody has seen yet.
    window.close = true;
    window.frame(Vec::new());
    assert!(window.closing && window.sent_commands().is_empty());
}

/// Settings go into the file when they change, and a window that opens later has them.
#[test]
fn settings_survive_a_restart() {
    let folder = TestFolder::new("settings");
    let project = folder.project("song");
    let file = folder.folders().settings_file();
    let start = || {
        let mut window = Window::new();
        let (settings, problem) = Settings::load(&file);
        assert_eq!(problem, None);
        let (commands, receiver) = rustystudio_core::message::command_channel();
        let (events, event_receiver) = rustystudio_core::message::event_channel();
        let (writer, reader) = rustystudio_core::message::telemetry_channel();
        let folders = Some(folder.folders());
        window.app = RustyStudioApp::new(commands, event_receiver, reader, settings, folders);
        (window.commands, window.events, window.telemetry) = (receiver, events, writer);
        window.report();
        window.playing(false);
        window.frame(Vec::new());
        window.frame(Vec::new());
        window.sent_commands();
        window
    };
    let mut window = start();
    // Nothing is written without a reason.
    assert!(!file.exists());
    window.is_open(Some(&project), false);
    window.click("Settings");
    window.click("Show waveforms");
    window.click("Waveform Dark");
    window.click("Midnight Blue");
    window.click("General");
    window.click("Snap to the grid");
    window.click("Follow the playhead");
    window.click("2 minutes");
    window.click("30 seconds");
    let preferences = window.app.view.settings.preferences();
    assert_eq!(
        (preferences.snap.enabled, preferences.autosave_seconds),
        (false, 30)
    );
    // The control thread learns about every change.
    let last = window.sent_commands().pop();
    assert_eq!(last, Some(AudioCommand::SetPreferences(preferences)));
    assert_ne!(preferences, Preferences::default());

    // The device counts once it works, and only if the user has chosen it.
    let opened = |buffer_size| AudioEvent::DeviceOpened {
        backend: BackendKind::Wasapi,
        info: DeviceInfo {
            name: "Speakers".into(),
            sample_rate: 48_000,
            channels: 2,
            buffer_size,
            backend_name: "WASAPI".into(),
            ..DeviceInfo::default()
        },
        output: None,
    };
    window.tell(opened(256));
    assert_eq!(window.app.view.settings.buffer_frames, None);
    window.app.send(vec![
        AudioCommand::SetBufferSize(512),
        AudioCommand::SetMidiInputPort {
            port: Some("Keyboard".into()),
        },
    ]);
    window.tell(opened(512));

    let window = start();
    let settings = &window.app.view.settings;
    assert!(!settings.show_waveforms && !settings.snap.enabled);
    assert!(!window.app.timeline.follow);
    assert_eq!(settings.color_scheme, ColorScheme::MidnightBlue);
    assert_eq!(settings.recent_projects, [project]);
    assert_eq!(settings.buffer_frames, Some(512));
    assert_eq!(
        settings.audio_backend.as_deref(),
        Some(BackendKind::Wasapi.label())
    );
    assert_eq!(settings.midi_input.as_deref(), Some("Keyboard"));
}

#[test]
fn the_output_can_be_chosen_and_is_remembered() {
    const SPEAKERS: &str = "Speakers (Realtek(R) Audio)";
    const HEADPHONES: &str = "Headphones (HD USB Audio Device)";
    let folder = TestFolder::new("output");
    let mut window = Window::new();
    window.app.folders = Some(folder.folders());
    let opened = |name: &str, output: Option<&str>| AudioEvent::DeviceOpened {
        backend: BackendKind::Wasapi,
        info: DeviceInfo {
            name: name.into(),
            sample_rate: 48_000,
            channels: 2,
            buffer_size: 480,
            backend_name: "WASAPI".into(),
            ..DeviceInfo::default()
        },
        output: output.map(str::to_owned),
    };
    let outputs = [SPEAKERS, HEADPHONES].map(str::to_owned).to_vec();
    window.tell(opened(SPEAKERS, None));
    window.tell(AudioEvent::OutputDevicesListed(outputs));
    let saved = || {
        Settings::load(&folder.folders().settings_file())
            .0
            .output_device
    };

    // The settings have the same fields as the window that opens at the top right.
    let default = format!("System default: {SPEAKERS}");
    window.click("Settings");
    window.click("Audio Devices");
    assert!(window.shows("Output device") && window.shows(&default));
    window.click("Edit 1");
    window.menu("View", "Show Device Settings");
    window.click(&default);
    // Looks for what is there now.
    assert_eq!(window.carry_out(), [AudioCommand::ListOutputDevices]);
    window.click(HEADPHONES);
    let choose = |name: Option<&str>| AudioCommand::SetOutputDevice {
        name: name.map(str::to_owned),
    };
    assert_eq!(window.carry_out(), [choose(Some(HEADPHONES))]);
    assert_eq!(saved(), None);
    window.tell(opened(HEADPHONES, Some(HEADPHONES)));
    assert!(window.shows(HEADPHONES) && !window.shows(&default));
    assert_eq!(saved().as_deref(), Some(HEADPHONES));

    // At the next start it is missing, which does not mean that the user wants another one. Not
    // even with another buffer size.
    window.tell(opened(SPEAKERS, None));
    window.app.send(vec![AudioCommand::SetBufferSize(256)]);
    window.tell(opened(SPEAKERS, None));
    assert_eq!(saved().as_deref(), Some(HEADPHONES));
    window.click(&default);
    window.click("System default");
    window.tell(opened(SPEAKERS, None));
    assert_eq!(saved(), None);
}

#[test]
fn the_settings_show_where_files_are() {
    let folder = TestFolder::new("locations");
    let project = folder.project("song");
    let mut window = Window::new();
    window.app.folders = Some(folder.folders());
    window.click("Settings");
    window.click("File Locations");
    assert!(window.shows("None"));
    window.is_open(Some(&project), false);
    assert!(!window.shows("None"));
    for path in [
        folder.0.clone(),
        folder.0.join("config"),
        folder.0.join("data").join("recovery"),
    ] {
        assert!(window.shows(&path.display().to_string()), "{path:?}");
    }
}

/// A clip whose file is gone is outlined in red and has no waveform.
#[test]
fn missing_clips_stand_out() {
    let mut window = Window::new();
    let strokes = |window: &Window| {
        let red = colors().red;
        window
            .strokes
            .iter()
            .filter(|(color, _)| *color == red)
            .count()
    };
    assert_eq!(strokes(&window), 0);
    window.arrangement.clips[0].missing = true;
    window.report();
    window.frame(Vec::new());
    assert_eq!(strokes(&window), 1);
    assert!(window.shows("clip1.wav"));
}
