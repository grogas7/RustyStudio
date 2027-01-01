//! RustyStudio application entry point: connects the UI, the control thread and the
//! audio layer.
//!
//! ```text
//! rustystudio [file]                 open the window with a project, or with a WAV file on the
//!                                    first track
//! rustystudio --headless [file.wav]  measure latency without a window
//! rustystudio --scan-plugin <file>   print what a plugin file contains, see `PluginScan`
//! rustystudio --bench-callback       measure the audio callback, see `measure`
//! rustystudio --soak                 look for memory leaks, see `measure`
//! ```
//!
//! The program starts itself with three more options to install an update, see
//! `rustystudio_core::updater`.

// Without a console window, except in debug builds. See `attach_console`.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod headless;
mod measure;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use rustystudio_core::error::RustyStudioError;
use rustystudio_core::files::AppFolders;
use rustystudio_core::message::{command_channel, event_channel, telemetry_channel};
use rustystudio_core::plugin::{SCAN_ARGUMENT, run_scanner};
use rustystudio_core::project::PROJECT_EXTENSION;
use rustystudio_core::updater::{self, GitHubUpdates, Updater};
use rustystudio_io::audio::{StartOptions, spawn_control_thread};
use rustystudio_ui::{RustyStudioApp, Settings};

const WINDOW_SIZE: [f32; 2] = [1440.0, 800.0];
/// Leaves some room for the timeline between the panels at its sides.
const MIN_WINDOW_SIZE: [f32; 2] = [960.0, 480.0];
const ICON: &[u8] = include_bytes!("../assets/icon.png");

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1).peekable();
    let mode = args.next_if(|arg| arg.to_string_lossy().starts_with("--"));
    let args: Vec<_> = args.collect();
    let path = args.first().map(PathBuf::from);
    // After an update that has failed, the window opens as usual, but tells about it.
    let failure = mode
        .as_ref()
        .filter(|mode| *mode == updater::UPDATE_FAILED_ARGUMENT)
        .map(|_| args.first().and_then(|code| code.to_str()?.parse().ok()));
    let (path, failure) = match failure {
        Some(code) => (None, Some(updater::describe_failure(code.unwrap_or(1)))),
        None => (path, None),
    };
    let Some(mode) = mode.filter(|_| failure.is_none()) else {
        let result = run_window(path, failure);
        if let Err(error) = &result {
            // There may be no console that anybody could read.
            rustystudio_ui::show_fatal_error(&error.to_string());
        }
        return finish(result);
    };

    if mode == updater::INSTALL_ARGUMENT {
        // A number of Windows Installer, which `ExitCode` has no room for.
        std::process::exit(updater::run_installer(&args) as i32);
    }
    if mode == updater::RESTART_ARGUMENT {
        updater::run_restart(&args);
        return ExitCode::SUCCESS;
    }
    attach_console();
    let args = args.iter().map(|arg| arg.to_string_lossy().into_owned());
    let options: Vec<String> = args.collect();
    let mode = mode.to_string_lossy();
    finish(match &*mode {
        SCAN_ARGUMENT => run_scanner(&path.unwrap_or_default()).map_err(Into::into),
        "--headless" => headless::run(path.as_deref()).map_err(Into::into),
        "--bench-callback" => measure::run_benchmark(&options),
        "--soak" => measure::run_soak(&options),
        _ => {
            eprintln!("error: unknown option {mode}");
            return ExitCode::FAILURE;
        }
    })
}

fn finish(result: Result<(), RustyStudioError>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Lets a program without a console write to the one that it was started from, if there is one.
/// Where the output is redirected to a file or another program, this changes nothing.
fn attach_console() {
    #[cfg(all(windows, not(debug_assertions)))]
    // SAFETY: Takes a constant, and only fails if there is no console.
    unsafe {
        use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

/// `notice` is something that the user should read first.
fn run_window(path: Option<PathBuf>, notice: Option<String>) -> Result<(), RustyStudioError> {
    // Without them, nothing is autosaved and the settings do not last.
    let folders = AppFolders::of_user();
    let (settings, problem) = match &folders {
        Some(folders) => Settings::load(&folders.settings_file()),
        None => Default::default(),
    };
    let is_project = |path: &PathBuf| {
        path.extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case(PROJECT_EXTENSION))
    };
    let opens_project = path.as_ref().is_some_and(is_project);
    let updates = folders.as_ref().map(AppFolders::updates);
    let options = StartOptions {
        file: path,
        backend: settings.audio_backend.clone(),
        output: settings.output_device.clone(),
        buffer_frames: settings.buffer_frames,
        sample_rate: settings.sample_rate,
        midi_input: settings.midi_input.clone(),
        audio_input: settings.input_device.clone(),
        preferences: settings.preferences(),
        recovery: folders.as_ref().map(AppFolders::recovery),
        recordings: folders.as_ref().map(AppFolders::recordings),
        plugin_cache: folders.as_ref().map(AppFolders::plugin_cache),
        meter: None,
    };
    let (command_sender, command_receiver) = command_channel();
    let (event_sender, event_receiver) = event_channel();
    let (telemetry_writer, telemetry_reader) = telemetry_channel();
    let control = spawn_control_thread(options, command_receiver, event_sender, telemetry_writer)?;

    let mut app = RustyStudioApp::new(
        command_sender,
        event_receiver,
        telemetry_reader,
        settings,
        folders,
    );
    if let Some(problem) = notice.or(problem) {
        app.report(problem);
    }
    if let Some(folder) = updates {
        let old = folder.clone();
        // Nobody has to wait for that, or to know if it does not work.
        let cleaning = std::thread::Builder::new().name("old updates".into());
        let _ = cleaning.spawn(move || updater::clean_old_updates(&old));
        let updater = Updater::default();
        app.enable_updates(Arc::new(GitHubUpdates { updater, folder }), opens_project);
    }
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_inner_size(WINDOW_SIZE)
        .with_min_inner_size(MIN_WINDOW_SIZE);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(ICON) {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "RustyStudio",
        options,
        Box::new(|cc| {
            RustyStudioApp::set_up(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
    .map_err(|error| RustyStudioError::Window(error.to_string()))?;

    // Closing the window dropped the command sender, which ends the control thread once
    // it has closed the audio stream.
    control
        .join()
        .map_err(|_| RustyStudioError::Stopped("the audio control thread"))
}
