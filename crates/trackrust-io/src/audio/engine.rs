//! Plays a mono sample buffer through an [`AudioBackend`].
//!
//! The engine lives on the control thread. While a stream is open it talks to the audio
//! callback only through rtrb queues, and the callback reports back through the
//! telemetry triple buffer.
//!
//! The signal path is source → plugin → output. Without a plugin, the source goes
//! straight to the output.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use trackrust_core::message::{
    DeviceInfo, RtCommand, RtCommandReceiver, RtCommandSender, Telemetry, TelemetryWriter,
    rt_command_channel,
};
use trackrust_core::plugin::PluginProcessor;

use super::{AudioBackend, AudioError};

/// Size of the preallocated mono buffer. Larger device buffers are rendered in
/// several blocks.
pub(super) const BLOCK_FRAMES: usize = 1024;

/// How long to wait for a closed stream to hand back what it was lent.
const RETURN_TIMEOUT: Duration = Duration::from_secs(2);

/// How long to wait for the audio callback to swap plugins. It normally takes one buffer.
const PLUGIN_SWAP_TIMEOUT: Duration = Duration::from_secs(1);
const PLUGIN_SWAP_POLL: Duration = Duration::from_millis(1);

/// The engine makes one plugin swap at a time.
const PLUGIN_QUEUE_CAPACITY: usize = 1;

type Plugin = Box<PluginProcessor>;

/// Plays a mono source at the device sample rate.
pub struct PlaybackEngine {
    device: Box<dyn AudioBackend>,
    source: Arc<Vec<f32>>,
    state: Arc<State>,
    /// Lent to the audio callback while a stream is open.
    telemetry: Option<TelemetryWriter>,
    /// Lent to the audio callback while a stream is open.
    plugin: Option<Plugin>,
    stream: Option<StreamLink>,
}

/// The engine's connection to the callback of an open stream.
struct StreamLink {
    commands: RtCommandSender,
    /// Replacements for the callback's plugin. `None` removes it.
    new_plugins: rtrb::Producer<Option<Plugin>>,
    /// Plugins that the callback has stopped using.
    old_plugins: rtrb::Consumer<Plugin>,
    has_plugin: bool,
    returned: mpsc::Receiver<Loan>,
}

/// What a stream's callback borrows from the engine and gives back when it ends.
struct Loan {
    telemetry: TelemetryWriter,
    plugin: Option<Plugin>,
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

    fn telemetry(&self, peak: f32, plugin: Option<&Plugin>) -> Telemetry {
        Telemetry {
            position: self.playhead.load(Ordering::Relaxed),
            latency_ms: f32::from_bits(self.latency_ms.load(Ordering::Relaxed)),
            playing: self.playing.load(Ordering::Relaxed),
            looping: self.looping.load(Ordering::Relaxed),
            buffer_frames: self.buffer_frames.load(Ordering::Relaxed),
            sample_rate: self.sample_rate.load(Ordering::Relaxed),
            peak,
            loaded_plugin: plugin.map(|plugin| plugin.name()),
            params: plugin.map(|plugin| plugin.params()).unwrap_or_default(),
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
            plugin: None,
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
        let (new_plugins, new_plugin_receiver) = rtrb::RingBuffer::new(PLUGIN_QUEUE_CAPACITY);
        let (old_plugin_sender, old_plugins) = rtrb::RingBuffer::new(PLUGIN_QUEUE_CAPACITY);
        let (return_to, returned) = mpsc::channel();
        let plugin = self.plugin.take();
        let has_plugin = plugin.is_some();
        let channels = usize::from(self.device.device_info().channels).max(1);
        let mut callback = EngineCallback {
            source: Arc::clone(&self.source),
            state: Arc::clone(&self.state),
            commands: command_receiver,
            new_plugins: new_plugin_receiver,
            old_plugins: old_plugin_sender,
            loan: Some(Loan { telemetry, plugin }),
            return_to,
            channels,
            mono: vec![0.0; BLOCK_FRAMES],
            stereo: vec![0.0; BLOCK_FRAMES * 2],
        };

        let result = self
            .device
            .start(Box::new(move |out| callback.process(out)));
        self.stream = Some(StreamLink {
            commands,
            new_plugins,
            old_plugins,
            has_plugin,
            returned,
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

    /// Puts a plugin into the signal path, or removes it with `None`. Returns the plugin
    /// that was there, once the audio callback no longer uses it.
    ///
    /// The plugin has to run at the device's sample rate.
    pub fn set_plugin(&mut self, plugin: Option<Plugin>) -> Result<Option<Plugin>, AudioError> {
        if matches!(&self.stream, Some(stream) if stream.new_plugins.is_abandoned()) {
            self.close_link();
        }
        let Some(stream) = &mut self.stream else {
            let old = std::mem::replace(&mut self.plugin, plugin);
            self.publish();
            return Ok(old);
        };

        let has_plugin = plugin.is_some();
        if let Err(rtrb::PushError::Full(plugin)) = stream.new_plugins.push(plugin) {
            // The callback never took the previous one, so it is stuck.
            return self.set_plugin_by_restarting(plugin);
        }
        let had_plugin = std::mem::replace(&mut stream.has_plugin, has_plugin);
        if !had_plugin {
            return Ok(None);
        }
        let deadline = Instant::now() + PLUGIN_SWAP_TIMEOUT;
        while Instant::now() < deadline {
            if let Ok(old) = stream.old_plugins.pop() {
                return Ok(Some(old));
            }
            std::thread::sleep(PLUGIN_SWAP_POLL);
        }
        // The device is not calling back. Closing the stream returns both plugins.
        let _ = self.device.stop();
        let old = self.close_link();
        self.start()?;
        Ok(old)
    }

    fn set_plugin_by_restarting(
        &mut self,
        plugin: Option<Plugin>,
    ) -> Result<Option<Plugin>, AudioError> {
        let _ = self.device.stop();
        self.close_link();
        let old = std::mem::replace(&mut self.plugin, plugin);
        self.start()?;
        Ok(old)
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

    /// Waits for the callback of a closed stream to be dropped and takes back what it
    /// was lent. Returns a plugin that was still being swapped out, if any.
    fn close_link(&mut self) -> Option<Plugin> {
        let mut old_plugin = None;
        if let Some(mut stream) = self.stream.take() {
            if let Ok(loan) = stream.returned.recv_timeout(RETURN_TIMEOUT) {
                self.telemetry = Some(loan.telemetry);
                self.plugin = loan.plugin;
            }
            old_plugin = stream.old_plugins.pop().ok();
        }
        self.publish();
        old_plugin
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
            telemetry.write(self.state.telemetry(0.0, self.plugin.as_ref()));
        }
    }
}

/// The audio callback and everything it needs. All of its memory is allocated before
/// the stream starts and freed after it has ended.
struct EngineCallback {
    source: Arc<Vec<f32>>,
    state: Arc<State>,
    commands: RtCommandReceiver,
    new_plugins: rtrb::Consumer<Option<Plugin>>,
    old_plugins: rtrb::Producer<Plugin>,
    /// Only `None` while being dropped.
    loan: Option<Loan>,
    return_to: mpsc::Sender<Loan>,
    channels: usize,
    mono: Vec<f32>,
    /// Interleaved plugin output.
    stereo: Vec<f32>,
}

impl EngineCallback {
    /// Applies pending commands, renders the source through the plugin to `out` and
    /// publishes telemetry.
    ///
    /// Runs on the audio thread: it does not allocate, lock, perform I/O or panic.
    fn process(&mut self, out: &mut [f32]) {
        self.drain_commands();
        self.swap_plugin();
        let state = &*self.state;
        let mut plugin = self.loan.as_mut().and_then(|loan| loan.plugin.as_mut());
        let mut peak = 0.0_f32;

        for block in out.chunks_mut(BLOCK_FRAMES * self.channels) {
            // At most BLOCK_FRAMES, so the slice is always there.
            let frames = block.len().div_ceil(self.channels);
            let (Some(mono), Some(stereo)) = (
                self.mono.get_mut(..frames),
                self.stereo.get_mut(..frames * 2),
            ) else {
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
            let block = block.chunks_mut(self.channels);
            // Runs while paused too, so that reverbs ring out and parameters respond.
            if let Some(plugin) = &mut plugin {
                plugin.process(mono, stereo);
                for (frame, sides) in block.zip(stereo.chunks(2)) {
                    peak = sides.iter().fold(peak, |peak, side| peak.max(side.abs()));
                    write_stereo(sides, frame);
                }
            } else {
                for (frame, sample) in block.zip(mono.iter()) {
                    frame.fill(*sample);
                    peak = peak.max(sample.abs());
                }
            }
        }

        // Played to the end: pause there.
        if !state.looping.load(Ordering::Relaxed)
            && state.playhead.load(Ordering::Relaxed) >= self.source.len()
        {
            state.playing.store(false, Ordering::Relaxed);
        }
        if let Some(loan) = &mut self.loan {
            let telemetry = state.telemetry(peak, loan.plugin.as_ref());
            loan.telemetry.write(telemetry);
        }
    }

    /// Puts a waiting plugin into use and gives the previous one back, so that the engine
    /// can shut it down. Only ownership moves here, nothing is created or dropped.
    fn swap_plugin(&mut self) {
        let Some(loan) = &mut self.loan else {
            return;
        };
        // Without room for the old plugin, leave the new one waiting.
        if self.old_plugins.is_full() {
            return;
        }
        if let Ok(new) = self.new_plugins.pop()
            && let Some(mut old) = std::mem::replace(&mut loan.plugin, new)
        {
            old.stop();
            // There is room, so this neither fails nor drops the plugin.
            let _ = self.old_plugins.push(old);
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
        // Commands and plugins sent just before the stream closed still count.
        self.drain_commands();
        self.swap_plugin();
        if let Some(mut loan) = self.loan.take() {
            if let Some(plugin) = &mut loan.plugin {
                plugin.stop();
            }
            // Fails if the engine is gone, in which case nobody needs it.
            let _ = self.return_to.send(loan);
        }
    }
}

/// Writes a left and right sample to a frame of any number of channels. Alternates
/// between them, or mixes them for a mono device.
fn write_stereo(sides: &[f32], frame: &mut [f32]) {
    if let [mono] = frame {
        *mono = sides.iter().sum::<f32>() / 2.0;
        return;
    }
    for (sample, side) in frame.iter_mut().zip(sides.iter().cycle()) {
        *sample = *side;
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
    use std::thread;
    use trackrust_core::message::{TelemetryReader, telemetry_channel};
    use trackrust_core::plugin::test_plugin::{self, GAIN_ID};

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
            ..Telemetry::default()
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
    fn plays_through_a_plugin_and_reports_it() {
        let (mut slot, plugin) = test_plugin::slot::<2>(48_000, BLOCK_FRAMES);
        let (mut engine, device, mut telemetry) = started(2, &SOURCE);
        assert!(engine.set_plugin(Some(plugin)).unwrap().is_none());
        engine.send(RtCommand::Play).unwrap();
        // The test plugin halves the right side.
        assert_eq!(device.run(), [0.1, 0.05]);
        slot.set_param(GAIN_ID, 2.0).unwrap();
        assert_eq!(device.run(), [0.4, 0.2]);
        let now = *telemetry.read();
        assert_eq!(now.loaded_plugin.unwrap().as_str(), "Test Gain");
        assert_eq!(now.params.values(), [2.0]);
        assert_eq!(now.peak, 0.4);

        // It moves along when the stream is reopened.
        engine.stop().unwrap();
        assert!(telemetry.read().loaded_plugin.is_some());
        engine.start().unwrap();
        assert_eq!(device.run(), [0.6, 0.3]);

        engine.stop().unwrap();
        slot.close(engine.set_plugin(None).unwrap().unwrap());
        assert!(telemetry.read().loaded_plugin.is_none());
    }

    #[test]
    fn swaps_plugins_while_the_stream_runs() {
        let (first_slot, first) = test_plugin::slot::<2>(48_000, BLOCK_FRAMES);
        let (second_slot, second) = test_plugin::slot::<1>(48_000, BLOCK_FRAMES);
        let (mut engine, device, _telemetry) = started(2, &SOURCE);
        engine.set_plugin(Some(first)).unwrap();
        engine.send(RtCommand::Play).unwrap();
        assert_eq!(device.run(), [0.1, 0.05]);

        // Stands in for the audio thread while `set_plugin` waits for the swap.
        let audio = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            let out = device.run::<2>();
            (device, out)
        });
        let first = engine.set_plugin(Some(second)).unwrap().unwrap();
        let (device, out) = audio.join().unwrap();
        assert_eq!(out, [0.2, 0.2]);
        first_slot.close(first);

        // Nothing calls back this time, so the engine restarts the stream.
        let second = engine.set_plugin(None).unwrap().unwrap();
        second_slot.close(second);
        assert_eq!(device.run(), [0.3, 0.3]);
    }

    #[test]
    fn stereo_fits_any_number_of_channels() {
        let write = |channels| {
            let mut frame = vec![9.0; channels];
            write_stereo(&[1.0, 0.5], &mut frame);
            frame
        };
        assert_eq!(write(1), [0.75]);
        assert_eq!(write(2), [1.0, 0.5]);
        assert_eq!(write(5), [1.0, 0.5, 1.0, 0.5, 1.0]);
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
