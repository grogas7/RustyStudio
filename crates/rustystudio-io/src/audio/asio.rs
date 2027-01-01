//! Low-latency output through ASIO drivers on Windows.
//!
//! The Steinberg ASIO SDK is dual-licensed: a proprietary agreement or GPLv3.
//! RustyStudio uses it under GPLv3. The SDK is not part of this repository, see
//! README.md for how to set it up.

use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{HostId, SampleRate, SupportedStreamConfig};

use super::backend::{name_of, stream_error};
use super::{AudioBackend, AudioCallback, AudioError, CpalBackend, DeviceInfo};

/// ASIO exposes every output of an interface. Only the first pair is used.
const MAX_CHANNELS: u16 = 2;

/// Tried in order when the driver does not report its current sample rate.
const FALLBACK_SAMPLE_RATES: [SampleRate; 2] = [48_000, 44_100];

/// Plays through an ASIO driver.
///
/// ASIO bypasses the Windows mixer and honours the requested buffer size, unlike
/// WASAPI shared mode. Only one ASIO driver can be loaded per process.
///
/// cpal's ASIO host takes two mutexes of its own around every callback. They are only
/// contended while a stream is being opened or closed.
pub struct AsioBackend {
    /// cpal drives ASIO through the same stream API as its other hosts.
    inner: CpalBackend,
}

impl AsioBackend {
    /// Opens the first driver that has outputs. No sound is produced until
    /// [`AudioBackend::start`].
    pub fn new() -> Result<Self, AudioError> {
        Self::open_output(None)
    }

    /// Opens a driver by its name, or the first one that has outputs. No stream of another driver
    /// may be open. The driver itself is only loaded for a moment here, and then with the stream.
    pub fn open_output(name: Option<&str>) -> Result<Self, AudioError> {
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
        let config = output_config(&device)?;
        Ok(Self {
            inner: CpalBackend::with_device(&host, device, config),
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
}

/// The names of all drivers that are installed. cpal would have to load every one of them for this,
/// which is slow, and does not work while one of them plays.
pub(super) fn driver_names() -> Vec<String> {
    asio_sys::Asio::new().driver_names()
}

/// The driver's current sample rate and native format, on the first output pair.
fn output_config(device: &cpal::Device) -> Result<SupportedStreamConfig, AudioError> {
    let default = device
        .default_output_config()
        .map_err(|e| stream_error(&e))?;
    let channels = default.channels().min(MAX_CHANNELS);
    // Some drivers report a rate of zero until a stream is active.
    let rates = match default.sample_rate() {
        0 => FALLBACK_SAMPLE_RATES.to_vec(),
        rate => vec![rate],
    };
    let supported: Vec<_> = device
        .supported_output_configs()
        .map_err(|e| stream_error(&e))?
        .filter(|range| range.channels() == channels)
        .collect();
    rates
        .iter()
        .find_map(|rate| {
            supported
                .iter()
                .find_map(|range| range.try_with_sample_rate(*rate))
        })
        .ok_or_else(|| AudioError::StreamError("the ASIO driver has no usable format".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::Player;
    use rustystudio_core::message::{BackendKind, RtCommand, telemetry_channel};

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
