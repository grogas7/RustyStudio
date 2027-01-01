//! Low-latency output and input through ASIO drivers on Windows.
//!
//! An ASIO driver is one device for both directions: its input and its output share one sample rate, one
//! buffer size and one clock. So while it plays, the audio input comes from the same driver. A driver such as
//! ASIO4ALL stands for several devices, and its own control panel decides which of them it uses.
//!
//! The Steinberg ASIO SDK is dual-licensed: a proprietary agreement or GPLv3.
//! RustyStudio uses it under GPLv3. The SDK is not part of this repository, see
//! README.md for how to set it up.

use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{HostId, SampleRate, SupportedStreamConfig, SupportedStreamConfigRange};

use super::backend::{name_of, stream_error};
use super::input::DriverInput;
use super::{AudioBackend, AudioCallback, AudioError, CpalBackend, DeviceInfo, InputCallback};

/// ASIO exposes every output of an interface. Only the first pair is used.
const MAX_CHANNELS: u16 = 2;

/// Tried in order when the driver does not report its current sample rate.
const FALLBACK_SAMPLE_RATES: [SampleRate; 2] = [48_000, 44_100];

/// Plays through an ASIO driver.
///
/// ASIO bypasses the Windows mixer and honours the requested buffer size, unlike
/// WASAPI shared mode. Only one ASIO driver can be loaded per process.
///
/// The input of the driver is a stream of its own for cpal, but both are always opened together, see
/// [`CpalBackend`]. Which sample rate the driver runs at is set by opening them with it: cpal then calls
/// `ASIOSetSampleRate` before it creates the buffers, and fails if the driver does not accept it.
///
/// cpal's ASIO host takes mutexes of its own: one around every callback of the driver, and one for each of
/// the two streams in it. They are only contended while a stream is being opened or closed.
pub struct AsioBackend {
    /// cpal drives ASIO through the same stream API as its other hosts.
    inner: CpalBackend,
}

impl AsioBackend {
    /// Opens the first driver that has outputs. No sound is produced until
    /// [`AudioBackend::start`].
    pub fn new() -> Result<Self, AudioError> {
        Self::open_output(None, None)
    }

    /// Opens a driver by its name, or the first one that has outputs. No stream of another driver
    /// may be open. The driver itself is only loaded for a moment here, and then with the stream.
    ///
    /// It is going to run at `sample_rate`, if it supports that, or else at the one that it is set to.
    pub fn open_output(name: Option<&str>, sample_rate: Option<u32>) -> Result<Self, AudioError> {
        let host = cpal::host_from_id(HostId::Asio).map_err(|e| stream_error(&e))?;
        let device = match name {
            // Not all of them at once, because that would load every driver.
            Some(name) => host
                .output_devices()
                .map_err(|e| stream_error(&e))?
                .find(|device| name_of(device) == name)
                .ok_or(AudioError::OutputNotFound)?,
            None => host
                .default_output_device()
                .ok_or(AudioError::DeviceNotFound)?,
        };
        let supported: Vec<_> = device
            .supported_output_configs()
            .map_err(|e| stream_error(&e))?
            .collect();
        let config = output_config(&device, &supported, sample_rate)?;
        // cpal has asked the driver about all usual rates, and has one entry for each.
        let mut sample_rates: Vec<u32> = supported
            .iter()
            .map(|range| range.min_sample_rate())
            .collect();
        sample_rates.sort_unstable();
        sample_rates.dedup();
        let input = DriverInput::new(&device);
        let output = CpalBackend::with_device(&host, device, config);
        Ok(Self {
            inner: output.with_input(sample_rates, input),
        })
    }
}

impl AudioBackend for AsioBackend {
    fn start(&mut self, callback: AudioCallback) -> Result<(), AudioError> {
        self.inner.start(callback)
    }

    fn stop(&mut self) -> Result<(), AudioError> {
        self.inner.stop()
    }

    fn set_buffer_size(&mut self, frames: u32) -> Result<(), AudioError> {
        self.inner.set_buffer_size(frames)
    }

    fn reported_latency(&self) -> Duration {
        self.inner.reported_latency()
    }

    fn device_info(&self) -> DeviceInfo {
        self.inner.device_info()
    }

    fn set_input_callback(&mut self, callback: InputCallback) {
        self.inner.set_input_callback(callback);
    }

    fn input_problem(&self) -> Option<AudioError> {
        self.inner.input_problem()
    }
}

/// The names of all drivers that are installed. cpal would have to load every one of them for this,
/// which is slow, and does not work while one of them plays.
pub(super) fn driver_names() -> Vec<String> {
    asio_sys::Asio::new().driver_names()
}

/// The driver's native format on the first output pair, at the wanted sample rate or else at the current one.
fn output_config(
    device: &cpal::Device,
    supported: &[SupportedStreamConfigRange],
    wanted: Option<SampleRate>,
) -> Result<SupportedStreamConfig, AudioError> {
    let default = device
        .default_output_config()
        .map_err(|e| stream_error(&e))?;
    let channels = default.channels().min(MAX_CHANNELS);
    // Some drivers report a rate of zero until a stream is active.
    let current = match default.sample_rate() {
        0 => FALLBACK_SAMPLE_RATES.to_vec(),
        rate => vec![rate],
    };
    wanted
        .into_iter()
        .chain(current)
        .find_map(|rate| {
            supported
                .iter()
                .filter(|range| range.channels() == channels)
                .find_map(|range| range.try_with_sample_rate(rate))
        })
        .ok_or_else(|| AudioError::StreamError("the ASIO driver has no usable format".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::Player;
    use rustystudio_core::message::{BackendKind, RtCommand, telemetry_channel};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    /// Counts the frames of both directions, and the size of the last buffer of each.
    #[derive(Default)]
    struct Counts {
        frames: [AtomicUsize; 2],
        buffer: [AtomicUsize; 2],
    }

    impl Counts {
        fn add(&self, direction: usize, samples: usize, channels: u16) {
            let frames = samples / usize::from(channels);
            self.frames[direction].fetch_add(frames, Ordering::Relaxed);
            self.buffer[direction].store(frames, Ordering::Relaxed);
        }

        fn frames(&self) -> [usize; 2] {
            [0, 1].map(|direction| self.frames[direction].load(Ordering::Relaxed))
        }

        /// Checks that both directions run with buffers of this size, and at this sample rate.
        fn check(&self, sample_rate: u32, buffer: u32) {
            // Drivers may take a while to begin.
            std::thread::sleep(Duration::from_millis(700));
            let (before, start) = (self.frames(), Instant::now());
            std::thread::sleep(Duration::from_millis(1_500));
            let (after, time) = (self.frames(), start.elapsed().as_secs_f64());
            let rates = [0, 1].map(|n| (after[n] - before[n]) as f64 / time);
            let sizes = [0, 1].map(|n| self.buffer[n].load(Ordering::Relaxed));
            println!("{sample_rate} Hz, {buffer} frames: {rates:.0?} Hz, {sizes:?} frames");
            assert_eq!(sizes, [buffer as usize; 2]);
            let wanted = f64::from(sample_rate);
            assert!(rates.iter().all(|rate| (rate / wanted - 1.0).abs() < 0.05));
            // On the same thread, so they never get out of step.
            assert!(after[0].abs_diff(after[1]) <= buffer as usize);
        }
    }

    /// Needs a driver with an input. Plays silence, and throws away what it hears.
    #[test]
    #[ignore = "needs an ASIO driver"]
    fn a_real_driver_runs_both_directions_together() {
        for sample_rate in [48_000, 44_100] {
            let counts = Arc::<Counts>::default();
            let mut driver = AsioBackend::open_output(None, Some(sample_rate)).unwrap();
            let info = driver.device_info();
            println!("{info:?}");
            let inputs = info.driver_inputs.unwrap();
            assert!(inputs > 0 && info.sample_rates.contains(&sample_rate));
            assert_eq!(info.sample_rate, sample_rate);
            let (input, output) = (Arc::clone(&counts), Arc::clone(&counts));
            driver.set_input_callback(Box::new(move |buffer| {
                input.add(0, buffer.len(), inputs);
            }));
            driver
                .start(Box::new(move |out| {
                    out.fill(0.0);
                    output.add(1, out.len(), info.channels);
                }))
                .unwrap();
            assert_eq!(driver.input_problem(), None);
            counts.check(sample_rate, 256);
            // Both are opened again, with the same callbacks.
            driver.set_buffer_size(512).unwrap();
            assert_eq!(driver.input_problem(), None);
            counts.check(sample_rate, 512);
            driver.stop().unwrap();
            let stopped = counts.frames();
            std::thread::sleep(Duration::from_millis(200));
            assert_eq!(counts.frames(), stopped);
        }
        // This one does not exist, so the driver keeps its own.
        let driver = AsioBackend::open_output(None, Some(12_345)).unwrap();
        assert_ne!(driver.device_info().sample_rate, 12_345);
    }

    #[test]
    #[ignore = "needs an ASIO driver"]
    fn the_sample_rate_of_a_real_driver_changes_while_playing() {
        let (writer, mut telemetry) = telemetry_channel();
        let mut player = Player::new(writer);
        player
            .open(Some(BackendKind::Asio), None, |name, error| {
                panic!("{name}: {error}")
            })
            .unwrap();
        player.engine_mut().send(RtCommand::Play).unwrap();
        for sample_rate in [48_000, 44_100, 96_000, 44_100] {
            player.set_sample_rate(sample_rate).unwrap();
            std::thread::sleep(Duration::from_millis(700));
            let (before, start) = (player.engine().position(), Instant::now());
            let underruns = telemetry.read().input_underruns;
            std::thread::sleep(Duration::from_millis(1_500));
            let played = (player.engine().position() - before) as f64;
            let rate = played / start.elapsed().as_secs_f64();
            let now = *telemetry.read();
            let input = player.input_status().unwrap();
            println!(
                "{sample_rate} Hz: plays at {rate:.0} Hz, {input:?}, level {}, {} missing, {} dropped",
                now.input_peak, now.input_underruns, now.input_dropped
            );
            assert!((rate / f64::from(sample_rate) - 1.0).abs() < 0.05);
            assert_eq!(
                (input.sample_rate, now.sample_rate),
                (sample_rate, sample_rate)
            );
            assert!(now.input_active && now.playing);
            assert_eq!(now.input_underruns, underruns);
        }
    }

    /// Run with `cargo test -p rustystudio-io --features asio -- --ignored
    /// --test-threads=1`. Plays silence.
    #[test]
    #[ignore = "needs an ASIO driver"]
    fn real_driver_survives_rebuilds_and_restarts() {
        super::super::backend::tests::exercise_device(&mut AsioBackend::new().unwrap());
    }

    /// Goes through all drivers while a stream is open, and back to the first one. Only one of them
    /// can be loaded at a time.
    #[test]
    #[ignore = "needs an ASIO driver"]
    fn real_drivers_can_be_changed_while_playing() {
        let (telemetry, _) = telemetry_channel();
        let mut player = Player::new(telemetry);
        let asio = Some(BackendKind::Asio);
        player
            .open(asio, None, |name, error| panic!("{name}: {error}"))
            .unwrap();
        let drivers = player.outputs();
        println!(
            "{drivers:?}, playing on {:?}",
            player.engine().device_info()
        );
        player.engine_mut().send(RtCommand::Play).unwrap();
        for driver in drivers.iter().chain(drivers.first()) {
            let before = player.engine().device_info();
            let result = player.set_output(Some(driver));
            println!("{driver}: {result:?}, {:?}", player.engine().device_info());
            if result.is_err() {
                assert_eq!(player.engine().device_info(), before);
            }
            let position = player.engine().position();
            std::thread::sleep(Duration::from_millis(500));
            assert!(player.engine().position() > position, "{driver}");
        }
        assert_eq!(player.backend(), asio);
    }
}
