//! Low-latency output through ASIO drivers on Windows.
//!
//! The Steinberg ASIO SDK is dual-licensed: a proprietary agreement or GPLv3.
//! TrackRust uses it under GPLv3. The SDK is not part of this repository, see
//! README.md for how to set it up.

use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{HostId, SampleRate, SupportedStreamConfig};

use super::backend::stream_error;
use super::{AudioBackend, AudioCallback, AudioError, CpalBackend, DeviceInfo};

/// ASIO exposes every output of an interface. Only the first pair is used.
const MAX_CHANNELS: u16 = 2;

/// Tried in order when the driver does not report its current sample rate.
const FALLBACK_SAMPLE_RATES: [SampleRate; 2] = [48_000, 44_100];

/// Plays through the first ASIO driver that has outputs.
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
    /// Opens the driver. No sound is produced until [`AudioBackend::start`].
    pub fn new() -> Result<Self, AudioError> {
        let host = cpal::host_from_id(HostId::Asio).map_err(|e| stream_error(&e))?;
        let device = host
            .default_output_device()
            .ok_or(AudioError::DeviceNotFound)?;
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

/// Handles all pending messages for windows that a driver created on this thread.
pub(super) fn handle_window_messages() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
    };

    // SAFETY: `message` is valid for writes, and the other functions only read a
    // message that `PeekMessageW` has filled in.
    unsafe {
        let mut message: MSG = std::mem::zeroed();
        while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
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

    /// Run with `cargo test -p trackrust-io --features asio -- --ignored
    /// --test-threads=1`. Plays silence.
    #[test]
    #[ignore = "needs an ASIO driver"]
    fn real_driver_survives_rebuilds_and_restarts() {
        super::super::backend::tests::exercise_device(&mut AsioBackend::new().unwrap());
    }
}
