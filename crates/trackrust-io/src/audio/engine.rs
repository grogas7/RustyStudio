//! Plays a mono sample buffer through an [`AudioBackend`].
//!
//! The engine lives on the control thread. While a stream is open it talks to the audio
//! callback only through an rtrb queue, and the callback reports back through the
//! telemetry triple buffer.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use trackrust_core::message::{
    DeviceInfo, RtCommand, RtCommandReceiver, RtCommandSender, Telemetry, TelemetryWriter,
    rt_command_channel,
};

use super::{AudioBackend, AudioError};

/// Size of the preallocated mono buffer. Larger device buffers are rendered in
/// several blocks.
const BLOCK_FRAMES: usize = 1024;

/// How long to wait for a closed stream to hand the telemetry writer back.
const TELEMETRY_RETURN_TIMEOUT: Duration = Duration::from_secs(2);

/// Plays a mono source at the device sample rate.
pub struct PlaybackEngine {
    device: Box<dyn AudioBackend>,
    source: Arc<Vec<f32>>,
    state: Arc<State>,
    /// Lent to the audio callback while a stream is open.
    telemetry: Option<TelemetryWriter>,
    stream: Option<StreamLink>,
}

/// The engine's connection to the callback of an open stream.
struct StreamLink {
    commands: RtCommandSender,
    returned_telemetry: mpsc::Receiver<TelemetryWriter>,
}

/// Playback state that outlives individual streams. Only the audio callback changes
/// the playback fields while a stream is open, and only the engine does otherwise.
#[derive(Default)]
struct State {
    playhead: AtomicUsize,
    looping: AtomicBool,
    playing: AtomicBool,
    /// The bits of an `f32`.
    latency_ms: AtomicU32,
    buffer_frames: AtomicU32,
    sample_rate: AtomicU32,
}

impl State {
    fn apply(&self, command: RtCommand, source_frames: usize) {
        match command {
            RtCommand::Play => {
                // At the end, play again from the start.
                if self.playhead.load(Ordering::Relaxed) >= source_frames {
                    self.playhead.store(0, Ordering::Relaxed);
                }
                self.playing.store(true, Ordering::Relaxed);
            }
            RtCommand::Pause => self.playing.store(false, Ordering::Relaxed),
            RtCommand::Stop => {
                self.playing.store(false, Ordering::Relaxed);
                self.playhead.store(0, Ordering::Relaxed);
            }
            RtCommand::SetLoop(looping) => self.looping.store(looping, Ordering::Relaxed),
            RtCommand::Seek(frame) => {
                let frame = usize::try_from(frame).unwrap_or(usize::MAX);
                self.playhead
                    .store(frame.min(source_frames), Ordering::Relaxed);
            }
        }
    }

    fn telemetry(&self, peak: f32) -> Telemetry {
        Telemetry {
            position: self.playhead.load(Ordering::Relaxed),
            latency_ms: f32::from_bits(self.latency_ms.load(Ordering::Relaxed)),
            playing: self.playing.load(Ordering::Relaxed),
            looping: self.looping.load(Ordering::Relaxed),
            buffer_frames: self.buffer_frames.load(Ordering::Relaxed),
            sample_rate: self.sample_rate.load(Ordering::Relaxed),
            peak,
        }
    }
}

impl PlaybackEngine {
    /// Creates a paused engine. `source` is mono, at the device sample rate.
    pub fn new(
        device: Box<dyn AudioBackend>,
        source: impl Into<Arc<Vec<f32>>>,
        telemetry: TelemetryWriter,
    ) -> Self {
        let mut engine = Self {
            device,
            source: source.into(),
            state: Arc::default(),
            telemetry: Some(telemetry),
            stream: None,
        };
        engine.device_changed();
        engine
    }

    /// Opens the audio stream, which continues in the current playback state.
    pub fn start(&mut self) -> Result<(), AudioError> {
        if self.stream.is_some() {
            self.stop()?;
        }
        let telemetry = self.telemetry.take().ok_or_else(|| {
            AudioError::StreamError("the previous audio stream did not shut down".into())
        })?;
        let (commands, command_receiver) = rt_command_channel();
        let (return_telemetry, returned_telemetry) = mpsc::channel();
        let channels = usize::from(self.device.device_info().channels).max(1);
        let mut callback = EngineCallback {
            source: Arc::clone(&self.source),
            state: Arc::clone(&self.state),
            commands: command_receiver,
            telemetry: Some(telemetry),
            return_telemetry,
            channels,
            mono: vec![0.0; BLOCK_FRAMES],
        };

        let result = self
            .device
            .start(Box::new(move |out| callback.process(out)));
        self.stream = Some(StreamLink {
            commands,
            returned_telemetry,
        });
        if result.is_err() {
            self.close_link();
        }
        self.device_changed();
        result
    }

    /// Closes the audio stream. The playback state is kept for the next one.
    pub fn stop(&mut self) -> Result<(), AudioError> {
        let result = self.device.stop();
        self.close_link();
        result
    }

    /// Forwards a command to the audio callback, which applies it at the start of its
    /// next run. Without an open stream it is applied directly.
    pub fn send(&mut self, command: RtCommand) -> Result<(), AudioError> {
        match &mut self.stream {
            Some(stream) => stream
                .commands
                .push(command)
                .map_err(|_| AudioError::StreamError("the audio thread is not responding".into())),
            None if command == RtCommand::Play => {
                Err(AudioError::StreamError("no audio stream is open".into()))
            }
            None => {
                self.state.apply(command, self.source.len());
                self.publish();
                Ok(())
            }
        }
    }

    /// See [`AudioBackend::set_buffer_size`].
    pub fn set_buffer_size(&mut self, frames: u32) -> Result<(), AudioError> {
        let result = self.device.set_buffer_size(frames);
        // The rebuild failed so badly that the callback is gone.
        if matches!(&self.stream, Some(stream) if stream.commands.is_abandoned()) {
            self.close_link();
            self.state.apply(RtCommand::Pause, self.source.len());
        }
        self.device_changed();
        result
    }

    /// Reopens the stream with another source, paused at its start. The device keeps
    /// its settings.
    pub fn set_source(&mut self, source: impl Into<Arc<Vec<f32>>>) -> Result<(), AudioError> {
        self.stop()?;
        self.source = source.into();
        self.state.apply(RtCommand::Stop, self.source.len());
        self.start()
    }

    /// Closes the stream and swaps the device and source, returning the old ones.
    /// The new ones are used from the next [`start`](Self::start).
    pub(super) fn replace(
        &mut self,
        device: Box<dyn AudioBackend>,
        source: Arc<Vec<f32>>,
        position: usize,
        playing: bool,
    ) -> (Box<dyn AudioBackend>, Arc<Vec<f32>>) {
        // A device being replaced may well have failed already.
        let _ = self.stop();
        self.state.playhead.store(position, Ordering::Relaxed);
        self.state.playing.store(playing, Ordering::Relaxed);
        let old_device = std::mem::replace(&mut self.device, device);
        let old_source = std::mem::replace(&mut self.source, source);
        self.device_changed();
        (old_device, old_source)
    }

    /// The next frame of the source to be rendered.
    pub fn position(&self) -> usize {
        self.state.playhead.load(Ordering::Relaxed)
    }

    pub fn is_playing(&self) -> bool {
        self.state.playing.load(Ordering::Relaxed)
    }

    /// The samples being played.
    pub fn source(&self) -> &[f32] {
        &self.source
    }

    pub fn reported_latency(&self) -> Duration {
        self.device.reported_latency()
    }

    pub fn device_info(&self) -> DeviceInfo {
        self.device.device_info()
    }

    /// Waits for the callback of a closed stream to be dropped and takes the telemetry
    /// writer back from it.
    fn close_link(&mut self) {
        if let Some(stream) = self.stream.take() {
            self.telemetry = stream
                .returned_telemetry
                .recv_timeout(TELEMETRY_RETURN_TIMEOUT)
                .ok();
        }
        self.publish();
    }

    /// Makes the current device settings available to telemetry.
    fn device_changed(&mut self) {
        let info = self.device.device_info();
        let latency_ms = self.device.reported_latency().as_secs_f32() * 1000.0;
        let state = &self.state;
        state
            .latency_ms
            .store(latency_ms.to_bits(), Ordering::Relaxed);
        state
            .buffer_frames
            .store(info.buffer_size, Ordering::Relaxed);
        state.sample_rate.store(info.sample_rate, Ordering::Relaxed);
        self.publish();
    }

    /// Publishes telemetry, unless a stream is open and its callback does so.
    fn publish(&mut self) {
        if let Some(telemetry) = &mut self.telemetry {
            telemetry.write(self.state.telemetry(0.0));
        }
    }
}

/// The audio callback and everything it needs. All of its memory is allocated before
/// the stream starts and freed after it has ended.
struct EngineCallback {
    source: Arc<Vec<f32>>,
    state: Arc<State>,
    commands: RtCommandReceiver,
    /// Only `None` while being dropped.
    telemetry: Option<TelemetryWriter>,
    return_telemetry: mpsc::Sender<TelemetryWriter>,
    channels: usize,
    mono: Vec<f32>,
}

impl EngineCallback {
    /// Applies pending commands, renders the mono source to every channel of `out` and
    /// publishes telemetry.
    ///
    /// Runs on the audio thread: it does not allocate, lock, perform I/O or panic.
    fn process(&mut self, out: &mut [f32]) {
        self.drain_commands();
        let state = &*self.state;
        let mut peak = 0.0_f32;

        for block in out.chunks_mut(BLOCK_FRAMES * self.channels) {
            // At most BLOCK_FRAMES, so the slice is always there.
            let frames = block.len().div_ceil(self.channels);
            let Some(mono) = self.mono.get_mut(..frames) else {
                block.fill(0.0);
                continue;
            };
            render(
                &self.source,
                &state.playhead,
                &state.looping,
                &state.playing,
                mono,
            );
            for (frame, sample) in block.chunks_mut(self.channels).zip(mono.iter()) {
                frame.fill(*sample);
                peak = peak.max(sample.abs());
            }
        }

        // Played to the end: pause there.
        if !state.looping.load(Ordering::Relaxed)
            && state.playhead.load(Ordering::Relaxed) >= self.source.len()
        {
            state.playing.store(false, Ordering::Relaxed);
        }
        if let Some(telemetry) = &mut self.telemetry {
            telemetry.write(state.telemetry(peak));
        }
    }

    fn drain_commands(&mut self) {
        // `pop` returns an error instead of waiting when the queue is empty.
        while let Ok(command) = self.commands.pop() {
            self.state.apply(command, self.source.len());
        }
    }
}

impl Drop for EngineCallback {
    // Runs during stream teardown, never inside the audio callback.
    fn drop(&mut self) {
        // Commands sent just before the stream closed still count.
        self.drain_commands();
        if let Some(telemetry) = self.telemetry.take() {
            // Fails if the engine is gone, in which case nobody needs it.
            let _ = self.return_telemetry.send(telemetry);
        }
    }
}

/// Fills `out` with mono samples from `source`, starting at `playhead`, and advances
/// it. Outputs silence when not playing, and past the end of the source unless
/// looping.
///
/// Runs on the audio thread: it does not allocate, lock, perform I/O or panic.
pub fn render(
    source: &[f32],
    playhead: &AtomicUsize,
    looping: &AtomicBool,
    playing: &AtomicBool,
    out: &mut [f32],
) {
    if !playing.load(Ordering::Relaxed) {
        out.fill(0.0);
        return;
    }
    let looping = looping.load(Ordering::Relaxed);
    let mut position = playhead.load(Ordering::Relaxed);
    for sample in out.iter_mut() {
        if looping && position >= source.len() {
            position = 0;
        }
        *sample = match source.get(position) {
            Some(value) => {
                position += 1;
                *value
            }
            None => 0.0,
        };
    }
    playhead.store(position, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::AudioCallback;
    use std::sync::Mutex;
    use trackrust_core::message::{TelemetryReader, telemetry_channel};

    const SOURCE: [f32; 3] = [0.1, 0.2, 0.3];

    /// Renders `N` samples and returns them with the resulting playhead.
    fn run<const N: usize>(
        source: &[f32],
        start: usize,
        looping: bool,
        playing: bool,
    ) -> ([f32; N], usize) {
        let playhead = AtomicUsize::new(start);
        let mut out = [9.0; N];
        render(
            source,
            &playhead,
            &AtomicBool::new(looping),
            &AtomicBool::new(playing),
            &mut out,
        );
        (out, playhead.into_inner())
    }

    #[test]
    fn paused_is_silent_and_keeps_position() {
        assert_eq!(run(&SOURCE, 1, false, false), ([0.0; 4], 1));
    }

    #[test]
    fn copies_and_advances() {
        assert_eq!(run(&SOURCE, 0, false, true), ([0.1, 0.2], 2));
    }

    #[test]
    fn zero_fills_after_the_end() {
        assert_eq!(run(&SOURCE, 1, false, true), ([0.2, 0.3, 0.0, 0.0], 3));
    }

    #[test]
    fn wraps_when_looping() {
        let expected = [0.3, 0.1, 0.2, 0.3, 0.1];
        assert_eq!(run(&SOURCE, 2, true, true), (expected, 1));
    }

    #[test]
    fn handles_empty_source_and_out_of_range_playhead() {
        assert_eq!(run(&[], 0, true, true), ([0.0; 4], 0));
        assert_eq!(run(&SOURCE, usize::MAX, false, true).0, [0.0; 4]);
        assert_eq!(run(&SOURCE, usize::MAX, true, true), ([0.1, 0.2], 2));
    }

    /// Lets a test run the callback in place of an audio device.
    #[derive(Clone, Default)]
    struct ManualDevice {
        callback: Arc<Mutex<Option<AudioCallback>>>,
        channels: u16,
    }

    impl ManualDevice {
        fn run<const N: usize>(&self) -> [f32; N] {
            let mut out = [9.0; N];
            let mut callback = self.callback.lock().unwrap();
            callback.as_mut().expect("stream is open")(&mut out);
            out
        }
    }

    impl AudioBackend for ManualDevice {
        fn start(&mut self, callback: AudioCallback) -> Result<(), AudioError> {
            *self.callback.lock().unwrap() = Some(callback);
            Ok(())
        }
        fn stop(&mut self) -> Result<(), AudioError> {
            *self.callback.lock().unwrap() = None;
            Ok(())
        }
        fn set_buffer_size(&mut self, _: u32) -> Result<(), AudioError> {
            // A rebuild that loses the stream.
            *self.callback.lock().unwrap() = None;
            Err(AudioError::DeviceNotFound)
        }
        fn reported_latency(&self) -> Duration {
            Duration::from_millis(4)
        }
        fn device_info(&self) -> DeviceInfo {
            DeviceInfo {
                name: "manual".into(),
                sample_rate: 48_000,
                channels: self.channels,
                buffer_size: 192,
                backend_name: "test".into(),
            }
        }
    }

    fn started(channels: u16, source: &[f32]) -> (PlaybackEngine, ManualDevice, TelemetryReader) {
        let device = ManualDevice {
            channels,
            ..ManualDevice::default()
        };
        let (writer, reader) = telemetry_channel();
        let mut engine = PlaybackEngine::new(Box::new(device.clone()), source.to_vec(), writer);
        engine.start().unwrap();
        (engine, device, reader)
    }

    #[test]
    fn applies_commands_and_reports_telemetry() {
        let (mut engine, device, mut telemetry) = started(2, &SOURCE);
        engine.send(RtCommand::Seek(1)).unwrap();
        engine.send(RtCommand::SetLoop(true)).unwrap();
        engine.send(RtCommand::Play).unwrap();
        assert_eq!(device.run(), [0.2, 0.2, 0.3, 0.3, 0.1, 0.1]);
        let expected = Telemetry {
            position: 1,
            latency_ms: 4.0,
            playing: true,
            looping: true,
            buffer_frames: 192,
            sample_rate: 48_000,
            peak: 0.3,
        };
        assert_eq!(*telemetry.read(), expected);

        engine.send(RtCommand::Pause).unwrap();
        assert_eq!(device.run(), [0.0; 2]);
        assert_eq!(telemetry.read().position, 1);

        engine.send(RtCommand::Stop).unwrap();
        assert_eq!(device.run(), [0.0; 2]);
        assert_eq!(telemetry.read().position, 0);
    }

    #[test]
    fn pauses_at_the_end_and_plays_again_from_the_start() {
        let (mut engine, device, mut telemetry) = started(1, &SOURCE);
        engine.send(RtCommand::Play).unwrap();
        assert_eq!(device.run(), [0.1, 0.2, 0.3, 0.0]);
        let end = *telemetry.read();
        assert_eq!((end.position, end.playing), (3, false));

        engine.send(RtCommand::Play).unwrap();
        assert_eq!(device.run(), [0.1, 0.2]);
    }

    #[test]
    fn playback_state_survives_a_restart() {
        let (mut engine, device, mut telemetry) = started(1, &SOURCE);
        engine.send(RtCommand::Play).unwrap();
        assert_eq!(device.run(), [0.1]);
        // Not picked up by the callback before the stream closes.
        engine.send(RtCommand::SetLoop(true)).unwrap();
        engine.stop().unwrap();
        assert!(telemetry.read().looping);

        engine.start().unwrap();
        assert_eq!(device.run(), [0.2, 0.3, 0.1]);
        assert_eq!(telemetry.read().position, 1);
    }

    #[test]
    fn losing_the_stream_pauses_and_allows_a_restart() {
        let (mut engine, device, mut telemetry) = started(1, &SOURCE);
        engine.send(RtCommand::Play).unwrap();
        assert_eq!(device.run(), [0.1]);
        assert!(engine.set_buffer_size(64).is_err());
        assert!(!telemetry.read().playing);
        assert!(engine.send(RtCommand::Play).is_err());

        engine.start().unwrap();
        engine.send(RtCommand::Play).unwrap();
        assert_eq!(device.run(), [0.2]);
    }

    #[test]
    fn renders_buffers_larger_than_one_block() {
        let source: Vec<f32> = (0..BLOCK_FRAMES * 2 + 10).map(|i| i as f32).collect();
        let (mut engine, device, _telemetry) = started(1, &source);
        engine.send(RtCommand::Play).unwrap();
        assert_eq!(device.run::<{ BLOCK_FRAMES * 2 + 10 }>().to_vec(), source);
    }
}
