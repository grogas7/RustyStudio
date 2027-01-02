//! New versions of the program: when they are offered, and the way to install them. Nothing is installed.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use rustystudio_core::files::unix_time;
use rustystudio_core::updater::{
    AssetInfo, CURRENT_VERSION, Downloaded, GitHubUpdates, Progress, ReleaseInfo, UpdateAvailable,
    UpdateError, Updater,
};

use super::project_tests::TestFolder;
use super::*;

const OFFER: &str = "Update available";
const DOWNLOADING: &str = "Downloading the update";
const QUESTION: &str = "Install the update?";

/// Stands in for GitHub, the downloads and Windows.
struct Service {
    check: Mutex<Result<Option<UpdateAvailable>, UpdateError>>,
    checks: AtomicUsize,
    verified: bool,
    /// The download goes on until this is set.
    downloaded: AtomicBool,
    install: Result<(), UpdateError>,
    installed: Mutex<Vec<String>>,
}

impl Service {
    fn new(check: Result<Option<UpdateAvailable>, UpdateError>) -> Self {
        Self {
            check: Mutex::new(check),
            checks: AtomicUsize::new(0),
            verified: true,
            downloaded: AtomicBool::new(true),
            install: Ok(()),
            installed: Mutex::default(),
        }
    }

    fn checks(&self) -> usize {
        self.checks.load(Ordering::SeqCst)
    }
}

impl UpdateService for Service {
    fn check(&self) -> Result<Option<UpdateAvailable>, UpdateError> {
        self.checks.fetch_add(1, Ordering::SeqCst);
        self.check.lock().unwrap().clone()
    }

    fn download(
        &self,
        release: &ReleaseInfo,
        progress: &mut dyn FnMut(Progress),
        cancelled: &AtomicBool,
    ) -> Result<Downloaded, UpdateError> {
        progress(Progress {
            received: 1_500_000,
            total: Some(7_000_000),
        });
        while !self.downloaded.load(Ordering::SeqCst) {
            if cancelled.load(Ordering::SeqCst) {
                return Err(UpdateError::Cancelled);
            }
            thread::sleep(Duration::from_millis(1));
        }
        Ok(Downloaded {
            path: "a.msi".into(),
            version: release.version.clone(),
            sha256: String::new(),
            verified: self.verified,
        })
    }

    fn install(&self, update: &Downloaded) -> Result<(), UpdateError> {
        self.installed.lock().unwrap().push(update.version.clone());
        self.install.clone()
    }
}

/// Version 99, which nobody has yet.
fn available() -> UpdateAvailable {
    UpdateAvailable {
        current: CURRENT_VERSION.into(),
        release: ReleaseInfo {
            version: "99.0.0".into(),
            tag_name: "v99.0.0".into(),
            html_url: "https://github.com/grogas7/RustyStudio/releases/tag/v99.0.0".into(),
            notes: "### New\n\n- **Everything**".into(),
            published_at: String::new(),
            msi_asset: Some(AssetInfo {
                name: "RustyStudio-99.0.0-windows-x64.msi".into(),
                browser_download_url: String::new(),
                size: None,
            }),
            sums_asset: None,
        },
    }
}

impl Window {
    fn updates(&self) -> &crate::settings::UpdateSettings {
        &self.app.view.settings.updates
    }

    fn enable(&mut self, service: Service) -> Arc<Service> {
        let service = Arc::new(service);
        self.app.enable_updates(service.clone(), false);
        self.frame(Vec::new());
        service
    }

    /// Waits for another thread, while the time in the window stands still.
    #[track_caller]
    fn wait(&mut self, what: &str, is_done: impl Fn(&Self) -> bool) {
        for _ in 0..10_000 {
            self.time -= 1.0 / 60.0;
            self.frame(Vec::new());
            if is_done(self) {
                self.frame(Vec::new());
                return;
            }
            thread::sleep(Duration::from_millis(1));
        }
        let texts: Vec<&str> = self.texts.iter().map(|(text, _)| &**text).collect();
        panic!("{what} takes too long: {texts:?}");
    }

    #[track_caller]
    fn wait_for(&mut self, text: &str) {
        self.wait(text, |window| window.shows(text));
    }

    /// Lets some seconds pass, and shows what comes up then.
    fn pass(&mut self, seconds: f64) {
        self.time += seconds;
        for _ in 0..3 {
            self.frame(Vec::new());
        }
    }

    /// Starts the program with a new version that can be installed, and downloads that.
    fn downloaded(&mut self, service: Service) -> Arc<Service> {
        let service = self.enable(service);
        self.pass(4.0);
        self.wait_for(OFFER);
        self.click("Update now");
        self.wait_for(QUESTION);
        self.pass(1.0);
        service
    }

    pub(super) fn shows_part(&self, part: &str) -> bool {
        self.texts.iter().any(|(text, _)| text.contains(part))
    }

    fn open_general_settings(&mut self) {
        self.click("Settings");
        self.click("General");
    }
}

#[test]
fn a_new_version_is_offered_after_the_first_seconds() {
    let mut window = Window::new();
    // Music plays, and goes on.
    window.playing(true);
    let service = window.enable(Service::new(Ok(Some(available()))));
    let before = unix_time();
    window.wait("the check", |window| window.updates().last_check.is_some());
    assert!(window.updates().last_check.unwrap() >= before);
    assert_eq!(
        window.updates().last_seen_version.as_deref(),
        Some("99.0.0")
    );
    assert!(!window.shows(OFFER));
    window.pass(4.0);
    assert!(window.shows(OFFER));
    let text = format!("RustyStudio 99.0.0 is available. This is {CURRENT_VERSION}.");
    assert!(window.shows(&text) && window.shows("• Everything"));

    window.click("Remind me later");
    window.pass(100.0);
    assert!(!window.shows(OFFER));
    assert_eq!(window.updates().skipped_version, None);
    assert_eq!(window.sent_commands(), []);
    assert_eq!(service.checks(), 1);

    // "Later" is the next start, no matter how soon that is.
    let settings = window.app.view.settings.clone();
    let mut window = Window::new();
    window.app.view.settings = settings;
    window.enable(Service::new(Ok(Some(available()))));
    window.pass(4.0);
    window.wait_for(OFFER);
}

#[test]
fn a_skipped_version_is_only_offered_to_those_who_ask() {
    let folder = TestFolder::new("skip");
    let mut window = Window::new();
    window.app.folders = Some(folder.folders());
    window.enable(Service::new(Ok(Some(available()))));
    window.pass(4.0);
    window.wait_for(OFFER);
    window.click("Skip this version");
    assert!(!window.shows(OFFER));

    // The next start, with what is in the file.
    let (mut settings, _) = Settings::load(&folder.folders().settings_file());
    assert_eq!(settings.updates.skipped_version.as_deref(), Some("99.0.0"));
    settings.updates.last_check = None;
    let mut window = Window::new();
    window.app.view.settings = settings;
    let service = window.enable(Service::new(Ok(Some(available()))));
    window.wait("the check", |window| window.updates().last_check.is_some());
    window.pass(100.0);
    assert!(!window.shows(OFFER));
    window.menu("Help", "Check for Updates…");
    window.wait_for(OFFER);
    assert_eq!(service.checks(), 2);
    window.key(Modifiers::NONE, Key::Escape);

    // The one after that is offered again.
    let mut window = Window::new();
    window.app.view.settings.updates.skipped_version = Some("98.0.0".into());
    window.enable(Service::new(Ok(Some(available()))));
    window.pass(4.0);
    window.wait_for(OFFER);
}

#[test]
fn github_is_asked_once_with_every_start() {
    let checks_at_start = |on: bool, last_check: Option<u64>| {
        let mut window = Window::new();
        let settings = &mut window.app.view.settings.updates;
        settings.check_on_startup = on;
        settings.last_check = last_check;
        let service = window.enable(Service::new(Ok(None)));
        if on {
            window.wait("the check", |_| service.checks() > 0);
        }
        // Not later either.
        window.pass(100.0);
        thread::sleep(Duration::from_millis(20));
        service.checks()
    };
    let now = unix_time();
    // The last one is from just now, or from the future, because the clock was wrong.
    for last_check in [None, Some(now), Some(now + 60 * 60), Some(0)] {
        assert_eq!(checks_at_start(true, last_check), 1, "{last_check:?}");
        assert_eq!(checks_at_start(false, last_check), 0, "{last_check:?}");
    }
}

#[test]
fn a_recording_is_never_interrupted() {
    let mut window = Window::new();
    let recording = |window: &mut Window, recording| {
        window.telemetry.write(Telemetry {
            sample_rate: 48_000,
            playing: true,
            recording,
            ..Telemetry::default()
        });
        window.frame(Vec::new());
    };
    recording(&mut window, true);
    window.enable(Service::new(Ok(Some(available()))));
    window.wait("the check", |window| window.updates().last_check.is_some());
    window.pass(100.0);
    assert!(!window.shows(OFFER));
    // Nobody can ask for it either.
    window.menu("Help", "Check for Updates…");
    window.pass(1.0);
    assert!(!window.shows("Check for updates") && !window.shows(OFFER));
    window.key(Modifiers::NONE, Key::Escape);

    recording(&mut window, false);
    window.pass(0.0);
    assert!(window.shows(OFFER));
}

#[test]
fn other_things_come_first() {
    // The project from the command line is being opened.
    let mut window = Window::new();
    let service = Arc::new(Service::new(Ok(Some(available()))));
    window.app.enable_updates(service, true);
    window.frame(Vec::new());
    window.wait("the check", |window| window.updates().last_check.is_some());
    window.pass(100.0);
    assert!(!window.shows(OFFER));
    let warning = "Its plugin is gone";
    window.tell(AudioEvent::ProjectOpened {
        warnings: vec![warning.into()],
    });
    // Then there is something to read about it.
    window.pass(1.0);
    assert!(window.shows_part(warning) && !window.shows(OFFER));
    window.click("OK");
    window.pass(0.0);
    assert!(window.shows(OFFER));

    // The user is dragging something.
    let mut window = Window::new();
    let pos = window.find("clip1.wav");
    let button = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    window.frame(vec![Event::PointerMoved(pos), button(true)]);
    window.enable(Service::new(Ok(Some(available()))));
    window.wait("the check", |window| window.updates().last_check.is_some());
    window.pass(100.0);
    assert!(!window.shows(OFFER));
    window.frame(vec![button(false)]);
    window.pass(0.0);
    assert!(window.shows(OFFER));
}

#[test]
fn a_failed_check_only_matters_to_those_who_ask() {
    let mut window = Window::new();
    let service = window.enable(Service::new(Err(UpdateError::Timeout)));
    window.wait("the check", |_| service.checks() == 1);
    thread::sleep(Duration::from_millis(20));
    window.pass(100.0);
    assert!(!window.shows_part("GitHub"));
    assert_eq!(window.app.view.error, None);
    // It is tried again with the next start.
    assert_eq!(window.updates().last_check, None);

    let title = "Check for updates";
    window.menu("Help", "Check for Updates…");
    window.wait("the reason", |window| {
        window.shows_part("GitHub does not answer")
    });
    assert!(window.shows(title));
    window.click("Close");
    assert!(!window.shows(title));

    // Without a folder for the installers.
    let mut window = Window::new();
    window.menu("Help", "Check for Updates…");
    assert!(window.shows_part("no folder for updates"));
}

#[test]
fn check_now_tells_the_result_in_the_settings() {
    let mut window = Window::new();
    let settings = &mut window.app.view.settings.updates;
    settings.check_on_startup = false;
    settings.last_check = Some(unix_time() - 3 * 60 * 60);
    let service = window.enable(Service::new(Ok(None)));
    window.open_general_settings();
    assert!(window.shows("Last checked 3 hours ago."));
    window.click("Check now");
    window.wait_for("RustyStudio is up to date.");
    // Only there, not in front of everything.
    assert!(!window.shows("Close"));
    assert_eq!(
        window.updates().last_seen_version.as_deref(),
        Some(CURRENT_VERSION)
    );
    assert_eq!(service.checks(), 1);

    *service.check.lock().unwrap() = Err(UpdateError::RateLimited);
    window.click("Check now");
    window.wait_for(
        "Could not check for updates: GitHub API rate limit exceeded. The next check will happen \
         automatically later. You can try again in about an hour.",
    );

    // Not for this system.
    let mut update = available();
    update.release.msi_asset = None;
    *service.check.lock().unwrap() = Ok(Some(update));
    window.click("Check now");
    window.wait("the version", |window| window.shows_part("99.0.0"));
    assert!(window.shows_part("not as an installer") && !window.shows(OFFER));

    *service.check.lock().unwrap() = Ok(Some(available()));
    window.click("Check now");
    window.wait_for(OFFER);
    assert!(window.shows("Version 99.0.0 is available."));
    window.click("Remind me later");

    window.click("Check for updates on startup");
    assert!(window.updates().check_on_startup);
}

#[test]
fn an_update_closes_the_program() {
    let mut window = Window::new();
    let service = window.downloaded(Service::new(Ok(Some(available()))));
    let warning = "RustyStudio will close and install version 99.0.0. Unsaved changes will be lost. Continue?";
    assert!(window.shows_part(warning) && window.shows_part("checksum is that of the release"));
    assert!(!window.shows("Save first"));
    // Not without the user.
    assert!(service.installed.lock().unwrap().is_empty());
    window.click("Cancel");
    assert!(!window.shows(QUESTION) && !window.closing);

    let mut window = Window::new();
    let service = window.downloaded(Service::new(Ok(Some(available()))));
    window.click("Continue");
    window.wait("closing", |window| window.closing);
    assert_eq!(*service.installed.lock().unwrap(), ["99.0.0"]);
    // Not a crash, so there is nothing to recover the next time.
    assert_eq!(window.sent_commands(), [AudioCommand::CloseProject]);
}

#[test]
fn without_permission_the_program_goes_on() {
    let mut window = Window::new();
    let service = Service {
        install: Err(UpdateError::NotPermitted),
        verified: false,
        ..Service::new(Ok(Some(available())))
    };
    let service = window.downloaded(service);
    assert!(window.shows_part("could not be verified"));
    window.click("Continue");
    window.wait("the error", |window| {
        window.shows_part("not given the permission")
    });
    assert_eq!(service.installed.lock().unwrap().len(), 1);
    window.click("OK");
    window.pass(100.0);
    assert!(!window.closing && !window.app.projects.quitting);
    assert_eq!(window.sent_commands(), []);
    // The user can change their mind.
    window.menu("Help", "Check for Updates…");
    window.wait_for(OFFER);
}

#[test]
fn unsaved_changes_can_be_saved_first() {
    let changed = || {
        let mut window = Window::new();
        window.key(Modifiers::NONE, Key::T);
        assert_eq!(window.carry_out(), [AudioCommand::AddTrack]);
        let path = Some(PathBuf::from("song.rustudio"));
        window.tell(AudioEvent::ProjectChanged(ProjectStatus {
            path,
            dirty: true,
        }));
        let service = window.downloaded(Service::new(Ok(Some(available()))));
        assert!(window.shows("song has changes that have not been saved."));
        assert!(!window.shows("Continue"));
        (window, service)
    };
    let (mut window, service) = changed();
    window.click("Cancel");
    assert!(!window.closing && service.installed.lock().unwrap().is_empty());

    let (mut window, _) = changed();
    window.click("Discard and continue");
    window.wait("closing", |window| window.closing);
    assert_eq!(window.sent_commands(), [AudioCommand::CloseProject]);

    let (mut window, service) = changed();
    window.click("Save first");
    let save = AudioCommand::SaveProject {
        path: "song.rustudio".into(),
    };
    assert_eq!(window.sent_commands(), std::slice::from_ref(&save));
    // The disk is full. Nothing is lost.
    window.tell(AudioEvent::ProjectFailed("full".into()));
    assert!(!window.closing && window.shows(QUESTION));
    assert!(service.installed.lock().unwrap().is_empty());
    window.click("Save first");
    assert_eq!(window.sent_commands(), [save]);
    window.tell(AudioEvent::ProjectSaved);
    window.wait("closing", |window| window.closing);
    assert_eq!(service.installed.lock().unwrap().len(), 1);
}

#[test]
fn the_last_question_does_not_take_a_click_for_the_one_before() {
    let mut window = Window::new();
    let service = Service::new(Ok(Some(available())));
    service.downloaded.store(false, Ordering::SeqCst);
    let service = window.enable(service);
    window.pass(4.0);
    window.wait_for(OFFER);
    window.click("Update now");
    window.wait_for("1.5 of 7.0 MB");
    // A click next to the window changes nothing.
    window.click_at(Pos2::new(5.0, 700.0));
    assert!(window.shows(DOWNLOADING));
    let cancel = window.find("Cancel");
    service.downloaded.store(true, Ordering::SeqCst);
    window.wait_for(QUESTION);
    window.click_at(cancel);
    assert!(window.shows(QUESTION));
    assert!(service.installed.lock().unwrap().is_empty());
}

/// With the actual download, from a server that stops in the middle.
#[test]
fn cancelling_a_download_deletes_the_file() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let name = "RustyStudio-99.0.0-windows-x64.msi";
    let json = format!(
        r#"{{"tag_name": "v99.0.0", "html_url": "", "assets": [{{"name": "{name}",
        "browser_download_url": "{address}/msi", "size": 2000000}}]}}"#
    );
    let (sender, stop) = std::sync::mpsc::channel::<()>();
    let server = thread::spawn(move || {
        let redirect = "302 Found\r\nLocation: /releases/tag/v99.0.0";
        for (status, length, body) in [
            (redirect, 0, Vec::new()),
            ("200 OK", json.len(), json.into_bytes()),
            ("200 OK", 2_000_000, vec![7; 500_000]),
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            assert!(stream.read(&mut request).unwrap() > 0);
            let head = format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length:");
            write!(stream, "{head} {length}\r\n\r\n").unwrap();
            stream.write_all(&body).unwrap();
            if length > body.len() {
                // Until the end of the test, then it hangs up.
                let _ = stop.recv();
            }
        }
    });

    let folder = TestFolder::new("cancel");
    let updates = folder.folders().updates();
    let files = || {
        let files = fs::read_dir(updates.join("99.0.0")).into_iter().flatten();
        files.count()
    };
    let mut window = Window::new();
    let service = GitHubUpdates {
        updater: Updater::for_tests(&address, "0.4.0"),
        folder: updates.clone(),
    };
    // Whatever system this is, there is something to download.
    struct Everywhere(GitHubUpdates);
    impl UpdateService for Everywhere {
        fn check(&self) -> Result<Option<UpdateAvailable>, UpdateError> {
            self.0.check()
        }
        fn download(
            &self,
            release: &ReleaseInfo,
            progress: &mut dyn FnMut(Progress),
            cancelled: &AtomicBool,
        ) -> Result<Downloaded, UpdateError> {
            self.0.download(release, progress, cancelled)
        }
        fn install(&self, _: &Downloaded) -> Result<(), UpdateError> {
            unreachable!()
        }
    }
    window
        .app
        .enable_updates(Arc::new(Everywhere(service)), false);
    window.frame(Vec::new());
    window.pass(4.0);
    window.wait_for(OFFER);
    window.click("Update now");
    window.wait("half a megabyte", |window| {
        window.shows("0.5 of 2.0 MB") && files() == 1
    });
    window.click("Cancel");
    // At once, although the server does not answer.
    assert!(!window.shows(DOWNLOADING) && !window.shows("No update"));
    drop(sender);
    window.wait("deleting the file", |_| files() == 0);
    server.join().unwrap();
    assert_eq!(window.sent_commands(), []);
    assert!(!window.closing);
}
