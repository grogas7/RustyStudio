//! The page to begin with: the recent projects, and the settings of the audio device. The colour scheme is in
//! [`scheme_tests`](super::scheme_tests).

use std::fs;

use super::project_tests::{TestFolder, open};
use super::*;

impl Window {
    /// Waits until the program has looked for the files of all recent projects.
    pub(super) fn look_for_files(&mut self) {
        self.app.recent.refresh();
        self.frame(Vec::new());
        while self.app.recent.is_checking() {
            std::thread::sleep(Duration::from_millis(1));
            self.frame(Vec::new());
        }
        self.frame(Vec::new());
    }

    /// A window with these recent projects that shows the welcome page.
    fn welcome(recent: &[&Path]) -> Self {
        let mut window = Self::new();
        let recent = recent.iter().map(|path| path.to_path_buf());
        window.app.view.settings.recent_projects = recent.collect();
        window.click("Welcome");
        window.look_for_files();
        window
    }
}

const OPENED: AudioEvent = AudioEvent::ProjectOpened {
    warnings: Vec::new(),
};

#[test]
fn the_welcome_page_has_everything_to_begin_with() {
    let mut window = Window::welcome(&[]);
    for text in [
        "RustyStudio",
        concat!("Version ", env!("CARGO_PKG_VERSION")),
        "Open now: Untitled",
        "Projects appear here once they have been saved or opened.",
        "No audio device",
    ] {
        assert!(window.shows(text), "{text}");
    }
    window.click("New Project");
    assert_eq!(window.sent_commands(), [AudioCommand::NewProject]);
    // A new project is there to work on.
    window.tell(OPENED);
    assert!(window.shows("Track 1") && window.app.shell.tab == Tab::Edit);
    window.click("Welcome");
    window.click("Open Project…");
    assert_eq!(window.dialog.take(), Some(Dialog::OpenProject));
    window.sent_commands();
    window.click("Open Edit");
    assert!(window.app.shell.tab == Tab::Edit && window.sent_commands().is_empty());
}

#[test]
fn recent_projects_open_with_a_click() {
    let folder = TestFolder::new("welcome-open");
    let (first, second) = (folder.project("first"), folder.project("second"));
    let mut window = Window::welcome(&[&first, &second]);
    assert!(window.find("first").y < window.find("second").y);
    assert!(window.shows(&first.display().to_string()));
    assert_eq!(window.places("less than a minute ago").len(), 2);
    assert!(!window.shows("Missing"));
    window.click("second");
    assert_eq!(window.sent_commands(), [open(&second)]);
    window.is_open(Some(&second), false);
    window.tell(OPENED);
    assert_eq!(window.app.shell.tab, Tab::Edit);
    // It is the latest one now.
    window.click("Welcome");
    assert!(window.find("second").y < window.find("first").y);
    assert!(window.shows("Open now: second"));

    // Unsaved changes are not lost.
    window.is_open(Some(&second), true);
    window.sent_commands();
    window.click("first");
    assert!(window.sent_commands().is_empty() && window.shows("Save changes?"));
    window.click("Cancel");
    assert!(window.sent_commands().is_empty());
    window.double_click("first");
    window.click("Discard");
    assert_eq!(window.sent_commands(), [open(&first)]);
}

#[test]
fn missing_projects_stay_until_the_user_removes_them() {
    let folder = TestFolder::new("welcome-missing");
    let (here, gone) = (folder.project("here"), folder.project("gone"));
    let mut window = Window::welcome(&[&gone, &here]);
    fs::remove_file(&gone).unwrap();
    window.look_for_files();
    assert_eq!(window.places("Missing").len(), 1);
    assert!((window.find("Missing").y - window.find("gone").y).abs() < 5.0);

    // Opening it only tells why that does not work, even with unsaved changes.
    window.is_open(Some(&here), true);
    window.click("gone");
    assert!(window.sent_commands().is_empty() && !window.shows("Save changes?"));
    let error = window.app.view.error.clone().unwrap();
    assert!(error.contains("gone is missing"), "{error}");
    window.click("File");
    window.click("Recent Projects");
    assert!(window.shows("gone (missing)"));
    window.key(Modifiers::NONE, Key::Escape);
    window.key(Modifiers::NONE, Key::Escape);

    // It comes back with its drive.
    fs::write(&gone, "").unwrap();
    window.look_for_files();
    assert!(!window.shows("Missing"));
    fs::remove_file(&gone).unwrap();
    window.look_for_files();
    let recent = |window: &Window| window.app.view.settings.recent_projects.clone();
    assert_eq!(recent(&window), [gone.clone(), here.clone()]);

    // By the cross in its row, or by the menu.
    let row = window.find("gone");
    let crosses = window.places("×");
    let cross = crosses
        .iter()
        .find(|cross| (cross.y - row.y).abs() < 15.0)
        .unwrap();
    window.click_at(*cross);
    assert_eq!(recent(&window), std::slice::from_ref(&here));
    assert!(!window.shows("gone") && window.sent_commands().is_empty());
    window.click_with(PointerButton::Secondary, window.find("here"));
    window.click("Remove from List");
    assert!(recent(&window).is_empty() && here.is_file());
    assert!(window.shows("Projects appear here once they have been saved or opened."));
}

/// Whatever is changed on one of the pages is the same on the other one, because there is only one panel.
#[test]
fn the_audio_settings_are_the_same_as_in_the_settings() {
    let mut window = Window::new();
    window.tell(input_tests::driver(48_000, 2));
    window.runs_at(48_000, 256);
    let panel = |window: &mut Window, tab: &str| {
        window.click(tab);
        if tab == "Settings" {
            window.click("Audio Devices");
        }
        let heading = window.find("Backend").y;
        let mut texts: Vec<String> = window
            .texts
            .iter()
            .filter(|(_, rect)| rect.top() > heading - 10.0 && rect.left() > 192.0)
            .map(|(text, _)| text.clone())
            .collect();
        texts.sort();
        texts
    };
    let settings = panel(&mut window, "Settings");
    let welcome = panel(&mut window, "Welcome");
    for text in [
        "Output device",
        "256 frames (5.3 ms)",
        "48000 Hz",
        "ASIO4ALL v2, the same driver as the output",
        "Input latency compensation",
    ] {
        assert!(welcome.iter().any(|shown| shown == text), "{text}");
    }
    let missing = settings.iter().filter(|text| !welcome.contains(text));
    assert_eq!(missing.count(), 0, "{settings:?} {welcome:?}");

    // The engine gets what is chosen here, and both pages show what it answers.
    window.click("48000 Hz");
    window.click("96000 Hz");
    assert_eq!(
        window.sent_commands(),
        [AudioCommand::SetSampleRate(96_000)]
    );
    window.tell(input_tests::driver(96_000, 2));
    window.runs_at(96_000, 256);
    assert_eq!(window.app.view.settings.sample_rate, Some(96_000));
    window.click("256 frames (2.7 ms)");
    window.click("512 frames (5.3 ms)");
    assert_eq!(window.sent_commands(), [AudioCommand::SetBufferSize(512)]);
    window.runs_at(96_000, 512);
    for tab in ["Settings", "Welcome"] {
        let texts = panel(&mut window, tab);
        for text in ["96000 Hz", "512 frames (5.3 ms)"] {
            assert!(texts.iter().any(|shown| shown == text), "{tab}: {text}");
        }
    }
    window.click("Auto");
    window.click("Manual");
    let preferences = window.app.view.settings.preferences();
    assert_eq!(
        window.sent_commands().pop(),
        Some(AudioCommand::SetPreferences(preferences))
    );
    assert!(panel(&mut window, "Settings").contains(&"Manual".to_owned()));
}

/// Such as the smallest one that the program allows, if everything is shown larger.
#[test]
fn everything_fits_into_a_small_window() {
    let folder = TestFolder::new("welcome-small");
    let project = folder.project("song");
    let mut window = Window::welcome(&[&project]);
    window.open_device();
    let beside = window.find("Backend").x;
    assert!((window.find("song").y - window.find("Backend").y).abs() < 60.0);
    window.size = vec2(768.0, 1000.0);
    window.frame(Vec::new());
    window.frame(Vec::new());
    assert!(window.find("Backend").x < beside);
    assert!(window.find("Backend").y > window.find("song").y + 30.0);
    for text in ["Open Edit", "New Project", "Open Project…", "Input level"] {
        assert!(window.find(text).x < 768.0, "{text}");
    }
}
