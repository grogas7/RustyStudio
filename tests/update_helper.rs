//! Lets the real program wait for another one and "install" an update, up to the point where Windows
//! Installer would start. It never does: the installer in here has the wrong checksum.
#![cfg(windows)]

use std::os::windows::io::AsRawHandle;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use std::{fs, thread};

use rustystudio_core::updater::{
    INSTALL_ARGUMENT, RESTART_ARGUMENT, UPDATE_FAILED_ARGUMENT, describe_failure,
};
use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};

const PROGRAM: &str = env!("CARGO_BIN_EXE_rustystudio");
const PATIENCE: Duration = Duration::from_secs(30);

/// Waits until something is there.
fn wait_for<T>(what: &str, mut find: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(found) = find() {
            return found;
        }
        assert!(start.elapsed() < PATIENCE, "{what} takes too long");
        thread::sleep(Duration::from_millis(20));
    }
}

/// Stands in for the window: goes on until it is told to end.
fn running_program() -> Child {
    let mut command = Command::new("cmd.exe");
    command.stdin(Stdio::piped()).stdout(Stdio::null());
    command.spawn().unwrap()
}

#[test]
fn the_helpers_wait_for_the_program_and_start_it_again() {
    let name = format!("rustystudio updater {}", std::process::id());
    let folder = std::env::temp_dir().join(name);
    fs::create_dir_all(&folder).unwrap();
    let installer = folder.join("a b.msi");
    fs::write(&installer, "not what was released").unwrap();
    // Takes the place of the old version, and writes down how it was started.
    let old_version = folder.join("old.bat");
    fs::write(&old_version, "@echo %*> started.txt\r\n").unwrap();

    let mut window = running_program();
    let mut first = Command::new(PROGRAM)
        .args([INSTALL_ARGUMENT, &window.id().to_string()])
        .arg("0".repeat(64))
        .arg(&installer)
        .spawn()
        .unwrap();
    let handle = first.as_raw_handle();
    // SAFETY: The handle belongs to `first`, which is still there.
    let marked = unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) };
    assert_ne!(marked, 0);
    let mut second = Command::new(PROGRAM)
        .args([RESTART_ARGUMENT, &(handle as u64).to_string()])
        .arg(&old_version)
        .spawn()
        .unwrap();

    // Nothing happens while the window is open.
    thread::sleep(Duration::from_millis(700));
    assert!(first.try_wait().unwrap().is_none());
    assert!(second.try_wait().unwrap().is_none());
    window.kill().unwrap();
    window.wait().unwrap();

    let code = wait_for("the first helper", || first.try_wait().unwrap());
    let code = code.code().unwrap() as u32;
    assert!(describe_failure(code).contains("changed"), "{code}");
    wait_for("the second helper", || second.try_wait().unwrap());
    let started = wait_for("the old version", || {
        let text = fs::read_to_string(folder.join("started.txt")).ok()?;
        text.ends_with('\n').then_some(text)
    });
    assert_eq!(started.trim(), format!("{UPDATE_FAILED_ARGUMENT} {code}"));
    // The program that was started may still be about to end in there.
    wait_for("cleaning up", || fs::remove_dir_all(&folder).ok());
}
