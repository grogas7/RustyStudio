//! Owns the arrangement with its audio and plugins, and keeps a [`PlaybackEngine`] playing it
//! on the chosen device.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use trackrust_core::arrangement::{
    Arrangement, Clip, TimeSelection, Track, peaks, samples_to_beats,
};
use trackrust_core::message::{BackendKind, DeviceInfo, RtCommand, TelemetryWriter};
use trackrust_core::mixer::{
    ArrangementSnapshot, ClipSamples, MAX_BLOCK_FRAMES, SampleRateMismatch, check_sample_rate,
};
use trackrust_core::plugin::{
    EditorState, ParamInfo, PluginDescriptor, PluginProcessor, PluginSlot,
};

use super::backend::open_backend;
use super::tone::test_tone;
use super::{AudioBackend, AudioCallback, AudioError, PlaybackEngine, load_wav};

const INITIAL_TRACKS: usize = 4;

type OpenBackend = dyn Fn(BackendKind) -> Result<Box<dyn AudioBackend>, AudioError>;

/// A playback engine together with its current backend and everything that it plays.
///
/// Stays on one thread, as plugins and some audio devices require.
///
/// Every change to the arrangement is sent to the audio thread as a new snapshot, see
/// [`mixer`](trackrust_core::mixer). Several changes in quick succession may share one.
pub struct Player {
    engine: PlaybackEngine,
    /// `None` until a device has been opened.
    backend: Option<BackendKind>,
    arrangement: Arrangement,
    /// The audio of every clip.
    samples: ClipSamples,
    /// The plugin of each track that has one.
    plugins: BTreeMap<u64, LoadedPlugin>,
    /// Plugins that are not wanted any more, until the audio thread has given them back.
    closing: Vec<LoadedPlugin>,
    selected_track: Option<u64>,
    /// Whether the engine still plays an older version of the arrangement.
    snapshot_outdated: bool,
    /// See [`take_arrangement_changed`](Self::take_arrangement_changed).
    arrangement_changed: bool,
    next_track_id: u64,
    next_clip_id: u64,
    next_instance: u64,
    open_backend: Box<OpenBackend>,
}

/// The control half of a plugin.
struct LoadedPlugin {
    /// Tells the plugin apart from others that were on the same track before.
    instance: u64,
    slot: PluginSlot,
    /// The audio half, while it is not in a snapshot.
    processor: Option<Box<PluginProcessor>>,
}

/// The plugin on a track, for display.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginStatus {
    pub descriptor: PluginDescriptor,
    pub params: Vec<ParamInfo>,
    pub editor: EditorState,
}

impl Player {
    /// Creates a player with a few empty tracks and without a device. See
    /// [`open`](Self::open).
    pub fn new(telemetry: TelemetryWriter) -> Self {
        Self::with_backends(telemetry, Box::new(open_backend))
    }

    fn with_backends(telemetry: TelemetryWriter, open_backend: Box<OpenBackend>) -> Self {
        // Without a device there is no sample rate, so there is nothing to prepare yet.
        let nothing = ArrangementSnapshot::empty();
        let mut player = Self {
            engine: PlaybackEngine::new(Box::new(NoDevice), nothing, telemetry),
            backend: None,
            arrangement: Arrangement::default(),
            samples: ClipSamples::new(),
            plugins: BTreeMap::new(),
            closing: Vec::new(),
            selected_track: None,
            snapshot_outdated: true,
            arrangement_changed: true,
            next_track_id: 1,
            next_clip_id: 1,
            next_instance: 1,
            open_backend,
        };
        for _ in 0..INITIAL_TRACKS {
            player.add_track();
        }
        player
    }

    /// Opens the best backend that can play all clips, paused: ASIO if this build has it,
    /// then WASAPI. Calls `on_fallback` for each backend that is passed over.
    pub fn open(
        &mut self,
        mut on_fallback: impl FnMut(BackendKind, &AudioError),
    ) -> Result<(), AudioError> {
        let mut backends = BackendKind::ALL.iter().rev().peekable();
        while let Some(backend) = backends.next() {
            match self.switch(*backend) {
                Err(error) if backends.peek().is_some() => on_fallback(*backend, &error),
                result => return result,
            }
        }
        Err(AudioError::DeviceNotFound)
    }

    /// Moves playback to another backend, continuing where it was. Fails if there are clips
    /// that do not have the new device's sample rate.
    pub fn set_backend(&mut self, backend: BackendKind) -> Result<(), AudioError> {
        if self.backend == Some(backend) {
            return Ok(());
        }
        self.switch(backend)
    }

    pub fn arrangement(&self) -> &Arrangement {
        &self.arrangement
    }

    /// Whether the arrangement has changed since the last call.
    pub fn take_arrangement_changed(&mut self) -> bool {
        std::mem::take(&mut self.arrangement_changed)
    }

    pub fn add_track(&mut self) {
        self.arrangement.add_track(self.next_track_id);
        self.next_track_id += 1;
        self.changed();
    }

    /// Removes a track with its clips and its plugin.
    pub fn remove_track(&mut self, track_id: u64) {
        self.unload_plugin(track_id);
        self.arrangement.remove_track(track_id);
        let clips = &self.arrangement.clips;
        self.samples
            .retain(|id, _| clips.iter().any(|clip| clip.id == *id));
        self.changed();
    }

    /// Changes a track's settings, unless it has been removed in the meantime.
    pub fn edit_track(&mut self, track_id: u64, edit: impl FnOnce(&mut Track)) {
        if let Some(track) = self.arrangement.track_mut(track_id) {
            edit(track);
            self.changed();
        }
    }

    pub fn set_bpm(&mut self, bpm: f64) {
        self.arrangement.set_bpm(bpm);
        self.changed();
    }

    /// See [`Arrangement::set_loop_range`].
    pub fn set_loop_range(&mut self, range: Option<TimeSelection>) {
        self.arrangement.set_loop_range(range);
        self.changed();
    }

    /// Chooses the track whose plugin is part of the telemetry.
    pub fn select_track(&mut self, track_id: u64) {
        self.selected_track = Some(track_id);
        self.snapshot_outdated = true;
        self.sync();
    }

    /// Adds a WAV file to a track and returns the ID of the new clip. The file has to have
    /// the device's sample rate, if a device is open.
    pub fn import_clip(
        &mut self,
        track_id: u64,
        path: &Path,
        start_beat: f64,
    ) -> Result<u64, AudioError> {
        let wav = load_wav(path)?;
        self.add_clip(
            track_id,
            path.to_owned(),
            wav.samples,
            wav.sample_rate,
            start_beat,
        )
    }

    /// Adds a short tone at the start of a track. A device has to be open.
    pub fn add_test_tone(&mut self, track_id: u64) -> Result<u64, AudioError> {
        let sample_rate = self.engine.device_info().sample_rate;
        let samples = test_tone(sample_rate);
        self.add_clip(
            track_id,
            "440 Hz test tone".into(),
            samples,
            sample_rate,
            0.0,
        )
    }

    fn add_clip(
        &mut self,
        track_id: u64,
        source_path: PathBuf,
        samples: Vec<f32>,
        sample_rate: u32,
        start_beat: f64,
    ) -> Result<u64, AudioError> {
        if self.arrangement.track(track_id).is_none() {
            return Err(AudioError::TrackNotFound);
        }
        let clip = Clip {
            id: self.next_clip_id,
            track_id,
            start_beat: start_beat.max(0.0),
            length_beats: samples_to_beats(samples.len(), self.arrangement.bpm, sample_rate),
            source_path,
            offset_samples: 0,
            sample_rate,
            peak: Arc::new(peaks(&samples)),
        };
        if self.backend.is_some() {
            let device = self.engine.device_info().sample_rate;
            check_sample_rate(std::slice::from_ref(&clip), device)?;
        }
        self.next_clip_id += 1;
        let id = clip.id;
        self.samples.insert(id, Arc::new(samples));
        self.arrangement.clips.push(clip);
        self.changed();
        Ok(id)
    }

    pub fn remove_clip(&mut self, clip_id: u64) {
        self.arrangement.clips.retain(|clip| clip.id != clip_id);
        self.samples.remove(&clip_id);
        self.changed();
    }

    /// Loads a plugin and puts it on a track in place of the current one, which is kept if
    /// this fails.
    pub fn load_plugin(
        &mut self,
        track_id: u64,
        descriptor: &PluginDescriptor,
    ) -> Result<(), AudioError> {
        if self.backend.is_none() {
            return Err(AudioError::DeviceNotFound);
        }
        if self.arrangement.track(track_id).is_none() {
            return Err(AudioError::TrackNotFound);
        }
        let sample_rate = self.engine.device_info().sample_rate;
        let (slot, processor) = PluginSlot::new(descriptor, sample_rate, MAX_BLOCK_FRAMES)?;
        self.install_plugin(track_id, slot, processor);
        Ok(())
    }

    fn install_plugin(&mut self, track_id: u64, slot: PluginSlot, processor: Box<PluginProcessor>) {
        self.unload_plugin(track_id);
        if let Some(track) = self.arrangement.track_mut(track_id) {
            track.plugin = Some(slot.descriptor().clone());
        }
        let plugin = LoadedPlugin {
            instance: self.next_instance,
            slot,
            processor: Some(processor),
        };
        self.next_instance += 1;
        self.plugins.insert(track_id, plugin);
        self.changed();
    }

    /// Takes a track's plugin out of the signal path and shuts it down as soon as the audio
    /// thread has given it back.
    pub fn unload_plugin(&mut self, track_id: u64) {
        let Some(mut plugin) = self.plugins.remove(&track_id) else {
            return;
        };
        if let Some(track) = self.arrangement.track_mut(track_id) {
            track.plugin = None;
        }
        plugin.slot.close_editor();
        match plugin.processor.take() {
            // It has not been sent yet.
            Some(processor) => plugin.slot.close(processor),
            None => self.closing.push(plugin),
        }
        self.changed();
    }

    /// Does nothing if the plugin has been unloaded in the meantime, like the methods below.
    pub fn set_plugin_param(
        &mut self,
        track_id: u64,
        param_id: u32,
        value: f64,
    ) -> Result<(), AudioError> {
        match self.plugins.get_mut(&track_id) {
            Some(plugin) => Ok(plugin.slot.set_param(param_id, value)?),
            None => Ok(()),
        }
    }

    /// Opens the plugin's own window. This thread has to handle its messages.
    pub fn open_plugin_editor(&mut self, track_id: u64) -> Result<(), AudioError> {
        match self.plugins.get_mut(&track_id) {
            Some(plugin) => Ok(plugin.slot.open_editor()?),
            None => Ok(()),
        }
    }

    pub fn close_plugin_editor(&mut self, track_id: u64) {
        if let Some(plugin) = self.plugins.get_mut(&track_id) {
            plugin.slot.close_editor();
        }
    }

    /// The plugin on a track with its parameters and the state of its editor.
    pub fn plugin_status(&mut self, track_id: u64) -> Option<PluginStatus> {
        let slot = &mut self.plugins.get_mut(&track_id)?.slot;
        Some(PluginStatus {
            params: slot.params(),
            editor: slot.editor_state(),
            descriptor: slot.descriptor().clone(),
        })
    }

    /// Sends outstanding changes to the audio thread, shuts down plugins that it has given
    /// back, and lets the others and their editors do their work on this thread. To be called
    /// regularly. Returns the tracks whose [`plugin_status`](Self::plugin_status) may have
    /// changed.
    pub fn update(&mut self) -> Vec<u64> {
        self.sync();
        self.plugins
            .iter_mut()
            .filter_map(|(track_id, plugin)| plugin.slot.update().then_some(*track_id))
            .collect()
    }

    pub fn engine(&self) -> &PlaybackEngine {
        &self.engine
    }

    pub fn engine_mut(&mut self) -> &mut PlaybackEngine {
        &mut self.engine
    }

    /// The backend in use, or `None` if no device could be opened.
    pub fn backend(&self) -> Option<BackendKind> {
        self.backend
    }

    fn changed(&mut self) {
        self.arrangement_changed = true;
        self.snapshot_outdated = true;
        self.sync();
    }

    /// Sends the arrangement to the audio thread if it has changed. If the thread has not
    /// picked up the previous version yet, this waits for the next call.
    fn sync(&mut self) {
        self.collect_plugins();
        if self.snapshot_outdated && self.backend.is_some() && self.engine.is_ready_for_snapshot() {
            // Only fails if a clip has another sample rate, which `add_clip` and `switch`
            // do not let happen.
            let result = self.send_snapshot();
            debug_assert!(result.is_ok());
            // Returns the old snapshot at once if there is no stream.
            self.collect_plugins();
        }
    }

    /// Builds a snapshot of the arrangement and gives it to the engine, together with the
    /// plugins that are not there yet.
    fn send_snapshot(&mut self) -> Result<(), SampleRateMismatch> {
        let sample_rate = self.engine.device_info().sample_rate;
        let mut snapshot = ArrangementSnapshot::new(&self.arrangement, &self.samples, sample_rate)?;
        snapshot.set_selected(self.selected_track);
        for (track_id, plugin) in &mut self.plugins {
            snapshot.set_plugin(*track_id, plugin.instance, plugin.processor.take());
        }
        self.engine.set_snapshot(snapshot);
        self.snapshot_outdated = false;
        Ok(())
    }

    /// Drops the snapshots that the audio thread has finished with, and closes the plugins
    /// that are left in them.
    fn collect_plugins(&mut self) {
        for mut snapshot in self.engine.take_retired() {
            if let Some(snapshot) = Arc::get_mut(&mut snapshot) {
                self.receive_plugins(snapshot.take_plugins());
            }
        }
    }

    fn receive_plugins(&mut self, returned: Vec<(u64, Box<PluginProcessor>)>) {
        for (instance, processor) in returned {
            let closing = self.closing.iter().position(|p| p.instance == instance);
            if let Some(index) = closing {
                self.closing.swap_remove(index).slot.close(processor);
            } else if let Some(plugin) = self.plugins.values_mut().find(|p| p.instance == instance)
            {
                // Still in use, so it goes along with the next snapshot.
                plugin.processor = Some(processor);
                self.snapshot_outdated = true;
            }
        }
    }

    /// Reopens the stream with another backend, at the same time and in the same play state.
    /// On failure the previous stream is restored.
    ///
    /// The plugins move along. If one of them cannot run at the new sample rate, that is an
    /// error too, and it is removed.
    fn switch(&mut self, backend: BackendKind) -> Result<(), AudioError> {
        // Close the old stream first: the new device may be the same hardware, and
        // only one ASIO driver can be loaded at a time.
        let old_rate = self.engine.device_info().sample_rate;
        let _ = self.engine.stop();
        let old_position = self.engine.position();
        let old_playing = self.engine.is_playing();

        let opened = (self.open_backend)(backend).and_then(|device| {
            let sample_rate = device.device_info().sample_rate;
            check_sample_rate(&self.arrangement.clips, sample_rate)?;
            Ok((device, sample_rate))
        });
        let error = match opened {
            Ok((device, sample_rate)) => {
                let position = rescale(old_position, old_rate, sample_rate);
                let old_device = self.engine.replace_device(device, position, old_playing);
                match self.restart(sample_rate) {
                    Ok(()) => {
                        self.backend = Some(backend);
                        return Ok(());
                    }
                    Err(error) => {
                        self.engine
                            .replace_device(old_device, old_position, old_playing);
                        error
                    }
                }
            }
            Err(error) => error,
        };

        // The plugins ran at this rate before. If one of them fails now, play without it.
        if self.backend.is_some()
            && self
                .restart(old_rate)
                .or_else(|_| self.restart(old_rate))
                .is_err()
        {
            // The old device is gone too.
            self.engine.send(RtCommand::Pause)?;
        }
        Err(error)
    }

    /// Prepares the plugins and the snapshot for the engine's current device and opens the
    /// stream, which has to be closed.
    fn restart(&mut self, sample_rate: u32) -> Result<(), AudioError> {
        self.fit_plugins(sample_rate)?;
        self.send_snapshot()?;
        self.collect_plugins();
        self.engine.start()
    }

    /// Restarts the plugins that run at another sample rate. The stream has to be closed.
    /// Removes those that fail to restart, and returns the first error.
    fn fit_plugins(&mut self, sample_rate: u32) -> Result<(), AudioError> {
        self.collect_plugins();
        let returned = self.engine.take_plugins();
        self.receive_plugins(returned);
        let outdated: Vec<u64> = self
            .plugins
            .iter()
            .filter(|(_, plugin)| plugin.slot.sample_rate() != sample_rate)
            .map(|(track_id, _)| *track_id)
            .collect();
        let mut result = Ok(());
        for track_id in outdated {
            let Some(plugin) = self.plugins.get_mut(&track_id) else {
                continue;
            };
            let restarted = match plugin.processor.take() {
                Some(processor) => plugin.slot.set_sample_rate(processor, sample_rate),
                // Lost with a stream that did not shut down.
                None => continue,
            };
            match restarted {
                Ok(processor) => plugin.processor = Some(processor),
                Err(error) => {
                    self.plugins.remove(&track_id);
                    if let Some(track) = self.arrangement.track_mut(track_id) {
                        track.plugin = None;
                    }
                    self.arrangement_changed = true;
                    result = result.and(Err(error.into()));
                }
            }
        }
        result
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        // The plugins have to be shut down before the engine drops their audio halves.
        let _ = self.engine.stop();
        self.collect_plugins();
        let returned = self.engine.take_plugins();
        self.receive_plugins(returned);
        for (_, mut plugin) in std::mem::take(&mut self.plugins) {
            if let Some(processor) = plugin.processor.take() {
                plugin.slot.close(processor);
            }
        }
    }
}

/// Converts a position between sample rates.
fn rescale(position: usize, from: u32, to: u32) -> usize {
    if from == to || from == 0 {
        return position;
    }
    (position as f64 * f64::from(to) / f64::from(from)) as usize
}

/// Stands in until a real device has been opened.
struct NoDevice;

impl AudioBackend for NoDevice {
    fn start(&mut self, _: AudioCallback) -> Result<(), AudioError> {
        Err(AudioError::DeviceNotFound)
    }

    fn stop(&mut self) -> Result<(), AudioError> {
        Ok(())
    }

    fn set_buffer_size(&mut self, _: u32) -> Result<(), AudioError> {
        Err(AudioError::DeviceNotFound)
    }

    fn reported_latency(&self) -> Duration {
        Duration::ZERO
    }

    fn device_info(&self) -> DeviceInfo {
        DeviceInfo {
            name: "no device".into(),
            sample_rate: 0,
            channels: 0,
            buffer_size: 0,
            backend_name: "none".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use trackrust_core::message::{Telemetry, TelemetryReader, telemetry_channel};
    use trackrust_core::plugin::test_plugin::{self, GAIN_ID};
    #[cfg(windows)]
    use trackrust_core::plugin::vst3_test_plugin::{self, EDITOR_GAIN};

    /// The audio callback of whichever [`FakeDevice`] is running.
    type Running = Arc<Mutex<Option<AudioCallback>>>;

    /// Runs at the sample rate given to [`player`], or fails to start if that is 1.
    struct FakeDevice {
        sample_rate: u32,
        running: Running,
    }

    impl AudioBackend for FakeDevice {
        fn start(&mut self, callback: AudioCallback) -> Result<(), AudioError> {
            if self.sample_rate == 1 {
                return Err(AudioError::StreamError("busy".into()));
            }
            *self.running.lock().unwrap() = Some(callback);
            Ok(())
        }
        fn stop(&mut self) -> Result<(), AudioError> {
            *self.running.lock().unwrap() = None;
            Ok(())
        }
        fn set_buffer_size(&mut self, _: u32) -> Result<(), AudioError> {
            Ok(())
        }
        fn reported_latency(&self) -> Duration {
            Duration::ZERO
        }
        fn device_info(&self) -> DeviceInfo {
            DeviceInfo {
                name: "fake".into(),
                sample_rate: self.sample_rate,
                channels: 2,
                buffer_size: 100,
                backend_name: "test".into(),
            }
        }
    }

    struct Fixture {
        player: Player,
        running: Running,
        telemetry: TelemetryReader,
    }

    impl Fixture {
        /// Runs a callback of 100 frames.
        fn run(&mut self) -> Telemetry {
            let mut callback = self.running.lock().unwrap();
            callback.as_mut().expect("running")(&mut [0.0; 200]);
            *self.telemetry.read()
        }

        fn switch(&mut self) -> Result<(), AudioError> {
            self.player.switch(BackendKind::Wasapi)
        }

        fn play(&mut self) {
            self.player.engine_mut().send(RtCommand::Play).unwrap();
        }

        /// Adds a clip of constant level at the start of a track.
        fn add_clip(&mut self, track_id: u64, level: f32, sample_rate: u32) {
            self.player
                .add_clip(
                    track_id,
                    "a.wav".into(),
                    vec![level; 10_000],
                    sample_rate,
                    0.0,
                )
                .unwrap();
        }

        fn install(&mut self, track_id: u64, sample_rate: u32) {
            let (slot, processor) = test_plugin::slot::<2>(sample_rate, MAX_BLOCK_FRAMES);
            self.player.install_plugin(track_id, slot, processor);
        }
    }

    /// A player whose devices run at `rates`, one after the other.
    fn player(rates: &'static [u32]) -> Fixture {
        let running = Running::default();
        let devices = Arc::clone(&running);
        let rates = Mutex::new(rates.iter());
        let open = move |_| -> Result<Box<dyn AudioBackend>, AudioError> {
            let next = rates.lock().unwrap().next();
            Ok(Box::new(FakeDevice {
                sample_rate: *next.ok_or(AudioError::DeviceNotFound)?,
                running: Arc::clone(&devices),
            }))
        };
        let (writer, telemetry) = telemetry_channel();
        let mut fixture = Fixture {
            player: Player::with_backends(writer, Box::new(open)),
            running,
            telemetry,
        };
        fixture.switch().unwrap();
        fixture
    }

    fn centred(level: f32) -> f32 {
        level * std::f32::consts::FRAC_1_SQRT_2
    }

    #[track_caller]
    fn assert_near(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-5, "{a} is not {b}");
    }

    #[test]
    fn starts_with_empty_tracks() {
        let mut fixture = player(&[8_000]);
        let now = fixture.run();
        assert_eq!((now.track_count, now.bpm), (4, 120.0));
        assert_eq!(fixture.player.arrangement().tracks[3].name, "Track 4");
    }

    #[test]
    fn changes_reach_the_audio_thread() {
        let mut fixture = player(&[8_000]);
        fixture.add_clip(1, 0.5, 8_000);
        fixture.add_clip(2, 0.25, 8_000);
        fixture.play();
        fixture.run();
        // The second clip did not fit into the queue and is sent now.
        fixture.player.update();
        let now = fixture.run();
        assert_near(now.levels.get(0), centred(0.5));
        assert_near(now.levels.get(1), centred(0.25));
        assert_near(now.peak, centred(0.75));

        fixture.player.edit_track(1, |track| track.set_gain(0.0));
        fixture.player.edit_track(2, |track| track.set_pan(1.0));
        fixture.player.add_track();
        fixture.player.set_bpm(60.0);
        for _ in 0..2 {
            fixture.run();
            fixture.player.update();
        }
        let now = fixture.run();
        assert_near(now.peak, 0.25);
        assert_eq!((now.track_count, now.bpm), (5, 60.0));

        fixture.player.remove_track(2);
        assert_eq!(fixture.player.samples.len(), 1);
        fixture.run();
        assert_eq!(fixture.run().peak, 0.0);
    }

    #[test]
    fn switching_backend_continues_at_the_same_time() {
        let mut fixture = player(&[8_000, 16_000]);
        fixture.play();
        assert_eq!(fixture.run().position, 100);
        fixture.switch().unwrap();
        let now = fixture.run();
        assert_eq!((now.position, now.playing), (300, true));
        assert_eq!(now.sample_rate, 16_000);
    }

    #[test]
    fn failed_switches_restore_the_previous_stream() {
        // The second device cannot start, and there is no third.
        let mut fixture = player(&[8_000, 1]);
        fixture.play();
        for _ in 0..2 {
            assert!(fixture.switch().is_err());
        }
        let now = fixture.run();
        assert_eq!((now.position, now.playing), (100, true));
        assert_eq!(now.sample_rate, 8_000);
    }

    #[test]
    fn clips_only_play_at_their_own_sample_rate() {
        let mut fixture = player(&[8_000, 16_000]);
        let result = fixture
            .player
            .add_clip(1, "folder/a.wav".into(), vec![0.5; 10], 44_100, 0.0);
        let Err(error) = result else {
            panic!("accepted");
        };
        let message = error.to_string();
        assert!(message.contains("a.wav is 44100 Hz") && message.contains("8000 Hz"));
        assert!(fixture.player.arrangement().clips.is_empty());

        // A device with another rate is refused, and playback goes on as before.
        fixture.add_clip(1, 0.5, 8_000);
        fixture.play();
        fixture.run();
        assert!(matches!(
            fixture.switch(),
            Err(AudioError::SampleRateMismatch(_))
        ));
        let now = fixture.run();
        assert_eq!((now.sample_rate, now.playing), (8_000, true));
        assert_near(now.peak, centred(0.5));
    }

    #[test]
    fn imports_wav_files() {
        let path = std::env::temp_dir().join(format!("trackrust-{}-load.wav", std::process::id()));
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 8_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for _ in 0..4_000 {
            writer.write_sample(16_384_i16).unwrap();
        }
        writer.finalize().unwrap();

        let mut fixture = player(&[8_000]);
        let imported = fixture.player.import_clip(2, &path, 1.5);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(imported, Ok(1));
        let clip = &fixture.player.arrangement().clips[0];
        // Half a second is one beat.
        assert_eq!((clip.start_beat, clip.length_beats), (1.5, 1.0));
        assert_eq!((clip.track_id, clip.sample_rate), (2, 8_000));
        assert_eq!(clip.peak.len(), 4_000_usize.div_ceil(256));
        assert_eq!(clip.peak[0], (0.5, 0.5));

        let missing = Path::new("missing.wav");
        assert!(fixture.player.import_clip(1, missing, 0.0).is_err());
        fixture.player.remove_clip(1);
        assert!(fixture.player.arrangement().clips.is_empty());
        assert_eq!(
            fixture
                .player
                .add_clip(99, "a.wav".into(), vec![0.5], 8_000, 0.0),
            Err(AudioError::TrackNotFound)
        );
    }

    #[test]
    fn every_track_has_its_own_plugin() {
        let mut fixture = player(&[8_000]);
        fixture.add_clip(1, 0.5, 8_000);
        fixture.run();
        fixture.install(1, 8_000);
        fixture.run();
        fixture.install(3, 8_000);
        fixture.play();
        fixture.run();
        fixture.player.set_plugin_param(1, GAIN_ID, 0.5).unwrap();
        fixture.player.select_track(1);
        let now = fixture.run();
        assert_near(now.peak, centred(0.25));
        assert_eq!(
            (now.plugin_track, now.params.values()),
            (Some(1), &[0.5][..])
        );

        fixture.player.select_track(3);
        fixture.run();
        let now = fixture.run();
        assert_eq!(
            (now.plugin_track, now.params.values()),
            (Some(3), &[1.0][..])
        );
        let status = fixture.player.plugin_status(1).unwrap();
        assert_eq!(status.params[0].current, 0.5);
        assert!(fixture.player.plugin_status(2).is_none());
        // The CLAP test plugin has no editor.
        assert_eq!(status.editor, EditorState::Unavailable);
        assert!(fixture.player.open_plugin_editor(1).is_err());

        // Unloading waits for the audio thread, but not here.
        fixture.player.unload_plugin(1);
        assert!(fixture.player.plugin_status(1).is_none());
        assert_eq!(fixture.player.arrangement().tracks[0].plugin, None);
        assert_eq!(fixture.player.closing.len(), 1);
        for _ in 0..2 {
            fixture.run();
            fixture.player.update();
        }
        assert!(fixture.player.closing.is_empty());
        assert_near(fixture.run().levels.get(0), centred(0.5));

        // Commands for a plugin that is gone are harmless.
        assert_eq!(fixture.player.set_plugin_param(1, GAIN_ID, 1.0), Ok(()));
        assert_eq!(fixture.player.open_plugin_editor(1), Ok(()));
    }

    /// Replaces a plugin again and again without the audio thread taking part in between.
    #[test]
    fn plugins_that_were_never_used_are_closed_as_well() {
        let mut fixture = player(&[8_000]);
        for _ in 0..5 {
            fixture.install(1, 8_000);
        }
        fixture.player.remove_track(1);
        for _ in 0..3 {
            fixture.run();
            fixture.player.update();
        }
        assert!(fixture.player.closing.is_empty() && fixture.player.plugins.is_empty());
        assert_eq!(fixture.run().track_count, 3);
    }

    #[test]
    fn plugins_follow_the_sample_rate() {
        let mut fixture = player(&[8_000, 16_000, 1]);
        fixture.install(1, 8_000);
        fixture.player.select_track(1);
        fixture.player.set_plugin_param(1, GAIN_ID, 0.5).unwrap();
        fixture.run();
        fixture.player.update();
        assert_eq!(fixture.run().params.values(), [0.5]);

        fixture.switch().unwrap();
        let now = fixture.run();
        assert_eq!((now.sample_rate, now.params.values()), (16_000, &[0.5][..]));
        let rate = |fixture: &Fixture| fixture.player.plugins[&1].slot.sample_rate();
        assert_eq!(rate(&fixture), 16_000);

        // The third device fails to start, so the plugin returns to the previous rate.
        assert!(fixture.switch().is_err());
        assert_eq!(rate(&fixture), 16_000);
        assert!(fixture.run().loaded_plugin.is_some());
        assert_eq!(
            fixture.player.plugin_status(1).unwrap().params[0].current,
            0.5
        );
    }

    #[test]
    fn a_plugin_that_cannot_be_loaded_changes_nothing() {
        let mut fixture = player(&[8_000]);
        fixture.install(1, 8_000);
        let mut descriptor = test_plugin::descriptor::<2>();
        descriptor.path = "missing.clap".into();
        assert!(matches!(
            fixture.player.load_plugin(1, &descriptor),
            Err(AudioError::PluginError(_))
        ));
        assert!(fixture.player.plugin_status(1).is_some());
        assert_eq!(
            fixture.player.load_plugin(99, &descriptor),
            Err(AudioError::TrackNotFound)
        );
    }

    /// The complete way of an edit in the plugin's own window to the sound and the telemetry.
    #[cfg(windows)]
    #[test]
    fn edits_in_the_editor_change_the_sound() {
        let mut fixture = player(&[8_000]);
        fixture.add_clip(2, 0.5, 8_000);
        let (slot, processor) = vst3_test_plugin::slot(8_000, MAX_BLOCK_FRAMES);
        fixture.player.install_plugin(2, slot, processor);
        fixture.player.select_track(2);
        fixture.play();
        fixture.run();
        fixture.player.update();
        assert_near(fixture.run().peak, centred(0.5));

        // The test plugin's editor turns down the gain when it opens.
        fixture.player.open_plugin_editor(2).unwrap();
        assert_eq!(fixture.player.update(), [2]);
        let editor = |fixture: &mut Fixture| fixture.player.plugin_status(2).unwrap().editor;
        assert_eq!(editor(&mut fixture), EditorState::Open);
        let now = fixture.run();
        assert_eq!(now.params.values()[0], EDITOR_GAIN);
        assert_near(now.peak, centred(0.5 * EDITOR_GAIN as f32));

        fixture.player.close_plugin_editor(2);
        assert_eq!(editor(&mut fixture), EditorState::Closed);
    }

    #[test]
    fn without_a_device_there_is_still_an_arrangement() {
        let (writer, mut reader) = telemetry_channel();
        let mut player =
            Player::with_backends(writer, Box::new(|_| Err(AudioError::DeviceNotFound)));
        assert_eq!(player.open(|_, _| {}), Err(AudioError::DeviceNotFound));
        assert!(player.engine_mut().send(RtCommand::Play).is_err());
        assert!(!reader.read().playing);
        player.add_track();
        let added = player.add_clip(1, "a.wav".into(), vec![0.5; 10], 44_100, 0.0);
        assert!(added.is_ok());
        assert_eq!(player.arrangement().tracks.len(), 5);
    }
}
