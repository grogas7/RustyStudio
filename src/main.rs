//! TrackRust application entry point: connects the UI, the control thread and the
//! audio layer.
//!
//! ```text
//! trackrust [file]                 open the window with a project, or with a WAV file on the
//!                                  first track
//! trackrust --headless [file.wav]  measure latency without a window
//! trackrust --scan-plugin <file>   print what a plugin file contains, see `PluginScan`
//! trackrust --bench-callback       measure the audio callback, see `measure`
//! trackrust --soak                 look for memory leaks, see `measure`
//! ```

mod headless;
mod measure;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use trackrust_core::error::TrackRustError;
use trackrust_core::files::AppFolders;
use trackrust_core::message::{command_channel, event_channel, telemetry_channel};
use trackrust_core::plugin::{SCAN_ARGUMENT, run_scanner};
use trackrust_io::audio::{StartOptions, spawn_control_thread};
use trackrust_ui::{Settings, TrackRustApp};

const WINDOW_SIZE: [f32; 2] = [1440.0, 800.0];
/// Leaves some room for the timeline between the panels at its sides.
const MIN_WINDOW_SIZE: [f32; 2] = [960.0, 480.0];

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1).peekable();
    let scan = args.next_if(|arg| arg == SCAN_ARGUMENT).is_some();
    let headless = args.next_if(|arg| arg == "--headless").is_some();
    let benchmark = args.next_if(|arg| arg == "--bench-callback").is_some();
    let soak = args.next_if(|arg| arg == "--soak").is_some();
    if benchmark || soak {
        let args: Vec<_> = args.map(|arg| arg.to_string_lossy().into_owned()).collect();
        return finish(if soak {
            measure::run_soak(&args)
        } else {
            measure::run_benchmark(&args)
        });
    }
    let path = args.next().map(PathBuf::from);

    let result = if scan {
        let path = path.as_deref().unwrap_or(Path::new(""));
        run_scanner(path).map_err(Into::into)
    } else if headless {
        headless::run(path.as_deref()).map_err(Into::into)
    } else {
        run_window(path)
    };
    finish(result)
}

fn finish(result: Result<(), TrackRustError>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run_window(path: Option<PathBuf>) -> Result<(), TrackRustError> {
    // Without them, nothing is autosaved and the settings do not last.
    let folders = AppFolders::of_user();
    let (settings, problem) = match &folders {
        Some(folders) => Settings::load(&folders.settings_file()),
        None => Default::default(),
    };
    let options = StartOptions {
        file: path,
        backend: settings.audio_backend.clone(),
        buffer_frames: settings.buffer_frames,
        midi_input: settings.midi_input.clone(),
        preferences: settings.preferences(),
        recovery: folders.as_ref().map(AppFolders::recovery),
        meter: None,
    };
    let (command_sender, command_receiver) = command_channel();
    let (event_sender, event_receiver) = event_channel();
    let (telemetry_writer, telemetry_reader) = telemetry_channel();
    let control = spawn_control_thread(options, command_receiver, event_sender, telemetry_writer)?;

    let mut app = TrackRustApp::new(
        command_sender,
        event_receiver,
        telemetry_reader,
        settings,
        folders,
    );
    if let Some(problem) = problem {
        app.report(problem);
    }
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size(WINDOW_SIZE)
            .with_min_inner_size(MIN_WINDOW_SIZE),
        ..Default::default()
    };
    eframe::run_native(
        "TrackRust",
        options,
        Box::new(|cc| {
            TrackRustApp::set_up(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
    .map_err(|error| TrackRustError::Window(error.to_string()))?;

    // Closing the window dropped the command sender, which ends the control thread once
    // it has closed the audio stream.
    control
        .join()
        .map_err(|_| TrackRustError::Stopped("the audio control thread"))
}
