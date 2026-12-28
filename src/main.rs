//! TrackRust application entry point.
//!
//! For M1 this is a command-line harness for the audio output layer: it plays a WAV
//! file, or a test tone if none is given, and prints the reported latency.

use std::f32::consts::TAU;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use trackrust_io::audio::{AudioBackend, AudioError, CpalBackend, PlaybackEngine, load_wav};

const TONE_HZ: f32 = 440.0;
const TONE_SECONDS: u32 = 2;
const TONE_AMPLITUDE: f32 = 0.2;

const LATENCY_TARGET: Duration = Duration::from_millis(10);
const SMALL_BUFFER_FRAMES: u32 = 128;

/// Extra time for the last samples to leave the device's own buffer.
const DRAIN_TIME: Duration = Duration::from_millis(100);

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), AudioError> {
    let device = CpalBackend::new()?;
    let sample_rate = device.device_info().sample_rate;

    let source = match std::env::args_os().nth(1) {
        Some(path) => {
            let wav = load_wav(Path::new(&path))?;
            wav.check_sample_rate(sample_rate)?;
            wav.samples
        }
        None => test_tone(sample_rate),
    };
    let duration = Duration::from_secs_f64(source.len() as f64 / f64::from(sample_rate));

    let mut engine = PlaybackEngine::new(Box::new(device), source);
    engine.start()?;
    print_latency(&engine);

    if engine.reported_latency() > LATENCY_TARGET {
        println!("Above 10 ms, trying a buffer of {SMALL_BUFFER_FRAMES} frames");
        match engine.set_buffer_size(SMALL_BUFFER_FRAMES) {
            Ok(()) => print_latency(&engine),
            Err(error @ AudioError::BufferSizeNotSupported { .. }) => {
                println!("Buffer size unchanged: {error}");
            }
            Err(error) => return Err(error),
        }
    }

    engine.play();
    std::thread::sleep(duration + DRAIN_TIME);
    engine.stop()?;
    println!("playback complete");
    Ok(())
}

fn print_latency(engine: &PlaybackEngine) {
    let info = engine.device_info();
    println!(
        "Reported latency: {:.2} ms (device: {}, backend: {}, buffer: {} frames, sample rate: {} Hz)",
        engine.reported_latency().as_secs_f64() * 1000.0,
        info.name,
        info.backend_name,
        info.buffer_size,
        info.sample_rate,
    );
}

fn test_tone(sample_rate: u32) -> Vec<f32> {
    (0..sample_rate * TONE_SECONDS)
        .map(|n| {
            // Keep only the fraction of the current cycle, so precision does not
            // degrade over time.
            let cycles = f64::from(n) * f64::from(TONE_HZ) / f64::from(sample_rate);
            (cycles.fract() as f32 * TAU).sin() * TONE_AMPLITUDE
        })
        .collect()
}
