//! The [`AudioBackend`] trait and its cpal implementation.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, ErrorKind, FromSample, SampleFormat, SizedSample, StreamConfig, SupportedBufferSize,
};

use rustystudio_core::input::InputDeviceInfo;
use rustystudio_core::message::{BackendKind, DeviceInfo};

use super::AudioError;
use super::input::{CpalInput, DriverInput, InputBackend, InputCallback, list_input_devices};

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

    /// Hands over what wants the buffers of the driver's own input, if there is one, see
    /// [`DeviceInfo::driver_inputs`]. To be called while no stream is open. From the next start on, it gets
    /// each buffer on the audio thread, right before the output has to fill one of its own.
    fn set_input_callback(&mut self, _: InputCallback) {}

    /// Why the driver's own input is not open, although there are channels and the output plays.
    fn input_problem(&self) -> Option<AudioError> {
        None
    }
}

/// Finds and opens the outputs of all backends, and the inputs.
pub(super) trait Backends {
    /// Opens an output by its name, or the default one. If its sample rate can be chosen, it gets
    /// `sample_rate`. Without that, or if the driver does not support it, it keeps the one that it has.
    fn open(
        &self,
        kind: BackendKind,
        output: Option<&str>,
        sample_rate: Option<u32>,
    ) -> Result<Box<dyn AudioBackend>, AudioError>;

    /// The names of all outputs. Empty if they cannot be found out.
    fn outputs(&self, kind: BackendKind) -> Vec<String>;

    /// Finds an input by its name. It is supposed to use buffers of `buffer_frames`.
    fn open_input(
        &self,
        name: &str,
        buffer_frames: u32,
    ) -> Result<Box<dyn InputBackend>, AudioError>;

    /// All inputs that are devices of their own.
    fn inputs(&self) -> Vec<InputDeviceInfo>;
}

/// Those of the computer.
pub(super) struct SystemBackends;

impl Backends for SystemBackends {
    fn open(
        &self,
        kind: BackendKind,
        output: Option<&str>,
        sample_rate: Option<u32>,
    ) -> Result<Box<dyn AudioBackend>, AudioError> {
        match kind {
            BackendKind::Wasapi => {
                // Shared mode only has the one that is set in the system.
                let _ = sample_rate;
                Ok(Box::new(CpalBackend::open_output(output)?))
            }
            #[cfg(all(windows, feature = "asio"))]
            BackendKind::Asio => {
                let backend = super::AsioBackend::open_output(output, sample_rate)?;
                Ok(Box::new(backend))
            }
        }
    }

    fn outputs(&self, kind: BackendKind) -> Vec<String> {
        match kind {
            BackendKind::Wasapi => {
                let devices = cpal::default_host().output_devices();
                let devices = devices.into_iter().flatten();
                tell_apart(devices.map(|device| name_of(&device)))
            }
            #[cfg(all(windows, feature = "asio"))]
            BackendKind::Asio => super::asio::driver_names(),
        }
    }

    fn open_input(
        &self,
        name: &str,
        buffer_frames: u32,
    ) -> Result<Box<dyn InputBackend>, AudioError> {
        Ok(Box::new(CpalInput::new(Some(name), buffer_frames)?))
    }

    fn inputs(&self) -> Vec<InputDeviceInfo> {
        list_input_devices()
    }
}

/// For tests and the like, where any output will do, and there is no input.
impl<F> Backends for F
where
    F: Fn(BackendKind, Option<&str>) -> Result<Box<dyn AudioBackend>, AudioError>,
{
    fn open(
        &self,
        kind: BackendKind,
        output: Option<&str>,
        _: Option<u32>,
    ) -> Result<Box<dyn AudioBackend>, AudioError> {
        self(kind, output)
    }

    fn outputs(&self, _: BackendKind) -> Vec<String> {
        Vec::new()
    }

    fn open_input(&self, _: &str, _: u32) -> Result<Box<dyn InputBackend>, AudioError> {
        Err(AudioError::InputNotFound)
    }

    fn inputs(&self) -> Vec<InputDeviceInfo> {
        Vec::new()
    }
}

pub(super) fn name_of(device: &cpal::Device) -> String {
    device
        .description()
        .map_or_else(|_| "unknown device".into(), |d| d.name().to_owned())
}

/// Adds a number to the names that were there before, because a device is chosen by its name.
pub(super) fn tell_apart(names: impl Iterator<Item = String>) -> Vec<String> {
    let mut known: Vec<String> = Vec::new();
    for name in names {
        let numbered = (2..).map(|number| format!("{name} ({number})"));
        let mut options = std::iter::once(name.clone()).chain(numbered);
        known.extend(options.find(|option| !known.contains(option)));
    }
    known
}

/// Finds a device by the name that [`tell_apart`] has given it.
fn find_output(host: &cpal::Host, name: &str) -> Result<cpal::Device, AudioError> {
    let devices = host.output_devices().map_err(|e| stream_error(&e))?;
    let devices: Vec<cpal::Device> = devices.collect();
    let names = tell_apart(devices.iter().map(name_of));
    let mut found = devices.into_iter().zip(names);
    let (device, _) = found
        .find(|(_, known)| known == name)
        .ok_or(AudioError::OutputNotFound)?;
    Ok(device)
}

const PREFERRED_BUFFER_FRAMES: u32 = 256;

/// Size of the preallocated buffer used to convert to formats other than `f32`.
pub(super) const CONVERSION_FRAMES: usize = 1024;

/// How long to wait for a closed stream to hand its callback back.
pub(super) const CALLBACK_RETURN_TIMEOUT: Duration = Duration::from_secs(2);

/// Plays through an output device of the platform's default host:
/// WASAPI (shared mode) on Windows, CoreAudio on macOS, ALSA on Linux.
///
/// For lower latency on Windows, see `AsioBackend` behind the `asio` feature.
pub struct CpalBackend {
    device: cpal::Device,
    name: String,
    backend_name: String,
    supported_buffer: SupportedBufferSize,
    sample_format: SampleFormat,
    config: StreamConfig,
    /// The buffer size in effect: what the running stream negotiated, or the best
    /// estimate before the first start.
    buffer_frames: u32,
    running: Option<RunningStream>,
    /// See [`DeviceInfo::sample_rates`].
    sample_rates: Vec<u32>,
    /// The input of the same driver, if it cannot be a device of its own. Its stream is always opened and
    /// closed together with that of the output: as long as one of them is open, the driver keeps the sample
    /// rate and the buffers that it has.
    input: Option<DriverInput>,
}

impl CpalBackend {
    /// Opens the default output device. No sound is produced until [`AudioBackend::start`].
    pub fn new() -> Result<Self, AudioError> {
        Self::open_output(None)
    }

    /// Opens an output device by its name, or the default one.
    pub fn open_output(name: Option<&str>) -> Result<Self, AudioError> {
        let host = cpal::default_host();
        let device = match name {
            Some(name) => find_output(&host, name)?,
            None => host
                .default_output_device()
                .ok_or(AudioError::DeviceNotFound)?,
        };
        let supported = device
            .default_output_config()
            .map_err(|e| stream_error(&e))?;
        Ok(Self::with_device(&host, device, supported))
    }

    /// Wraps a device of any cpal host, using the given configuration.
    pub(super) fn with_device(
        host: &cpal::Host,
        device: cpal::Device,
        supported: cpal::SupportedStreamConfig,
    ) -> Self {
        let supported_buffer = *supported.buffer_size();
        let name = name_of(&device);
        let (buffer_size, buffer_frames) = initial_buffer(supported_buffer);
        let mut config = supported.config();
        config.buffer_size = buffer_size;

        Self {
            device,
            name,
            backend_name: host.id().name().to_owned(),
            supported_buffer,
            sample_format: supported.sample_format(),
            config,
            buffer_frames,
            running: None,
            sample_rates: Vec::new(),
            input: None,
        }
    }

    /// For a driver whose sample rate can be chosen, and which has an input of its own.
    #[cfg(all(windows, feature = "asio"))]
    pub(super) fn with_input(self, sample_rates: Vec<u32>, input: DriverInput) -> Self {
        Self {
            sample_rates,
            input: Some(input),
            ..self
        }
    }

    /// Builds and starts the streams with `buffer_size`: that of the output, and if the driver has an input,
    /// that as well. A driver that cannot do both at a time still plays. On failure the callback is handed
    /// back so that the caller can try another size.
    fn open(
        &mut self,
        buffer_size: BufferSize,
        callback: AudioCallback,
    ) -> Result<(), (AudioError, Option<AudioCallback>)> {
        let config = StreamConfig {
            buffer_size,
            ..self.config
        };
        let device = &self.device;
        // Before the output, so that it gets each buffer first.
        let input = self.input.as_mut();
        let has_input = input.is_some_and(|input| input.open(device, config));
        let result = match self.open_output_stream(buffer_size, callback) {
            Err((error, Some(callback))) if has_input => {
                self.close_input(None);
                let result = self.open_output_stream(buffer_size, callback);
                if result.is_ok() {
                    self.close_input(Some(error));
                }
                result
            }
            result => result,
        };
        if result.is_err() {
            self.close_input(None);
        }
        result
    }

    /// `problem` is why the input stays closed while the output plays.
    fn close_input(&mut self, problem: Option<AudioError>) {
        if let Some(input) = &mut self.input {
            input.close(problem);
        }
    }

    fn open_output_stream(
        &mut self,
        buffer_size: BufferSize,
        callback: AudioCallback,
    ) -> Result<(), (AudioError, Option<AudioCallback>)> {
        let config = StreamConfig {
            buffer_size,
            ..self.config
        };
        let (return_to, returned) = mpsc::channel();
        let failure = Arc::new(AtomicU8::new(FAILURE_NONE));
        let callback = ReturnOnDrop {
            callback: Some(callback),
            return_to,
            failure: Arc::clone(&failure),
        };
        let device = &self.device;
        let flag = Arc::clone(&failure);

        let result = match self.sample_format {
            SampleFormat::F32 => build_f32(device, config, callback, flag),
            SampleFormat::I16 => build_converted::<i16>(device, config, callback, flag),
            SampleFormat::I24 => build_converted::<cpal::I24>(device, config, callback, flag),
            SampleFormat::I32 => build_converted::<i32>(device, config, callback, flag),
            SampleFormat::F64 => build_converted::<f64>(device, config, callback, flag),
            other => Err(cpal::Error::with_message(
                ErrorKind::UnsupportedConfig,
                format!("sample format {other} is not supported"),
            )),
        }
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
        self.close_input(None);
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
        self.close_input(None);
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
        self.close_input(None);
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
            sample_rates: self.sample_rates.clone(),
            driver_inputs: self.input.as_ref().map(DriverInput::channels),
        }
    }

    fn set_input_callback(&mut self, callback: InputCallback) {
        if let Some(input) = &mut self.input {
            input.set_callback(callback);
        }
    }

    fn input_problem(&self) -> Option<AudioError> {
        self.input.as_ref().and_then(DriverInput::problem)
    }
}

/// Builds a stream for a device that takes `f32` samples directly.
fn build_f32(
    device: &cpal::Device,
    config: StreamConfig,
    mut callback: ReturnOnDrop,
    failure: Arc<AtomicU8>,
) -> Result<cpal::Stream, cpal::Error> {
    device.build_output_stream(
        config,
        move |out: &mut [f32], _: &cpal::OutputCallbackInfo| callback.call(out),
        flag_failure(failure),
        None,
    )
}

/// Builds a stream for a device that needs another sample format.
fn build_converted<T: SizedSample + FromSample<f32> + 'static>(
    device: &cpal::Device,
    config: StreamConfig,
    mut callback: ReturnOnDrop,
    failure: Arc<AtomicU8>,
) -> Result<cpal::Stream, cpal::Error> {
    // Whole frames, so that a buffer is never split in the middle of one.
    let mut scratch = vec![0.0; CONVERSION_FRAMES * usize::from(config.channels)];
    device.build_output_stream(
        config,
        move |out: &mut [T], _: &cpal::OutputCallbackInfo| {
            render_converted(|block| callback.call(block), &mut scratch, out);
        },
        flag_failure(failure),
        None,
    )
}

/// Fills `out` by rendering `f32` blocks into `scratch` and converting them.
///
/// Runs on the audio thread: it does not allocate, lock, perform I/O or panic.
pub fn render_converted<T: FromSample<f32>>(
    mut render: impl FnMut(&mut [f32]),
    scratch: &mut [f32],
    out: &mut [T],
) {
    for block in out.chunks_mut(scratch.len().max(1)) {
        // At most `scratch.len()`, so this only fails for an empty scratch buffer.
        let Some(rendered) = scratch.get_mut(..block.len()) else {
            return;
        };
        render(rendered);
        for (sample, value) in block.iter_mut().zip(rendered) {
            *sample = T::from_sample_(*value);
        }
    }
}

/// An error callback. It may run on the audio thread, so it only sets a flag.
pub(super) fn flag_failure(failure: Arc<AtomicU8>) -> impl FnMut(cpal::Error) + Send + 'static {
    move |error| {
        if let Some(code) = failure_code(error.kind()) {
            failure.store(code, Ordering::Relaxed);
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
    failure: Arc<AtomicU8>,
}

impl ReturnOnDrop {
    fn call(&mut self, out: &mut [f32]) {
        // Still being called, so an earlier error did not end the stream. ASIO4ALL,
        // for one, asks for a reset right after every start but plays on without it.
        self.failure.store(FAILURE_NONE, Ordering::Relaxed);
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

pub(super) const FAILURE_NONE: u8 = 0;
pub(super) const FAILURE_DEVICE_LOST: u8 = 1;
const FAILURE_OTHER: u8 = 2;

/// Classifies an asynchronous stream error. `None` means that the stream plays on.
fn failure_code(kind: ErrorKind) -> Option<u8> {
    match kind {
        ErrorKind::DeviceChanged | ErrorKind::Xrun | ErrorKind::RealtimeDenied => None,
        ErrorKind::DeviceNotAvailable => Some(FAILURE_DEVICE_LOST),
        _ => Some(FAILURE_OTHER),
    }
}

pub(super) fn stream_error(error: &cpal::Error) -> AudioError {
    match error.kind() {
        ErrorKind::DeviceNotAvailable => AudioError::DeviceNotFound,
        _ => AudioError::StreamError(error.to_string()),
    }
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
pub(super) fn supports_buffer(supported: SupportedBufferSize, frames: u32) -> bool {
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
pub(super) mod tests {
    use super::*;
    use std::time::Instant;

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
    fn outputs_with_the_same_name_get_numbers() {
        let names = |names: &[&str]| tell_apart(names.iter().map(|name| (*name).to_owned()));
        assert_eq!(names(&["A", "B"]), ["A", "B"]);
        assert_eq!(names(&["A", "A", "B", "A"]), ["A", "A (2)", "B", "A (3)"]);
        assert_eq!(names(&["A (2)", "A", "A"]), ["A (2)", "A", "A (3)"]);
    }

    /// Lists them whether there are any or not, and does not make up any others.
    #[test]
    fn unknown_outputs_are_not_found() {
        for kind in BackendKind::ALL {
            let outputs = SystemBackends.outputs(*kind);
            let name = "No device has this name";
            assert!(
                !outputs
                    .iter()
                    .any(|output| output.is_empty() || output == name)
            );
            // An ASIO driver would have to be loaded for this.
            if *kind == BackendKind::Wasapi {
                let error = SystemBackends.open(*kind, Some(name), None).err();
                assert!(error.is_some_and(|error| error != AudioError::DeviceNotFound));
            }
        }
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
            failure: Arc::new(AtomicU8::new(FAILURE_NONE)),
        };
        drop(guard);
        let mut out = [0.0; 4];
        returned.try_recv().expect("callback returned")(&mut out);
        assert_eq!(out, [0.5; 4]);
    }

    #[test]
    fn only_errors_that_end_the_stream_count_as_failures() {
        let failure = Arc::new(AtomicU8::new(FAILURE_NONE));
        let mut on_error = flag_failure(Arc::clone(&failure));
        let mut callback = ReturnOnDrop {
            callback: Some(Box::new(|out| out.fill(0.0))),
            return_to: mpsc::channel().0,
            failure: Arc::clone(&failure),
        };

        on_error(cpal::Error::new(ErrorKind::StreamInvalidated));
        assert_eq!(failure.load(Ordering::Relaxed), FAILURE_OTHER);
        callback.call(&mut [0.0; 4]);
        assert_eq!(failure.load(Ordering::Relaxed), FAILURE_NONE);
    }

    #[test]
    fn converts_across_several_blocks() {
        let mut next = 0.0;
        let render = |block: &mut [f32]| {
            for sample in block {
                *sample = next;
                next += 0.25;
            }
        };
        let mut out = [0_i16; 4];
        render_converted(render, &mut [0.0; 2], &mut out);
        assert_eq!(out, [0, 8_192, 16_384, 24_576]);
    }

    /// Run with `cargo test -p rustystudio-io -- --ignored`. Plays silence.
    #[test]
    #[ignore = "needs an audio output device"]
    fn real_device_survives_rebuilds_and_restarts() {
        exercise_device(&mut CpalBackend::new().unwrap());
    }

    /// Plays silence through every output that is connected, one after the other.
    #[test]
    #[ignore = "needs an audio output device"]
    fn every_real_output_can_be_opened_by_its_name() {
        let outputs = SystemBackends.outputs(BackendKind::Wasapi);
        assert!(!outputs.is_empty());
        for name in outputs {
            let mut backend = CpalBackend::open_output(Some(&name)).unwrap();
            println!("{:?}", backend.device_info());
            backend.start(Box::new(|out| out.fill(0.0))).unwrap();
            backend.stop().unwrap();
        }
    }

    pub(in crate::audio) fn exercise_device(backend: &mut dyn AudioBackend) {
        use std::sync::atomic::AtomicUsize;

        let calls = Arc::new(AtomicUsize::new(0));
        let make_callback = || -> AudioCallback {
            let calls = Arc::clone(&calls);
            Box::new(move |out| {
                out.fill(0.0);
                calls.fetch_add(1, Ordering::Relaxed);
            })
        };
        let assert_running = || {
            // Several calls, so that the stream keeps running rather than starting
            // once. Drivers may take a few hundred milliseconds to begin.
            let target = calls.load(Ordering::Relaxed) + 20;
            let deadline = Instant::now() + Duration::from_secs(3);
            while calls.load(Ordering::Relaxed) < target {
                assert!(Instant::now() < deadline, "no callbacks");
                std::thread::sleep(Duration::from_millis(10));
            }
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
