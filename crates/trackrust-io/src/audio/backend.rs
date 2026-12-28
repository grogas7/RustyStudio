//! The [`AudioBackend`] trait and its cpal implementation.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, ErrorKind, SampleFormat, StreamConfig, SupportedBufferSize};

use super::{AudioError, DeviceInfo};

/// Fills an interleaved output buffer. Runs on the audio thread, so it must not
/// allocate, lock, perform I/O or panic.
pub type AudioCallback = Box<dyn FnMut(&mut [f32]) + Send>;

/// An audio output device.
pub trait AudioBackend {
    /// Opens the output stream and starts calling `callback` from the audio thread.
    fn start(&mut self, callback: AudioCallback) -> Result<(), AudioError>;

    /// Closes the output stream. Reports a device failure that ended the stream early.
    fn stop(&mut self) -> Result<(), AudioError>;

    /// Changes the buffer size, rebuilding the stream if it is running.
    fn set_buffer_size(&mut self, frames: u32) -> Result<(), AudioError>;

    /// The duration of one buffer at the current buffer size and sample rate.
    fn reported_latency(&self) -> Duration;

    fn device_info(&self) -> DeviceInfo;
}

const PREFERRED_BUFFER_FRAMES: u32 = 256;

/// How long to wait for a closed stream to hand its callback back.
const CALLBACK_RETURN_TIMEOUT: Duration = Duration::from_secs(2);

/// Plays through the default output device of the platform's default host:
/// WASAPI on Windows, CoreAudio on macOS, ALSA on Linux.
///
/// ASIO is deliberately not enabled: cpal's `asio` feature needs the proprietary
/// Steinberg ASIO SDK. It is deferred to a later milestone.
pub struct CpalBackend {
    device: cpal::Device,
    name: String,
    backend_name: String,
    supported_buffer: SupportedBufferSize,
    config: StreamConfig,
    /// The buffer size in effect: what the running stream negotiated, or the best
    /// estimate before the first start.
    buffer_frames: u32,
    running: Option<RunningStream>,
}

impl CpalBackend {
    /// Opens the default output device. No sound is produced until [`AudioBackend::start`].
    pub fn new() -> Result<Self, AudioError> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or(AudioError::DeviceNotFound)?;
        let supported = f32_output_config(&device)?;
        let supported_buffer = *supported.buffer_size();
        let name = device
            .description()
            .map_or_else(|_| "unknown device".into(), |d| d.name().to_owned());

        let (buffer_size, buffer_frames) = initial_buffer(supported_buffer);
        let mut config = supported.config();
        config.buffer_size = buffer_size;

        Ok(Self {
            device,
            name,
            backend_name: host.id().name().to_owned(),
            supported_buffer,
            config,
            buffer_frames,
            running: None,
        })
    }

    /// Builds and starts a stream with `buffer_size`. On failure the callback is
    /// handed back so that the caller can try another size.
    fn open(
        &mut self,
        buffer_size: BufferSize,
        callback: AudioCallback,
    ) -> Result<(), (AudioError, Option<AudioCallback>)> {
        let config = StreamConfig {
            buffer_size,
            ..self.config
        };
        let (return_to, returned) = mpsc::channel();
        let mut callback = ReturnOnDrop {
            callback: Some(callback),
            return_to,
        };
        let failure = Arc::new(AtomicU8::new(FAILURE_NONE));
        let failure_flag = Arc::clone(&failure);

        let result = self
            .device
            .build_output_stream(
                config,
                move |out: &mut [f32], _: &cpal::OutputCallbackInfo| callback.call(out),
                // May run on the audio thread, so it only sets a flag.
                move |error: cpal::Error| {
                    if let Some(code) = failure_code(error.kind()) {
                        failure_flag.store(code, Ordering::Relaxed);
                    }
                },
                None,
            )
            .and_then(|stream| stream.play().map(|()| stream));

        match result {
            Ok(stream) => {
                self.config = config;
                // Hosts may negotiate a size other than the requested one, so
                // prefer what the stream says it uses.
                self.buffer_frames = match (stream.buffer_size(), buffer_size) {
                    (Ok(frames), _) | (Err(_), BufferSize::Fixed(frames)) => frames,
                    (Err(_), BufferSize::Default) => self.buffer_frames,
                };
                self.running = Some(RunningStream {
                    stream,
                    returned,
                    failure,
                });
                Ok(())
            }
            Err(error) => Err((
                stream_error(&error),
                returned.recv_timeout(CALLBACK_RETURN_TIMEOUT).ok(),
            )),
        }
    }
}

impl AudioBackend for CpalBackend {
    fn start(&mut self, callback: AudioCallback) -> Result<(), AudioError> {
        self.running = None;
        match self.open(self.config.buffer_size, callback) {
            Ok(()) => Ok(()),
            // The host could not say up front which sizes it supports and turned
            // this one down: fall back to the device default.
            Err((_, Some(callback))) if self.config.buffer_size != BufferSize::Default => self
                .open(BufferSize::Default, callback)
                .map_err(|(error, _)| error),
            Err((error, _)) => Err(error),
        }
    }

    fn stop(&mut self) -> Result<(), AudioError> {
        let Some(running) = self.running.take() else {
            return Ok(());
        };
        let failure = Arc::clone(&running.failure);
        drop(running);
        match failure.load(Ordering::Relaxed) {
            FAILURE_NONE => Ok(()),
            FAILURE_DEVICE_LOST => Err(AudioError::DeviceNotFound),
            _ => Err(AudioError::StreamError(
                "the stream failed while running".into(),
            )),
        }
    }

    fn set_buffer_size(&mut self, frames: u32) -> Result<(), AudioError> {
        if !supports_buffer(self.supported_buffer, frames) {
            return Err(AudioError::BufferSizeNotSupported { frames });
        }
        let Some(running) = self.running.take() else {
            self.config.buffer_size = BufferSize::Fixed(frames);
            self.buffer_frames = frames;
            return Ok(());
        };

        let previous = self.config.buffer_size;
        let callback = running.close()?;
        match self.open(BufferSize::Fixed(frames), callback) {
            Ok(()) => Ok(()),
            // If the previous size still works, the new size was the problem.
            Err((_, Some(callback))) => match self.open(previous, callback) {
                Ok(()) => Err(AudioError::BufferSizeNotSupported { frames }),
                Err((error, _)) => Err(error),
            },
            Err((error, None)) => Err(error),
        }
    }

    // This is buffer latency only. The device and driver add latency of their own,
    // which cpal does not expose portably.
    fn reported_latency(&self) -> Duration {
        buffer_duration(self.buffer_frames, self.config.sample_rate)
    }

    fn device_info(&self) -> DeviceInfo {
        DeviceInfo {
            name: self.name.clone(),
            sample_rate: self.config.sample_rate,
            channels: self.config.channels,
            buffer_size: self.buffer_frames,
            backend_name: self.backend_name.clone(),
        }
    }
}

struct RunningStream {
    stream: cpal::Stream,
    returned: mpsc::Receiver<AudioCallback>,
    failure: Arc<AtomicU8>,
}

impl RunningStream {
    /// Closes the stream and recovers its callback.
    fn close(self) -> Result<AudioCallback, AudioError> {
        drop(self.stream);
        self.returned
            .recv_timeout(CALLBACK_RETURN_TIMEOUT)
            .map_err(|_| AudioError::StreamError("the audio thread did not shut down".into()))
    }
}

/// Owns the callback while a stream runs and sends it back when the stream is torn
/// down. cpal consumes the closure it is given, and sharing the callback through a
/// mutex instead would mean locking on the audio thread.
struct ReturnOnDrop {
    callback: Option<AudioCallback>,
    return_to: mpsc::Sender<AudioCallback>,
}

impl ReturnOnDrop {
    fn call(&mut self, out: &mut [f32]) {
        match &mut self.callback {
            Some(callback) => callback(out),
            None => out.fill(0.0),
        }
    }
}

impl Drop for ReturnOnDrop {
    // Runs during stream teardown, never inside the audio callback.
    fn drop(&mut self) {
        if let Some(callback) = self.callback.take() {
            // Fails if nobody wants the callback back, in which case it is dropped.
            let _ = self.return_to.send(callback);
        }
    }
}

const FAILURE_NONE: u8 = 0;
const FAILURE_DEVICE_LOST: u8 = 1;
const FAILURE_OTHER: u8 = 2;

/// Classifies an asynchronous stream error. `None` means that the stream plays on.
fn failure_code(kind: ErrorKind) -> Option<u8> {
    match kind {
        ErrorKind::DeviceChanged | ErrorKind::Xrun | ErrorKind::RealtimeDenied => None,
        ErrorKind::DeviceNotAvailable => Some(FAILURE_DEVICE_LOST),
        _ => Some(FAILURE_OTHER),
    }
}

fn stream_error(error: &cpal::Error) -> AudioError {
    match error.kind() {
        ErrorKind::DeviceNotAvailable => AudioError::DeviceNotFound,
        _ => AudioError::StreamError(error.to_string()),
    }
}

/// The device's default configuration, or its `f32` equivalent if the default uses
/// another sample format.
fn f32_output_config(device: &cpal::Device) -> Result<cpal::SupportedStreamConfig, AudioError> {
    let default = device
        .default_output_config()
        .map_err(|e| stream_error(&e))?;
    if default.sample_format() == SampleFormat::F32 {
        return Ok(default);
    }
    device
        .supported_output_configs()
        .map_err(|e| stream_error(&e))?
        .filter(|range| {
            range.sample_format() == SampleFormat::F32 && range.channels() == default.channels()
        })
        .find_map(|range| range.try_with_sample_rate(default.sample_rate()))
        .ok_or_else(|| AudioError::StreamError("the device does not accept f32 samples".into()))
}

/// Picks the preferred buffer size, or the device default if it is unsupported,
/// together with the frame count to report until a stream is running.
fn initial_buffer(supported: SupportedBufferSize) -> (BufferSize, u32) {
    if supports_buffer(supported, PREFERRED_BUFFER_FRAMES) {
        return (
            BufferSize::Fixed(PREFERRED_BUFFER_FRAMES),
            PREFERRED_BUFFER_FRAMES,
        );
    }
    let frames = match supported {
        SupportedBufferSize::Range { min, max } if min == max => min,
        _ => 0,
    };
    (BufferSize::Default, frames)
}

/// Whether the device advertises support for `frames`.
///
/// Checking this matters on WASAPI: shared mode accepts any requested size without
/// an error but keeps calling back once per device period (usually 10 ms), so the
/// request would appear to succeed while changing nothing.
fn supports_buffer(supported: SupportedBufferSize, frames: u32) -> bool {
    match supported {
        SupportedBufferSize::Range { min, max } => frames > 0 && (min..=max).contains(&frames),
        // Unknown until a stream is built with it.
        SupportedBufferSize::Unknown => frames > 0,
    }
}

fn buffer_duration(frames: u32, sample_rate: u32) -> Duration {
    if sample_rate == 0 {
        return Duration::ZERO;
    }
    Duration::from_secs_f64(f64::from(frames) / f64::from(sample_rate))
}

#[cfg(test)]
mod tests {
    use super::*;

    const WASAPI_SHARED: SupportedBufferSize = SupportedBufferSize::Range { min: 480, max: 480 };

    #[test]
    fn prefers_256_frames_when_supported() {
        let range = SupportedBufferSize::Range { min: 32, max: 4096 };
        assert_eq!(initial_buffer(range), (BufferSize::Fixed(256), 256));
        let unknown = SupportedBufferSize::Unknown;
        assert_eq!(initial_buffer(unknown), (BufferSize::Fixed(256), 256));
    }

    #[test]
    fn falls_back_to_the_device_default() {
        assert_eq!(initial_buffer(WASAPI_SHARED), (BufferSize::Default, 480));
    }

    #[test]
    fn rejects_sizes_outside_the_supported_range() {
        assert!(supports_buffer(WASAPI_SHARED, 480));
        assert!(!supports_buffer(WASAPI_SHARED, 128));
        assert!(!supports_buffer(SupportedBufferSize::Unknown, 0));
    }

    #[test]
    fn latency_is_the_buffer_duration() {
        assert_eq!(buffer_duration(480, 48_000), Duration::from_millis(10));
        assert_eq!(buffer_duration(480, 0), Duration::ZERO);
    }

    #[test]
    fn callback_is_returned_when_its_stream_is_dropped() {
        let (return_to, returned) = mpsc::channel();
        let guard = ReturnOnDrop {
            callback: Some(Box::new(|out| out.fill(0.5))),
            return_to,
        };
        drop(guard);
        let mut out = [0.0; 4];
        returned.try_recv().expect("callback returned")(&mut out);
        assert_eq!(out, [0.5; 4]);
    }

    /// Run with `cargo test -p trackrust-io -- --ignored`. Plays silence.
    #[test]
    #[ignore = "needs an audio output device"]
    fn real_device_survives_rebuilds_and_restarts() {
        use std::sync::atomic::AtomicUsize;

        let mut backend = CpalBackend::new().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let make_callback = || -> AudioCallback {
            let calls = Arc::clone(&calls);
            Box::new(move |out| {
                out.fill(0.0);
                calls.fetch_add(1, Ordering::Relaxed);
            })
        };
        let assert_running = || {
            let before = calls.load(Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(200));
            assert!(calls.load(Ordering::Relaxed) > before, "no callbacks");
        };

        backend.start(make_callback()).unwrap();
        assert_running();

        // A supported size rebuilds the stream around the same callback.
        let frames = backend.device_info().buffer_size;
        backend.set_buffer_size(frames).unwrap();
        assert_eq!(backend.device_info().buffer_size, frames);
        assert_running();

        // An unsupported size is refused and leaves the stream running.
        assert_eq!(
            backend.set_buffer_size(0),
            Err(AudioError::BufferSizeNotSupported { frames: 0 })
        );
        assert_running();

        backend.stop().unwrap();
        let stopped = calls.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(calls.load(Ordering::Relaxed), stopped);

        backend.start(make_callback()).unwrap();
        assert_running();
        backend.stop().unwrap();
    }
}
