//! TrackRust application entry point: connects the UI, the control thread and the
//! audio layer.
//!
//! ```text
//! trackrust [file.wav]             open the window
//! trackrust --headless [file.wav]  measure latency without a window
//! ```

mod headless;

use std::error::Error;
use std::path::PathBuf;
use std::process::ExitCode;

use trackrust_core::message::{command_channel, event_channel, telemetry_channel};
use trackrust_io::audio::spawn_control_thread;
use trackrust_ui::TrackRustApp;

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1).peekable();
    let headless = args.next_if(|arg| arg == "--headless").is_some();
    let path = args.next().map(PathBuf::from);

    let result = if headless {
        headless::run(path.as_deref()).map_err(Into::into)
    } else {
        run_window(path)
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run_window(path: Option<PathBuf>) -> Result<(), Box<dyn Error>> {
    let (command_sender, command_receiver) = command_channel();
    let (event_sender, event_receiver) = event_channel();
    let (telemetry_writer, telemetry_reader) = telemetry_channel();
    let control = spawn_control_thread(path, command_receiver, event_sender, telemetry_writer)?;

    let app = TrackRustApp::new(command_sender, event_receiver, telemetry_reader);
    eframe::run_native(
        "TrackRust",
        eframe::NativeOptions::default(),
        Box::new(|_cc| Ok(Box::new(app))),
    )?;

    // Closing the window dropped the command sender, which ends the control thread once
    // it has closed the audio stream.
    control
        .join()
        .map_err(|_| "the audio control thread panicked".into())
}
