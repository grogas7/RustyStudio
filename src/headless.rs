//! A command-line harness for the audio output layer: plays a WAV file, or a test tone
//! if none is given, and prints the reported latency.

use std::path::Path;
use std::time::{Duration, Instant};

use trackrust_core::arrangement::beats_to_samples;
use trackrust_core::message::{RtCommand, telemetry_channel};
use trackrust_io::audio::{AudioError, PlaybackEngine, Player};

const LATENCY_TARGET: Duration = Duration::from_millis(10);
const SMALL_BUFFER_FRAMES: u32 = 128;

/// Extra time for the last samples to leave the device's own buffer.
const DRAIN_TIME: Duration = Duration::from_millis(100);

/// Drivers may take a few hundred milliseconds to begin playing.
const START_TIMEOUT: Duration = Duration::from_secs(3);
const POLL_INTERVAL: Duration = Duration::from_millis(10);

pub fn run(path: Option<&Path>) -> Result<(), AudioError> {
    // Nobody reads the telemetry here.
    let (telemetry, _) = telemetry_channel();
    let mut player = Player::new(telemetry);
    let first = player.arrangement().tracks.first();
    let track_id = first
        .map(|track| track.id)
        .ok_or(AudioError::TrackNotFound)?;
    if let Some(path) = path {
        player.import_clip(track_id, path, 0.0)?;
    }
    player.open(None, |backend, error| {
        println!("Not using {}, falling back: {error}", backend.label());
    })?;
    if path.is_none() {
        player.add_test_tone(track_id)?;
    }
    let length = player.arrangement().end_beat();
    let bpm = player.arrangement().bpm;
    let engine = player.engine_mut();
    print_latency(engine);

    if engine.reported_latency() > LATENCY_TARGET {
        println!("Above 10 ms, trying a buffer of {SMALL_BUFFER_FRAMES} frames");
        match engine.set_buffer_size(SMALL_BUFFER_FRAMES) {
            Ok(()) => print_latency(engine),
            Err(error @ AudioError::BufferSizeNotSupported { .. }) => {
                println!("Buffer size unchanged: {error}");
            }
            Err(error) => return Err(error),
        }
    }

    engine.send(RtCommand::Play)?;
    let sample_rate = engine.device_info().sample_rate;
    let frames = beats_to_samples(length, bpm, sample_rate);
    let duration = Duration::from_secs_f64(frames as f64 / f64::from(sample_rate));
    let deadline = Instant::now() + duration + START_TIMEOUT;
    while engine.position() < frames {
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
