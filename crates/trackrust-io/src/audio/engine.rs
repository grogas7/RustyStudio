//! Plays an arrangement through an [`AudioBackend`].
//!
//! The engine lives on the control thread. While a stream is open it talks to the audio
//! callback only through rtrb queues, and the callback reports back through the
//! telemetry triple buffer.
//!
//! What to play comes as an [`ArrangementSnapshot`]. The [`mixer`](trackrust_core::mixer)
//! module explains how snapshots are exchanged and why the audio thread never drops one.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use trackrust_core::message::{
    BusLevels, DeviceInfo, RtCommand, RtCommandReceiver, RtCommandSender, Telemetry,
    TelemetryWriter, TrackLevels, rt_command_channel,
};
use trackrust_core::mixer::{ArrangementSnapshot, MAX_BLOCK_FRAMES, Transport};
use trackrust_core::plugin::PluginProcessor;

use super::{AudioBackend, AudioError};

/// How long to wait for a closed stream to hand back what it was lent.
const RETURN_TIMEOUT: Duration = Duration::from_secs(2);

/// Only the latest snapshot matters, so there is no point in sending more than one ahead.
const NEW_SNAPSHOTS: usize = 1;

/// Room for the one that a new snapshot replaces, and for another one that is replaced when
/// the stream closes.
const RETIRED_SNAPSHOTS: usize = 2;

type Snapshot = Arc<ArrangementSnapshot>;

/// Plays an arrangement at the device sample rate.
pub struct PlaybackEngine {
    device: Box<dyn AudioBackend>,
    state: Arc<State>,
    /// With the audio callback while a stream is open.
    loan: Option<Loan>,
    stream: Option<StreamLink>,
    /// Snapshots that are not in use any more. They wait here for the owner of the plugins
    /// that are in them.
    retired: Vec<Snapshot>,
}

/// The engine's connection to the callback of an open stream.
struct StreamLink {
    commands: RtCommandSender,
    new_snapshots: rtrb::Producer<Snapshot>,
    retired_snapshots: rtrb::Consumer<Snapshot>,
    returned: mpsc::Receiver<Loan>,
}

/// What a stream's callback borrows from the engine and gives back when it ends.
struct Loan {
    telemetry: TelemetryWriter,
    snapshot: Snapshot,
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
    fn apply(&self, command: RtCommand) {
        match command {
            RtCommand::Play => self.playing.store(true, Ordering::Relaxed),
            RtCommand::Pause => self.playing.store(false, Ordering::Relaxed),
            RtCommand::Stop => {
                self.playing.store(false, Ordering::Relaxed);
                self.playhead.store(0, Ordering::Relaxed);
            }
            RtCommand::SetLoop(looping) => self.looping.store(looping, Ordering::Relaxed),
            RtCommand::Seek(sample) => {
                let sample = usize::try_from(sample).unwrap_or(usize::MAX);
                self.playhead.store(sample, Ordering::Relaxed);
            }
        }
    }

    fn transport(&self) -> Transport {
        Transport {
            position: self.playhead.load(Ordering::Relaxed),
            playing: self.playing.load(Ordering::Relaxed),
            looping: self.looping.load(Ordering::Relaxed),
        }
    }

    fn telemetry(&self, peak: f32, snapshot: &mut ArrangementSnapshot) -> Telemetry {
        let Transport {
            position,
            playing,
            looping,
        } = self.transport();
        let (bpm, track_count) = (snapshot.bpm(), snapshot.track_count());
        let bus_count = snapshot.bus_count();
        let levels = TrackLevels::new(snapshot.levels());
        let bus_levels = BusLevels::new(snapshot.bus_levels());
        let master = *snapshot.master();
        let plugin = snapshot.selected_plugin();
        Telemetry {
            position,
            latency_ms: f32::from_bits(self.latency_ms.load(Ordering::Relaxed)),
            playing,
            looping,
            buffer_frames: self.buffer_frames.load(Ordering::Relaxed),
            sample_rate: self.sample_rate.load(Ordering::Relaxed),
            peak,
            bpm,
            track_count,
            bus_count,
            levels,
            bus_levels,
            master_levels: master.levels(),
            gain_reduction_db: master.gain_reduction_db(),
            plugin_strip: plugin.map(|(strip, _)| strip),
            loaded_plugin: plugin.map(|(_, plugin)| plugin.name()),
            params: plugin
                .map(|(_, plugin)| plugin.params())
                .unwrap_or_default(),
        }
    }
}

impl PlaybackEngine {
    /// Creates a paused engine. The snapshot has to be for the device's sample rate, like
    /// all that follow.
    pub fn new(
        device: Box<dyn AudioBackend>,
        snapshot: ArrangementSnapshot,
        telemetry: TelemetryWriter,
    ) -> Self {
        let mut engine = Self {
            device,
            state: Arc::default(),
            loan: Some(Loan {
                telemetry,
                snapshot: Arc::new(snapshot),
            }),
            stream: None,
            retired: Vec::new(),
        };
        engine.device_changed();
        engine
    }

    /// Opens the audio stream, which continues in the current playback state.
    pub fn start(&mut self) -> Result<(), AudioError> {
        if self.stream.is_some() {
            self.stop()?;
        }
        let loan = self.loan.take().ok_or_else(|| {
            AudioError::StreamError("the previous audio stream did not shut down".into())
        })?;
        let (commands, command_receiver) = rt_command_channel();
        let (new_snapshots, new_receiver) = rtrb::RingBuffer::new(NEW_SNAPSHOTS);
        let (retired_sender, retired_snapshots) = rtrb::RingBuffer::new(RETIRED_SNAPSHOTS);
        let (return_to, returned) = mpsc::channel();
        let mut callback = EngineCallback {
            state: Arc::clone(&self.state),
            commands: command_receiver,
            new_snapshots: new_receiver,
            retired_snapshots: retired_sender,
            loan: Some(loan),
            return_to,
            channels: usize::from(self.device.device_info().channels).max(1),
            master: vec![0.0; MAX_BLOCK_FRAMES * 2],
        };

        let result = self
            .device
            .start(Box::new(move |out| callback.process(out)));
        self.stream = Some(StreamLink {
            commands,
            new_snapshots,
            retired_snapshots,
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
                self.state.apply(command);
                self.publish();
                Ok(())
            }
        }
    }

    /// Whether the audio callback has picked up the last snapshot, so that
    /// [`set_snapshot`](Self::set_snapshot) can be called.
    pub fn is_ready_for_snapshot(&mut self) -> bool {
        // The callback is gone, so nobody would pick it up.
        if matches!(&self.stream, Some(stream) if stream.new_snapshots.is_abandoned()) {
            self.close_link();
        }
        match &self.stream {
            Some(stream) => !stream.new_snapshots.is_full(),
            None => self.loan.is_some(),
        }
    }

    /// Replaces what is played, from the next audio callback on. The old snapshot becomes
    /// available from [`take_retired`](Self::take_retired) after that.
    pub fn set_snapshot(&mut self, snapshot: ArrangementSnapshot) {
        // Makes room for the snapshot that this one replaces.
        self.collect_retired();
        let snapshot = Arc::new(snapshot);
        match (&mut self.stream, &mut self.loan) {
            (Some(stream), _) => {
                if let Err(rtrb::PushError::Full(snapshot)) = stream.new_snapshots.push(snapshot) {
                    self.retired.push(snapshot);
                }
            }
            (None, Some(loan)) => {
                self.retired.push(swap(&mut loan.snapshot, snapshot));
                self.publish();
            }
            (None, None) => self.retired.push(snapshot),
        }
    }

    /// The snapshots that are not used any more. The caller has to close the plugins in them.
    pub fn take_retired(&mut self) -> Vec<Snapshot> {
        self.collect_retired();
        std::mem::take(&mut self.retired)
    }

    fn collect_retired(&mut self) {
        if let Some(stream) = &mut self.stream {
            while let Ok(snapshot) = stream.retired_snapshots.pop() {
                self.retired.push(snapshot);
            }
        }
    }

    /// Takes all plugins out of the current snapshot, with their instance numbers. Returns
    /// none while a stream is open, because the audio callback has them.
    pub fn take_plugins(&mut self) -> Vec<(u64, Box<PluginProcessor>)> {
        self.loan
            .as_mut()
            .and_then(|loan| Arc::get_mut(&mut loan.snapshot))
            .map(ArrangementSnapshot::take_plugins)
            .unwrap_or_default()
    }

    /// See [`AudioBackend::set_buffer_size`].
    pub fn set_buffer_size(&mut self, frames: u32) -> Result<(), AudioError> {
        let result = self.device.set_buffer_size(frames);
        // The rebuild failed so badly that the callback is gone.
        if matches!(&self.stream, Some(stream) if stream.commands.is_abandoned()) {
            self.close_link();
            self.state.apply(RtCommand::Pause);
        }
        self.device_changed();
        result
    }

    /// Closes the stream and swaps the device, returning the old one. The new one is used
    /// from the next [`start`](Self::start), which needs a snapshot for its sample rate.
    pub(super) fn replace_device(
        &mut self,
        device: Box<dyn AudioBackend>,
        position: usize,
        playing: bool,
    ) -> Box<dyn AudioBackend> {
        // A device being replaced may well have failed already.
        let _ = self.stop();
        self.state.playhead.store(position, Ordering::Relaxed);
        self.state.playing.store(playing, Ordering::Relaxed);
        let old = std::mem::replace(&mut self.device, device);
        self.device_changed();
        old
    }

    /// The next sample of the arrangement to be rendered.
    pub fn position(&self) -> usize {
        self.state.playhead.load(Ordering::Relaxed)
    }

    pub fn is_playing(&self) -> bool {
        self.state.playing.load(Ordering::Relaxed)
    }

    pub fn reported_latency(&self) -> Duration {
        self.device.reported_latency()
    }

    pub fn device_info(&self) -> DeviceInfo {
        self.device.device_info()
    }

    /// Waits for the callback of a closed stream to be dropped and takes back what it
    /// was lent.
    fn close_link(&mut self) {
        if let Some(stream) = &self.stream
            && let Ok(loan) = stream.returned.recv_timeout(RETURN_TIMEOUT)
        {
            self.loan = Some(loan);
        }
        self.collect_retired();
        self.stream = None;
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
        if let Some(loan) = &mut self.loan
            && let Some(snapshot) = Arc::get_mut(&mut loan.snapshot)
        {
            loan.telemetry.write(self.state.telemetry(0.0, snapshot));
        }
    }
}

/// Puts a new snapshot in the place of the current one, which it continues. Returns the old
/// one.
///
/// Runs on the audio thread: it does not allocate, free, lock, perform I/O or panic.
fn swap(current: &mut Snapshot, mut new: Snapshot) -> Snapshot {
    // Always succeeds: nobody else has a reference.
    if let (Some(new), Some(old)) = (Arc::get_mut(&mut new), Arc::get_mut(current)) {
        new.take_over(old);
    }
    std::mem::replace(current, new)
}

/// The audio callback and everything it needs. All of its memory is allocated before
/// the stream starts and freed after it has ended.
struct EngineCallback {
    state: Arc<State>,
    commands: RtCommandReceiver,
    new_snapshots: rtrb::Consumer<Snapshot>,
    retired_snapshots: rtrb::Producer<Snapshot>,
    /// Only `None` while being dropped.
    loan: Option<Loan>,
    return_to: mpsc::Sender<Loan>,
    channels: usize,
    /// The sum of all tracks. Interleaved stereo.
    master: Vec<f32>,
}

impl EngineCallback {
    /// Applies pending commands and snapshots, renders the arrangement to `out` and
    /// publishes telemetry.
    ///
    /// Runs on the audio thread: it does not allocate, lock, perform I/O or panic.
    fn process(&mut self, out: &mut [f32]) {
        self.drain_commands();
        self.swap_snapshot();
        let state = &*self.state;
        // The reference is always there, see `swap`.
        let Some(Loan {
            telemetry,
            snapshot,
        }) = &mut self.loan
        else {
            return out.fill(0.0);
        };
        let Some(snapshot) = Arc::get_mut(snapshot) else {
            return out.fill(0.0);
        };
        let mut peak = 0.0_f32;

        for block in out.chunks_mut(MAX_BLOCK_FRAMES * self.channels) {
            // At most MAX_BLOCK_FRAMES, so the slice is always there.
            let frames = block.len().div_ceil(self.channels);
            let Some(master) = self.master.get_mut(..frames * 2) else {
                block.fill(0.0);
                continue;
            };
            let position = snapshot.render(state.transport(), master);
            state.playhead.store(position, Ordering::Relaxed);
            for (frame, sides) in block.chunks_mut(self.channels).zip(master.chunks(2)) {
                peak = sides.iter().fold(peak, |peak, side| peak.max(side.abs()));
                write_stereo(sides, frame);
            }
        }
        telemetry.write(state.telemetry(peak, snapshot));
    }

    /// Puts a waiting snapshot into use and hands the previous one back, so that the control
    /// thread can drop it. Only ownership moves here, nothing is created or freed.
    fn swap_snapshot(&mut self) {
        let Some(loan) = &mut self.loan else {
            return;
        };
        // Without room for the old snapshot, leave the new one waiting.
        if self.retired_snapshots.is_full() {
            return;
        }
        if let Ok(new) = self.new_snapshots.pop() {
            let old = swap(&mut loan.snapshot, new);
            // There is room, so this neither fails nor drops the snapshot.
            let _ = self.retired_snapshots.push(old);
        }
    }

    fn drain_commands(&mut self) {
        // `pop` returns an error instead of waiting when the queue is empty.
        while let Ok(command) = self.commands.pop() {
            self.state.apply(command);
        }
    }
}

impl Drop for EngineCallback {
    // Runs during stream teardown, never inside the audio callback.
    fn drop(&mut self) {
        // Commands and snapshots sent just before the stream closed still count.
        self.drain_commands();
        self.swap_snapshot();
        if let Some(mut loan) = self.loan.take() {
            if let Some(snapshot) = Arc::get_mut(&mut loan.snapshot) {
                snapshot.stop_plugins();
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::AudioCallback;
    use std::sync::Mutex;
    use std::thread;
    use trackrust_core::arrangement::{Arrangement, Clip, samples_to_beats};
    use trackrust_core::message::{TelemetryReader, telemetry_channel};
    use trackrust_core::mixer::{ClipSamples, StripId};
    use trackrust_core::plugin::test_plugin::{self, GAIN_ID};

    const RATE: u32 = 48_000;
    const SOURCE: [f32; 3] = [0.1, 0.2, 0.3];

    /// A snapshot with one track, panned hard left so that it is played at full level there.
    fn snapshot(source: &[f32]) -> ArrangementSnapshot {
        let mut arrangement = Arrangement::default();
        arrangement.add_track(1);
        arrangement.tracks[0].pan = -1.0;
        arrangement.clips.push(Clip {
            id: 1,
            track_id: 1,
            start_beat: 0.0,
            length_beats: samples_to_beats(source.len(), arrangement.bpm, RATE),
            source_path: "a.wav".into(),
            source_id: 1,
            source_samples: source.len(),
            offset_samples: 0,
            sample_rate: RATE,
            peak: Arc::default(),
        });
        let samples = ClipSamples::from([(1, Arc::new(source.to_vec()))]);
        let mut snapshot = ArrangementSnapshot::new(&arrangement, &samples, RATE).unwrap();
        snapshot.set_selected(Some(StripId::Track(1)));
        snapshot
    }

    /// Lets a test run the callback in place of an audio device.
    #[derive(Clone, Default)]
    struct ManualDevice {
        callback: Arc<Mutex<Option<AudioCallback>>>,
        channels: u16,
    }

    impl ManualDevice {
        /// Returns the left side.
        fn run<const N: usize>(&self) -> [f32; N] {
            let channels = usize::from(self.channels);
            let mut out = vec![9.0; N * channels];
            let mut callback = self.callback.lock().unwrap();
            callback.as_mut().expect("stream is open")(&mut out);
            std::array::from_fn(|frame| out[frame * channels])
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
                sample_rate: RATE,
                channels: self.channels,
                buffer_size: 192,
                backend_name: "test".into(),
            }
        }
    }

    fn started(source: &[f32]) -> (PlaybackEngine, ManualDevice, TelemetryReader) {
        let device = ManualDevice {
            channels: 2,
            ..ManualDevice::default()
        };
        let (writer, reader) = telemetry_channel();
        let mut engine = PlaybackEngine::new(Box::new(device.clone()), snapshot(source), writer);
        engine.start().unwrap();
        (engine, device, reader)
    }

    #[test]
    fn applies_commands_and_reports_telemetry() {
        let (mut engine, device, mut telemetry) = started(&SOURCE);
        engine.send(RtCommand::Seek(1)).unwrap();
        engine.send(RtCommand::SetLoop(true)).unwrap();
        engine.send(RtCommand::Play).unwrap();
        assert_eq!(device.run(), [0.2, 0.3, 0.1]);
        let expected = Telemetry {
            position: 1,
            latency_ms: 4.0,
            playing: true,
            looping: true,
            buffer_frames: 192,
            sample_rate: RATE,
            peak: 0.3,
            bpm: 120.0,
            track_count: 1,
            levels: TrackLevels::new([[0.3, 0.0]]),
            master_levels: [0.3, 0.0],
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
    fn playback_goes_on_after_the_last_clip() {
        let (mut engine, device, mut telemetry) = started(&SOURCE);
        engine.send(RtCommand::Play).unwrap();
        assert_eq!(device.run(), [0.1, 0.2, 0.3, 0.0]);
        let end = *telemetry.read();
        assert_eq!((end.position, end.playing), (4, true));
    }

    #[test]
    fn playback_state_survives_a_restart() {
        let (mut engine, device, mut telemetry) = started(&SOURCE);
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

    /// The old snapshot has to come back to this thread before anything of it is freed.
    #[test]
    fn swaps_snapshots_while_the_stream_runs() {
        let (mut engine, device, _telemetry) = started(&[0.1; 8]);
        engine.send(RtCommand::Play).unwrap();
        assert_eq!(device.run(), [0.1]);

        assert!(engine.is_ready_for_snapshot());
        engine.set_snapshot(snapshot(&[0.5; 8]));
        // The callback has not run yet.
        assert!(!engine.is_ready_for_snapshot());
        assert!(engine.take_retired().is_empty());
        assert_eq!(device.run(), [0.5]);
        assert!(engine.is_ready_for_snapshot());
        let mut retired = engine.take_retired();
        assert_eq!(retired.len(), 1);
        assert!(Arc::get_mut(&mut retired[0]).is_some());

        // One that is still waiting when the stream closes counts as well.
        engine.set_snapshot(snapshot(&[0.7; 8]));
        engine.stop().unwrap();
        assert_eq!(engine.take_retired().len(), 1);
        engine.start().unwrap();
        assert_eq!(device.run(), [0.7]);

        // Without a stream, there is nobody to wait for.
        engine.stop().unwrap();
        engine.set_snapshot(snapshot(&[0.9; 8]));
        assert_eq!(engine.take_retired().len(), 1);
        assert!(engine.is_ready_for_snapshot());
    }

    /// If the control thread does not collect old snapshots, the audio thread keeps playing
    /// the current one instead of dropping any.
    #[test]
    fn new_snapshots_wait_while_the_old_ones_are_not_collected() {
        let (mut engine, device, _telemetry) = started(&[0.1; 8]);
        engine.send(RtCommand::Play).unwrap();
        let stream = engine.stream.as_mut().unwrap();
        for level in [0.2, 0.3, 0.4] {
            let new = Arc::new(snapshot(&[level; 8]));
            assert!(stream.new_snapshots.push(new).is_ok());
            device.run::<1>();
        }
        assert_eq!(device.run(), [0.3]);
        assert_eq!(engine.take_retired().len(), 2);
        assert_eq!(device.run(), [0.4]);
        assert_eq!(engine.take_retired().len(), 1);
    }

    #[test]
    fn plays_through_a_plugin_and_reports_it() {
        let (mut slot, plugin) = test_plugin::slot::<2>(RATE, MAX_BLOCK_FRAMES);
        let (mut engine, device, mut telemetry) = started(&[0.1; 8]);
        let with_plugin = |processor| {
            let mut snapshot = snapshot(&[0.1; 8]);
            snapshot.set_plugin(StripId::Track(1), 5, processor);
            snapshot
        };
        engine.set_snapshot(with_plugin(Some(plugin)));
        engine.send(RtCommand::Play).unwrap();
        slot.set_param(GAIN_ID, 2.0).unwrap();
        assert_eq!(device.run(), [0.2]);
        let now = *telemetry.read();
        assert_eq!(now.plugin_strip, Some(StripId::Track(1)));
        assert_eq!(now.loaded_plugin.unwrap().as_str(), "Test Gain");
        assert_eq!(now.params.values(), [2.0]);

        // It moves along to the next snapshot, and when the stream is reopened.
        engine.set_snapshot(with_plugin(None));
        assert_eq!(device.run(), [0.2]);
        engine.stop().unwrap();
        assert!(telemetry.read().loaded_plugin.is_some());
        engine.start().unwrap();
        assert_eq!(device.run(), [0.2]);

        // Without it, it comes back with the old snapshot.
        for mut snapshot in engine.take_retired() {
            assert!(
                Arc::get_mut(&mut snapshot)
                    .unwrap()
                    .take_plugins()
                    .is_empty()
            );
        }
        engine.set_snapshot(snapshot(&[0.1; 8]));
        assert_eq!(device.run(), [0.1]);
        assert!(telemetry.read().loaded_plugin.is_none());
        let mut retired = engine.take_retired().remove(0);
        let (instance, plugin) = Arc::get_mut(&mut retired).unwrap().take_plugins().remove(0);
        assert_eq!(instance, 5);
        slot.close(plugin);
    }

    /// The real thing: snapshots go back and forth between two threads.
    #[test]
    fn snapshots_cross_threads() {
        let (mut engine, device, _telemetry) = started(&[0.5; 8]);
        engine.send(RtCommand::SetLoop(true)).unwrap();
        engine.send(RtCommand::Play).unwrap();
        let done = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&done);
        let audio = thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                assert_eq!(device.run::<64>(), [0.5; 64]);
            }
        });
        let mut retired = 0;
        for _ in 0..200 {
            while !engine.is_ready_for_snapshot() {
                thread::yield_now();
            }
            engine.set_snapshot(snapshot(&[0.5; 8]));
            retired += engine.take_retired().len();
        }
        while !engine.is_ready_for_snapshot() {
            thread::yield_now();
        }
        done.store(true, Ordering::Relaxed);
        audio.join().unwrap();
        assert_eq!(retired + engine.take_retired().len(), 200);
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
        let (mut engine, device, mut telemetry) = started(&SOURCE);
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
        const FRAMES: usize = MAX_BLOCK_FRAMES * 2 + 10;
        let source: Vec<f32> = (0..FRAMES).map(|i| i as f32).collect();
        let (mut engine, device, _telemetry) = started(&source);
        engine.send(RtCommand::Play).unwrap();
        assert_eq!(device.run::<FRAMES>().to_vec(), source);
    }
}
