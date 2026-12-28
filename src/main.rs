//! TrackRust application entry point.
//!
//! For M1 this is a command-line harness for the audio output layer: it plays a WAV
//! file, or a test tone if none is given, and prints the reported latency.

use std::f32::consts::TAU;
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

#[cfg(all(windows, feature = "asio"))]
use trackrust_io::audio::AsioBackend;
use trackrust_io::audio::{
    AudioBackend, AudioError, CpalBackend, PlaybackEngine, WavData, load_wav,
};

const TONE_HZ: f32 = 440.0;
const TONE_SECONDS: u32 = 2;
const TONE_AMPLITUDE: f32 = 0.2;

const LATENCY_TARGET: Duration = Duration::from_millis(10);
const SMALL_BUFFER_FRAMES: u32 = 128;

/// Extra time for the last samples to leave the device's own buffer.
const DRAIN_TIME: Duration = Duration::from_millis(100);

/// Drivers may take a few hundred milliseconds to begin playing.
const START_TIMEOUT: Duration = Duration::from_secs(3);
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// The length of the source being played.
struct Length {
    frames: usize,
    duration: Duration,
}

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
    let wav = match std::env::args_os().nth(1) {
        Some(path) => Some(load_wav(Path::new(&path))?),
        None => None,
    };
    let (mut engine, length) = open_engine(wav.as_ref())?;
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
    let deadline = Instant::now() + length.duration + START_TIMEOUT;
    while engine.position() < length.frames {
        if Instant::now() > deadline {
            engine.stop()?;
            return Err(AudioError::StreamError("playback stalled".into()));
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    std::thread::sleep(DRAIN_TIME);
    engine.stop()?;
    println!("playback complete");
    Ok(())
}

/// Starts an engine on the best available device and returns it with the length of
/// its source. With the `asio` feature that is ASIO, falling back to WASAPI.
fn open_engine(wav: Option<&WavData>) -> Result<(PlaybackEngine, Length), AudioError> {
    #[cfg(all(windows, feature = "asio"))]
    match AsioBackend::new().and_then(|device| start_engine(Box::new(device), wav)) {
        Ok(started) => return Ok(started),
        Err(error) => println!("Not using ASIO, falling back to WASAPI: {error}"),
    }
    start_engine(Box::new(CpalBackend::new()?), wav)
}

fn start_engine(
    device: Box<dyn AudioBackend>,
    wav: Option<&WavData>,
) -> Result<(PlaybackEngine, Length), AudioError> {
    let sample_rate = device.device_info().sample_rate;
    let source = match wav {
        Some(wav) => {
            wav.check_sample_rate(sample_rate)?;
            wav.samples.clone()
        }
        None => test_tone(sample_rate),
    };
    let length = Length {
        frames: source.len(),
        duration: Duration::from_secs_f64(source.len() as f64 / f64::from(sample_rate)),
    };
    let mut engine = PlaybackEngine::new(device, source);
    engine.start()?;
    Ok((engine, length))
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
