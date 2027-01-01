//! Audio input: the [`InputBackend`] trait, its cpal implementation, and the queue that takes the
//! samples to the audio callback.
//!
//! ```text
//!  input device                                              output device
//!  ────────────                                              ─────────────
//!  callback ─▶ InputSender ──rtrb, mono samples──▶ InputReceiver ─▶ audio callback
//!              mixes the channels                  fills one block after the other
//! ```
//!
//! The two callbacks run on different threads, and neither waits for the other. If the queue is full,
//! new samples are dropped. If it is empty, silence takes the place of what is missing. Both are
//! counted, see [`Telemetry`](rustystudio_core::message::Telemetry).
//!
//! # Two streams
//!
//! The input and the output are streams of their own, which are opened and closed separately:
//!
//! - **Only the output is opened again**, for example because the user chooses another one. The queue
//!   stays, and so does the input stream with its sender. The receiver goes along with everything else
//!   that the audio callback borrows from the [`PlaybackEngine`](super::PlaybackEngine). What has
//!   arrived in the meantime is thrown away.
//! - **The input is opened**, because the user chooses one, or because the output has another sample rate
//!   or buffer size now. There is a new queue. The sender goes to the new input stream, and the receiver
//!   to the audio callback, which gives the old one back. Playback is not interrupted.
//!
//! With an ASIO driver, there is only one way: the input comes from the same [driver](DriverInput) as the
//! output, and both are opened and closed together, with one sample rate and one buffer size. The queue is
//! the same, but there is nothing to wait for and no drift, because the driver calls both callbacks on the same
//! thread, one right after the other.
//!
//! # Waiting
//!
//! Buffers of the input do not arrive like clockwork. If the output always took the last one, the next
//! one would only have to be a little late for a gap, right in the middle of a recording. So it begins
//! once there is one more, and that one stays in the queue, as a reserve. The price is that the input is
//! heard one buffer later.
//!
//! # Drift
//!
//! Different devices have different clocks, even if both claim to run at 48 kHz. One of them is always
//! a little faster, so sooner or later there is a sample too many or too few. Nothing makes up for that
//! in version 0.2: there is no resampling, and every now and then there may be a click. The input and
//! output of the same device usually share a clock, so that is what we recommend.
//!
//! If samples pile up in the queue, either because of that or because the output has stumbled, the delay
//! would grow and never get shorter again. So the receiver skips the oldest ones as soon as there are
//! more than two buffers left over, apart from the reserve. They count as dropped.

use std::sync::atomic::{AtomicU8, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, ErrorKind, FromSample, SampleFormat, SizedSample, StreamConfig,
    SupportedBufferSize, SupportedStreamConfig,
};
use rustystudio_core::input::InputDeviceInfo;
use rustystudio_core::mixer::MAX_BLOCK_FRAMES;

use super::AudioError;
use super::backend::{
    CALLBACK_RETURN_TIMEOUT, CONVERSION_FRAMES, FAILURE_DEVICE_LOST, FAILURE_NONE, flag_failure,
    name_of, supports_buffer, tell_apart,
};

/// How many of the largest buffers there is room for in the queue.
const QUEUE_BUFFERS: usize = 4;

/// Gets every buffer of an input device: interleaved samples of all channels. Runs on a thread of the
/// device, so it must not allocate, lock, perform I/O or panic.
pub type InputCallback = Box<dyn FnMut(&[f32]) + Send>;

/// An audio input device.
pub trait InputBackend {
    /// Opens the input stream and starts calling `callback`. Fails if the device does not support the
    /// sample rate.
    fn start(&mut self, sample_rate: u32, callback: InputCallback) -> Result<(), AudioError>;

    fn stop(&mut self);

    fn device_info(&self) -> InputDeviceInfo;

    /// The frames that the running stream delivers at a time. Zero if that is not known.
    fn buffer_frames(&self) -> u32;

    /// How many frames should always be left in the queue, in case that the next ones are late.
    fn reserve(&self) -> u32 {
        self.buffer_frames()
    }

    /// What has ended the stream since it was started, such as a device that was unplugged.
    fn failure(&self) -> Option<AudioError>;
}

/// How often something has happened, for display.
#[derive(Default)]
struct Counters {
    /// Samples that were missing.
    underruns: AtomicU32,
    /// Samples that got lost.
    dropped: AtomicU32,
    /// The length of the latest buffer of the input, in frames.
    buffer: AtomicUsize,
}

/// The queue from an input device to the audio callback. It has room for several of the largest
/// buffers of either, given in frames.
pub fn input_channel(input_frames: u32, output_frames: u32) -> (InputSender, InputReceiver) {
    let largest = input_frames.max(output_frames) as usize;
    let (sender, receiver) = rtrb::RingBuffer::new(QUEUE_BUFFERS * largest.max(MAX_BLOCK_FRAMES));
    let counters = Arc::<Counters>::default();
    (
        InputSender {
            samples: sender,
            counters: Arc::clone(&counters),
        },
        InputReceiver {
            samples: receiver,
            counters,
            reserve: 0,
            has_begun: false,
        },
    )
}

/// The end of the queue in the callback of the input device. Its methods do not allocate, lock, wait or
/// panic.
pub struct InputSender {
    samples: rtrb::Producer<f32>,
    counters: Arc<Counters>,
}

impl InputSender {
    /// Mixes the channels of a buffer to one and sends it. What does not fit is dropped and counted.
    pub fn send(&mut self, buffer: &[f32], channels: u16) {
        let channels = usize::from(channels).max(1);
        let frames = buffer.chunks_exact(channels);
        self.counters.buffer.store(frames.len(), Ordering::Relaxed);
        let mut dropped = 0;
        for frame in frames {
            if self.samples.push(mix(frame)).is_err() {
                dropped += 1;
            }
        }
        if dropped > 0 {
            self.counters.dropped.fetch_add(dropped, Ordering::Relaxed);
        }
    }

    /// Stands in for a device in tests.
    pub fn inject(&mut self, samples: &[f32]) {
        self.send(samples, 1);
    }
}

/// The average of all channels, so that it is never louder than the loudest one.
fn mix(frame: &[f32]) -> f32 {
    frame.iter().sum::<f32>() / frame.len().max(1) as f32
}

/// The end of the queue in the audio callback. Its methods do not allocate, lock, wait or panic.
pub struct InputReceiver {
    samples: rtrb::Consumer<f32>,
    counters: Arc<Counters>,
    /// See [`keep`](Self::keep).
    reserve: usize,
    /// Whether enough has arrived to begin. Nothing is missing before that.
    has_begun: bool,
}

impl InputReceiver {
    /// Begins once there is a reserve of so many samples, see the [module](self).
    pub fn keep(&mut self, reserve: u32) {
        // There has to be some room left, or it would never begin.
        let most = self.samples.buffer().capacity() / 2;
        self.reserve = most.min(reserve as usize);
    }

    /// Skips what is too old, see the [module](self). To be called once before each buffer of the output,
    /// with its length.
    pub fn skip_old(&mut self, frames: usize) {
        let buffer = self.counters.buffer.load(Ordering::Relaxed).max(frames);
        let waiting = self.samples.slots();
        if waiting > frames + self.reserve + 2 * buffer {
            self.skip(waiting - frames - buffer);
        }
    }

    /// Fills a block with the next samples, and with silence once there are none left.
    pub fn receive(&mut self, block: &mut [f32]) {
        if !self.has_begun && self.samples.slots() < self.reserve + 1 {
            return block.fill(0.0);
        }
        let (received, missing) = self.samples.pop_partial_slice(block);
        self.has_begun |= !received.is_empty();
        missing.fill(0.0);
        if self.has_begun && !missing.is_empty() {
            let missing = u32::try_from(missing.len()).unwrap_or(u32::MAX);
            self.counters
                .underruns
                .fetch_add(missing, Ordering::Relaxed);
        }
    }

    /// Throws everything away that has arrived so far. That is not counted, because nobody was there to
    /// hear it.
    pub fn clear(&mut self) {
        if let Ok(chunk) = self.samples.read_chunk(self.samples.slots()) {
            chunk.commit_all();
        }
        self.has_begun = false;
    }

    fn skip(&mut self, count: usize) {
        if let Ok(chunk) = self.samples.read_chunk(count) {
            chunk.commit_all();
            let count = u32::try_from(count).unwrap_or(u32::MAX);
            self.counters.dropped.fetch_add(count, Ordering::Relaxed);
        }
    }

    /// Whether the input stream still exists.
    pub fn is_connected(&self) -> bool {
        !self.samples.is_abandoned()
    }

    /// How many samples were missing so far.
    pub fn underruns(&self) -> u32 {
        self.counters.underruns.load(Ordering::Relaxed)
    }

    /// How many samples got lost so far.
    pub fn dropped(&self) -> u32 {
        self.counters.dropped.load(Ordering::Relaxed)
    }
}

/// All input devices of the platform's default host that can be used, with a different name for each.
pub fn list_input_devices() -> Vec<InputDeviceInfo> {
    let devices = named_devices(&cpal::default_host()).unwrap_or_default();
    let infos = devices.into_iter().filter_map(|(device, name)| {
        let config = device.default_input_config().ok()?;
        Some(info(name, &config))
    });
    infos.collect()
}

fn named_devices(host: &cpal::Host) -> Result<Vec<(cpal::Device, String)>, AudioError> {
    let devices = host.input_devices().map_err(|error| input_error(&error))?;
    let devices: Vec<cpal::Device> = devices.collect();
    let names = tell_apart(devices.iter().map(name_of));
    Ok(devices.into_iter().zip(names).collect())
}

fn info(name: String, config: &SupportedStreamConfig) -> InputDeviceInfo {
    InputDeviceInfo {
        name,
        channels: config.channels(),
        default_sample_rate: config.sample_rate(),
    }
}

/// Listens to an input device of the platform's default host, which is WASAPI on Windows.
pub struct CpalInput {
    device: cpal::Device,
    info: InputDeviceInfo,
    /// The size of the buffers to ask for.
    wanted_frames: u32,
    buffer_frames: u32,
    running: Option<RunningStream>,
}

struct RunningStream {
    /// Only here to be dropped, which closes it.
    _stream: cpal::Stream,
    failure: Arc<AtomicU8>,
}

impl CpalInput {
    /// Finds an input device by the name that [`list_input_devices`] has given it, or the default one.
    ///
    /// `buffer_frames` should be the size of the output's buffers. If the device does not support that,
    /// or does not say what it supports, its own default is used. WASAPI always uses its own in shared
    /// mode, which is the same as that of the output.
    pub fn new(name: Option<&str>, buffer_frames: u32) -> Result<Self, AudioError> {
        let host = cpal::default_host();
        let (device, name) = match name {
            Some(name) => {
                let mut devices = named_devices(&host)?.into_iter();
                let found = devices.find(|(_, known)| known == name);
                found.ok_or(AudioError::InputNotFound)?
            }
            None => {
                let device = host.default_input_device();
                let device = device.ok_or(AudioError::InputNotFound)?;
                let name = name_of(&device);
                (device, name)
            }
        };
        let config = device
            .default_input_config()
            .map_err(|error| input_error(&error))?;
        Ok(Self {
            info: info(name, &config),
            device,
            wanted_frames: buffer_frames,
            buffer_frames: 0,
            running: None,
        })
    }

    /// The configuration for a sample rate: that of the system if it fits, or else the first one with the
    /// same number of channels.
    fn config_for(&self, sample_rate: u32) -> Result<SupportedStreamConfig, AudioError> {
        let default = self
            .device
            .default_input_config()
            .map_err(|error| input_error(&error))?;
        if default.sample_rate() == sample_rate {
            return Ok(default);
        }
        let configs = self
            .device
            .supported_input_configs()
            .map_err(|error| input_error(&error))?;
        configs
            .filter(|config| config.channels() == default.channels())
            .filter(|config| is_supported(config.sample_format()))
            .find_map(|config| config.try_with_sample_rate(sample_rate))
            .ok_or(AudioError::InputSampleRateNotSupported {
                wanted: sample_rate,
                default: default.sample_rate(),
            })
    }
}

fn is_supported(format: SampleFormat) -> bool {
    matches!(
        format,
        SampleFormat::F32
            | SampleFormat::I16
            | SampleFormat::I24
            | SampleFormat::I32
            | SampleFormat::F64
    )
}

impl InputBackend for CpalInput {
    fn start(&mut self, sample_rate: u32, callback: InputCallback) -> Result<(), AudioError> {
        self.stop();
        let supported = self.config_for(sample_rate)?;
        let format = supported.sample_format();
        let config = StreamConfig {
            buffer_size: buffer_size(*supported.buffer_size(), self.wanted_frames),
            ..supported.config()
        };
        let failure = Arc::new(AtomicU8::new(FAILURE_NONE));
        let flag = Arc::clone(&failure);
        let stream = start_stream(&self.device, format, config, callback, flag)
            .map_err(|error| input_error(&error))?;
        self.info.channels = config.channels;
        self.buffer_frames = match (stream.buffer_size(), config.buffer_size) {
            (Ok(frames), _) | (Err(_), BufferSize::Fixed(frames)) => frames,
            (Err(_), BufferSize::Default) => 0,
        };
        self.running = Some(RunningStream {
            _stream: stream,
            failure,
        });
        Ok(())
    }

    fn stop(&mut self) {
        self.running = None;
    }

    fn device_info(&self) -> InputDeviceInfo {
        self.info.clone()
    }

    fn buffer_frames(&self) -> u32 {
        self.buffer_frames
    }

    fn failure(&self) -> Option<AudioError> {
        let failure = &self.running.as_ref()?.failure;
        match failure.load(Ordering::Relaxed) {
            FAILURE_NONE => None,
            FAILURE_DEVICE_LOST => Some(AudioError::InputNotFound),
            _ => Some(AudioError::InputError(
                "the stream failed while running".into(),
            )),
        }
    }
}

/// The input of the driver that plays, which cannot be used without its output.
///
/// It gets its callback before the streams are opened, and keeps it when they are opened again, for example
/// with another buffer size. So the queue behind it stays the same.
pub(super) struct DriverInput {
    channels: u16,
    format: SampleFormat,
    /// While no stream has it.
    callback: Option<InputCallback>,
    running: Option<DriverStream>,
    problem: Option<AudioError>,
}

struct DriverStream {
    stream: cpal::Stream,
    returned: mpsc::Receiver<InputCallback>,
}

impl DriverInput {
    /// Uses all input channels of the driver. It may have none at all.
    #[cfg(all(windows, feature = "asio"))]
    pub fn new(device: &cpal::Device) -> Self {
        let config = device.default_input_config();
        let (channels, format) = config.map_or((0, SampleFormat::F32), |config| {
            (config.channels(), config.sample_format())
        });
        Self {
            channels,
            format,
            callback: None,
            running: None,
            problem: None,
        }
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// Why it is not open, although it could be.
    pub fn problem(&self) -> Option<AudioError> {
        self.problem.clone()
    }

    pub fn set_callback(&mut self, callback: InputCallback) {
        self.callback = Some(callback);
    }

    /// Opens the stream with the sample rate and buffer size of `config`. False if that is not possible, or
    /// if nobody wants to listen.
    pub fn open(&mut self, device: &cpal::Device, config: StreamConfig) -> bool {
        self.close(None);
        if self.channels == 0 {
            return false;
        }
        let Some(callback) = self.callback.take() else {
            return false;
        };
        let (return_to, returned) = mpsc::channel();
        let mut lent = LentCallback {
            callback: Some(callback),
            return_to,
        };
        let config = StreamConfig {
            channels: self.channels,
            ..config
        };
        let callback = Box::new(move |buffer: &[f32]| lent.call(buffer));
        // If the driver fails, that is noticed by the output.
        let failure = Arc::new(AtomicU8::new(FAILURE_NONE));
        match start_stream(device, self.format, config, callback, failure) {
            Ok(stream) => {
                self.running = Some(DriverStream { stream, returned });
                true
            }
            Err(error) => {
                self.problem = Some(input_error(&error));
                self.callback = returned.recv_timeout(CALLBACK_RETURN_TIMEOUT).ok();
                false
            }
        }
    }

    /// Closes the stream if there is one. `problem` is why it cannot stay open.
    pub fn close(&mut self, problem: Option<AudioError>) {
        self.problem = problem;
        if let Some(DriverStream { stream, returned }) = self.running.take() {
            drop(stream);
            self.callback = returned.recv_timeout(CALLBACK_RETURN_TIMEOUT).ok();
        }
    }
}

/// Owns the callback while a stream runs, and sends it back when that is closed, like
/// `ReturnOnDrop` for the output.
struct LentCallback {
    callback: Option<InputCallback>,
    return_to: mpsc::Sender<InputCallback>,
}

impl LentCallback {
    /// Runs on the audio thread: it does not allocate, lock, perform I/O or panic.
    fn call(&mut self, buffer: &[f32]) {
        if let Some(callback) = &mut self.callback {
            callback(buffer);
        }
    }
}

impl Drop for LentCallback {
    // Runs when the stream is closed, never on the audio thread.
    fn drop(&mut self) {
        if let Some(callback) = self.callback.take() {
            // Fails if nobody wants it back, in which case it is dropped.
            let _ = self.return_to.send(callback);
        }
    }
}

/// The size to ask for. Without knowing the limits, asking for one could fail.
fn buffer_size(supported: SupportedBufferSize, wanted: u32) -> BufferSize {
    match supported {
        SupportedBufferSize::Range { .. } if supports_buffer(supported, wanted) => {
            BufferSize::Fixed(wanted)
        }
        _ => BufferSize::Default,
    }
}

/// Builds a stream for a device with any format that can be converted, and starts it.
fn start_stream(
    device: &cpal::Device,
    format: SampleFormat,
    config: StreamConfig,
    callback: InputCallback,
    failure: Arc<AtomicU8>,
) -> Result<cpal::Stream, cpal::Error> {
    let stream = match format {
        SampleFormat::F32 => build_f32(device, config, callback, failure),
        SampleFormat::I16 => build_converted::<i16>(device, config, callback, failure),
        SampleFormat::I24 => build_converted::<cpal::I24>(device, config, callback, failure),
        SampleFormat::I32 => build_converted::<i32>(device, config, callback, failure),
        SampleFormat::F64 => build_converted::<f64>(device, config, callback, failure),
        other => Err(cpal::Error::with_message(
            ErrorKind::UnsupportedConfig,
            format!("sample format {other} is not supported"),
        )),
    }?;
    stream.play()?;
    Ok(stream)
}

/// Builds a stream for a device that delivers `f32` samples.
fn build_f32(
    device: &cpal::Device,
    config: StreamConfig,
    mut callback: InputCallback,
    failure: Arc<AtomicU8>,
) -> Result<cpal::Stream, cpal::Error> {
    let running = Arc::clone(&failure);
    device.build_input_stream(
        config,
        move |buffer: &[f32], _: &cpal::InputCallbackInfo| {
            // An earlier error did not end the stream, see `ReturnOnDrop::call`.
            running.store(FAILURE_NONE, Ordering::Relaxed);
            callback(buffer);
        },
        flag_failure(failure),
        None,
    )
}

/// Builds a stream for a device with another sample format.
fn build_converted<T: SizedSample + 'static>(
    device: &cpal::Device,
    config: StreamConfig,
    mut callback: InputCallback,
    failure: Arc<AtomicU8>,
) -> Result<cpal::Stream, cpal::Error>
where
    f32: FromSample<T>,
{
    let running = Arc::clone(&failure);
    // Whole frames, so that a buffer is never split in the middle of one.
    let mut scratch = vec![0.0; CONVERSION_FRAMES * usize::from(config.channels)];
    device.build_input_stream(
        config,
        move |buffer: &[T], _: &cpal::InputCallbackInfo| {
            running.store(FAILURE_NONE, Ordering::Relaxed);
            capture_converted(&mut callback, &mut scratch, buffer);
        },
        flag_failure(failure),
        None,
    )
}

/// Passes a buffer on as `f32` samples, in several parts if it is longer than `scratch`.
///
/// Runs on the thread of the device: it does not allocate, lock, perform I/O or panic.
fn capture_converted<T: Copy>(mut callback: impl FnMut(&[f32]), scratch: &mut [f32], buffer: &[T])
where
    f32: FromSample<T>,
{
    for block in buffer.chunks(scratch.len().max(1)) {
        // At most `scratch.len()`, so this only fails for an empty scratch buffer.
        let Some(converted) = scratch.get_mut(..block.len()) else {
            return;
        };
        for (to, from) in converted.iter_mut().zip(block) {
            *to = f32::from_sample_(*from);
        }
        callback(converted);
    }
}

fn input_error(error: &cpal::Error) -> AudioError {
    match error.kind() {
        ErrorKind::DeviceNotAvailable => AudioError::InputNotFound,
        ErrorKind::DeviceBusy => {
            AudioError::InputError("the device is in use by another program".into())
        }
        ErrorKind::PermissionDenied => AudioError::InputError(
            "the system does not let RustyStudio use the microphone, see its privacy settings"
                .into(),
        ),
        _ => AudioError::InputError(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// Everything that is in the queue.
    fn received(receiver: &mut InputReceiver) -> Vec<f32> {
        let mut samples = vec![0.0; receiver.samples.slots()];
        receiver.receive(&mut samples);
        samples
    }

    #[test]
    fn channels_are_mixed_to_their_average() {
        let mixed = |channels, buffer: &[f32]| {
            let (mut sender, mut receiver) = input_channel(0, 0);
            sender.send(buffer, channels);
            received(&mut receiver)
        };
        assert_eq!(mixed(1, &[0.1, -0.2, 0.3]), [0.1, -0.2, 0.3]);
        assert_eq!(mixed(2, &[0.5, 0.25, -1.0, 1.0]), [0.375, 0.0]);
        assert_eq!(
            mixed(4, &[1.0, 0.0, 0.0, 0.0, 0.5, 0.5, 0.5, 0.5]),
            [0.25, 0.5]
        );
        // Never louder than what comes in.
        assert_eq!(mixed(8, &[1.0; 16]), [1.0, 1.0]);
        // Whatever a device says, nothing fails.
        assert_eq!(mixed(2, &[0.5, 0.5, 0.7]), [0.5]);
        assert_eq!(mixed(0, &[0.5]), [0.5]);
        assert_eq!(mixed(2, &[]), Vec::<f32>::new());
    }

    #[test]
    fn a_full_queue_drops_new_samples_and_counts_them() {
        let (mut sender, mut receiver) = input_channel(0, 0);
        let capacity = QUEUE_BUFFERS * MAX_BLOCK_FRAMES;
        sender.inject(&vec![0.5; capacity - 1]);
        assert_eq!(receiver.dropped(), 0);
        sender.inject(&[0.1, 0.2, 0.3]);
        assert_eq!(receiver.dropped(), 2);
        let samples = received(&mut receiver);
        assert_eq!((samples.len(), samples.last()), (capacity, Some(&0.1)));
        // There is room again.
        sender.inject(&[0.4]);
        assert_eq!(received(&mut receiver), [0.4]);
        assert_eq!((receiver.dropped(), receiver.underruns()), (2, 0));
    }

    #[test]
    fn the_queue_has_room_for_large_buffers() {
        for (input, output, expected) in [(64, 128, 4_096), (4_800, 480, 19_200), (1, 2_048, 8_192)]
        {
            let (sender, _) = input_channel(input, output);
            assert_eq!(sender.samples.buffer().capacity(), expected);
        }
    }

    #[test]
    fn missing_samples_are_silent_and_counted() {
        let (mut sender, mut receiver) = input_channel(0, 0);
        let mut block = [9.0; 4];
        // The device has not begun yet, which is nothing to worry about.
        receiver.receive(&mut block);
        assert_eq!((block, receiver.underruns()), ([0.0; 4], 0));
        sender.inject(&[0.1, 0.2, 0.3, 0.4, 0.5]);
        receiver.receive(&mut block);
        assert_eq!((block, receiver.underruns()), ([0.1, 0.2, 0.3, 0.4], 0));
        receiver.receive(&mut block);
        assert_eq!((block, receiver.underruns()), ([0.5, 0.0, 0.0, 0.0], 3));
        receiver.receive(&mut block);
        assert_eq!((block, receiver.underruns()), ([0.0; 4], 7));
    }

    /// A buffer that is late does not leave a gap, once there is a reserve.
    #[test]
    fn a_reserve_makes_up_for_late_buffers() {
        let (mut sender, mut receiver) = input_channel(0, 0);
        receiver.keep(4);
        let next = |receiver: &mut InputReceiver| {
            let mut block = [9.0; 4];
            receiver.receive(&mut block);
            block
        };
        assert_eq!(next(&mut receiver), [0.0; 4]);
        sender.inject(&[1.0; 4]);
        assert_eq!(next(&mut receiver), [0.0; 4]);
        sender.inject(&[2.0; 4]);
        assert_eq!(next(&mut receiver), [1.0; 4]);
        // The next one is late.
        assert_eq!(next(&mut receiver), [2.0; 4]);
        sender.inject(&[3.0; 4]);
        sender.inject(&[4.0; 4]);
        assert_eq!(next(&mut receiver), [3.0; 4]);
        assert_eq!((receiver.underruns(), receiver.dropped()), (0, 0));
        // The same after the output was opened again.
        receiver.clear();
        sender.inject(&[5.0; 4]);
        assert_eq!(next(&mut receiver), [0.0; 4]);
        // Whatever a device says, it begins at some point.
        receiver.keep(u32::MAX);
        sender.inject(&[6.0; 4_096]);
        assert_eq!(next(&mut receiver), [5.0; 4]);
    }

    /// The delay must not stay long after the output has stumbled.
    #[test]
    fn samples_that_are_too_old_are_skipped() {
        let (mut sender, mut receiver) = input_channel(0, 0);
        let mut block = [0.0; 100];
        // Up to two buffers may be left over.
        for value in [1.0, 2.0, 3.0] {
            sender.inject(&[value; 100]);
        }
        receiver.skip_old(100);
        assert_eq!((receiver.dropped(), receiver.samples.slots()), (0, 300));
        sender.inject(&[4.0; 100]);
        receiver.skip_old(100);
        assert_eq!((receiver.dropped(), receiver.samples.slots()), (200, 200));
        receiver.receive(&mut block);
        assert_eq!(block, [3.0; 100]);

        // Many short output buffers for one long one of the input are normal.
        receiver.clear();
        sender.inject(&[1.0; 960]);
        receiver.skip_old(64);
        assert_eq!((receiver.dropped(), receiver.samples.slots()), (200, 960));
        receiver.clear();
        assert_eq!((receiver.dropped(), receiver.samples.slots()), (200, 0));
    }

    #[test]
    fn notices_when_the_input_stream_is_gone() {
        let (sender, receiver) = input_channel(0, 0);
        assert!(receiver.is_connected());
        drop(sender);
        assert!(!receiver.is_connected());
    }

    #[test]
    fn asks_for_the_buffer_of_the_output_if_that_is_supported() {
        let range = SupportedBufferSize::Range { min: 64, max: 512 };
        assert_eq!(buffer_size(range, 256), BufferSize::Fixed(256));
        assert_eq!(buffer_size(range, 1_024), BufferSize::Default);
        assert_eq!(buffer_size(range, 0), BufferSize::Default);
        let unknown = SupportedBufferSize::Unknown;
        assert_eq!(buffer_size(unknown, 256), BufferSize::Default);
    }

    #[test]
    fn converts_across_several_blocks() {
        let mut parts = Vec::new();
        let buffer = [0_i16, 8_192, 16_384, -16_384, -32_768];
        capture_converted(|part| parts.push(part.to_vec()), &mut [0.0; 2], &buffer);
        assert_eq!(parts, [vec![0.0, 0.25], vec![0.5, -0.5], vec![-1.0]]);
        capture_converted(|_| panic!("nothing fits"), &mut [], &buffer);
    }

    #[test]
    fn unknown_inputs_are_not_found() {
        let name = "No device has this name";
        assert!(list_input_devices().iter().all(|info| info.name != name));
        let error = CpalInput::new(Some(name), 480).err();
        assert!(error.is_some_and(|error| !error.to_string().is_empty()));
    }

    /// Listens to every input that is connected, one after the other, for half a second. Nothing of it
    /// is kept but its level.
    #[test]
    #[ignore = "needs an audio input device"]
    fn every_real_input_delivers_samples() {
        let inputs = list_input_devices();
        assert!(!inputs.is_empty());
        for info in inputs {
            let mut input = CpalInput::new(Some(&info.name), 480).unwrap();
            let wrong = input.start(12_345, Box::new(|_| {}));
            let expected = AudioError::InputSampleRateNotSupported {
                wanted: 12_345,
                default: info.default_sample_rate,
            };
            assert_eq!(wrong, Err(expected));

            let (mut sender, mut receiver) = input_channel(480, 480);
            let channels = input.device_info().channels;
            let callback = Box::new(move |buffer: &[f32]| sender.send(buffer, channels));
            input.start(info.default_sample_rate, callback).unwrap();
            let start = Instant::now();
            let (mut frames, mut peak) = (0, 0.0_f32);
            while start.elapsed() < Duration::from_millis(500) {
                std::thread::sleep(Duration::from_millis(5));
                let samples = received(&mut receiver);
                frames += samples.len();
                peak = samples.iter().fold(peak, |peak, s| peak.max(s.abs()));
            }
            let buffer = input.buffer_frames();
            println!("{info:?}: {frames} frames, {buffer} at a time, peak {peak}");
            assert!(frames > info.default_sample_rate as usize / 5);
            assert_eq!((receiver.dropped(), input.failure()), (0, None));
            input.stop();
            assert!(!receiver.is_connected());
        }
    }
}
