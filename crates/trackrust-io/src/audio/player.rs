//! Owns the arrangement with its audio and plugins, and keeps a [`PlaybackEngine`] playing it
//! on the chosen device.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use trackrust_core::arrangement::{Arrangement, Clip, Track, peaks, samples_to_beats};
use trackrust_core::edit::EditCommand;
use trackrust_core::master::Master;
use trackrust_core::message::{BackendKind, DeviceInfo, RtCommand, TelemetryWriter};
use trackrust_core::mixer::{
    ArrangementSnapshot, ClipSamples, MAX_BLOCK_FRAMES, SampleRateMismatch, check_sample_rate,
};
use trackrust_core::plugin::{
    EditorState, ParamInfo, PluginDescriptor, PluginProcessor, PluginSlot,
};
use trackrust_core::undo::UndoStack;

use super::backend::open_backend;
use super::tone::test_tone;
use super::{AudioBackend, AudioCallback, AudioError, PlaybackEngine, load_wav};

const INITIAL_TRACKS: u64 = 4;

type OpenBackend = dyn Fn(BackendKind) -> Result<Box<dyn AudioBackend>, AudioError>;

/// A playback engine together with its current backend and everything that it plays.
///
/// Stays on one thread, as plugins and some audio devices require.
///
/// Every change to the arrangement is sent to the audio thread as a new snapshot, see
/// [`mixer`](trackrust_core::mixer). Several changes in quick succession may share one.
/// Undoing and redoing are no different: the history belongs to this thread, and all that
/// the audio thread gets is another snapshot.
pub struct Player {
    engine: PlaybackEngine,
    /// `None` until a device has been opened.
    backend: Option<BackendKind>,
    arrangement: Arrangement,
    history: UndoStack,
    /// The audio of every imported file that is still in use somewhere.
    samples: ClipSamples,
    /// Tells whether the audio with the same ID is still in use: every clip has a reference
    /// to its peaks, wherever it is. That may be in the arrangement, in the history, or in
    /// the clipboard of the UI.
    users: HashMap<u64, Weak<Vec<(f32, f32)>>>,
    /// The plugin of each track that has one.
    plugins: BTreeMap<u64, LoadedPlugin>,
    /// The plugins of tracks that have been removed but can be restored by undoing. They stay
    /// loaded, so that they come back exactly as they were.
    parked: BTreeMap<u64, LoadedPlugin>,
    /// The tracks that such a plugin has left or returned to since the last
    /// [`update`](Self::update).
    changed_plugins: Vec<u64>,
    /// Plugins that are not wanted any more, until the audio thread has given them back.
    closing: Vec<LoadedPlugin>,
    selected_track: Option<u64>,
    /// Whether the engine still plays an older version of the arrangement.
    snapshot_outdated: bool,
    /// See [`take_arrangement_changed`](Self::take_arrangement_changed).
    arrangement_changed: bool,
    next_track_id: u64,
    next_source_id: u64,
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
        let mut arrangement = Arrangement::default();
        for track_id in 1..=INITIAL_TRACKS {
            arrangement.add_track(track_id);
        }
        // Several loud tracks should not clip unless the user wants them to.
        arrangement.master.limiter = true;
        Self {
            engine: PlaybackEngine::new(Box::new(NoDevice), nothing, telemetry),
            backend: None,
            arrangement,
            history: UndoStack::default(),
            samples: ClipSamples::new(),
            users: HashMap::new(),
            plugins: BTreeMap::new(),
            parked: BTreeMap::new(),
            changed_plugins: Vec::new(),
            closing: Vec::new(),
            selected_track: None,
            snapshot_outdated: true,
            arrangement_changed: true,
            next_track_id: INITIAL_TRACKS + 1,
            next_source_id: 1,
            next_instance: 1,
            open_backend,
        }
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

    /// Carries out a command and makes it a step that can be undone.
    pub fn edit(&mut self, command: &EditCommand) -> Result<(), AudioError> {
        self.history.push(command, &mut self.arrangement)?;
        if let Err(error) = self.check_clips(&self.arrangement.clips) {
            self.history.cancel(&mut self.arrangement)?;
            return Err(error);
        }
        self.finish_edit();
        Ok(())
    }

    /// Takes back the last edit, if there is one.
    pub fn undo(&mut self) -> Result<(), AudioError> {
        self.history.undo(&mut self.arrangement)?;
        if let Err(error) = self.check_clips(&self.arrangement.clips) {
            self.history.redo(&mut self.arrangement)?;
            return Err(error);
        }
        self.finish_edit();
        Ok(())
    }

    /// Repeats the edit that was undone last, if there is one.
    pub fn redo(&mut self) -> Result<(), AudioError> {
        self.history.redo(&mut self.arrangement)?;
        if let Err(error) = self.check_clips(&self.arrangement.clips) {
            self.history.undo(&mut self.arrangement)?;
            return Err(error);
        }
        self.finish_edit();
        Ok(())
    }

    /// Whether there is something to undo and to redo.
    pub fn history(&self) -> (bool, bool) {
        (self.history.can_undo(), self.history.can_redo())
    }

    pub fn clear_history(&mut self) {
        self.history.clear();
        self.finish_edit();
    }

    /// Checks that the device can play these clips. An edit can bring back some that were
    /// deleted or copied while another device was in use.
    fn check_clips(&self, clips: &[Clip]) -> Result<(), AudioError> {
        if self.backend.is_some() {
            check_sample_rate(clips, self.engine.device_info().sample_rate)?;
        }
        Ok(())
    }

    /// Lets the plugins follow their tracks after an edit, and sends the result to the audio
    /// thread.
    fn finish_edit(&mut self) {
        let exists = |track_id: &u64| self.arrangement.track(*track_id).is_some();
        let removed = self.plugins.extract_if(.., |track_id, _| !exists(track_id));
        for (track_id, mut plugin) in removed {
            plugin.slot.close_editor();
            self.parked.insert(track_id, plugin);
            self.changed_plugins.push(track_id);
        }
        let restored = self.parked.extract_if(.., |track_id, _| exists(track_id));
        for (track_id, plugin) in restored {
            self.plugins.insert(track_id, plugin);
            self.changed_plugins.push(track_id);
        }
        let forgotten: Vec<LoadedPlugin> = self
            .parked
            .extract_if(.., |track_id, _| !self.history.can_restore_track(*track_id))
            .map(|(_, plugin)| plugin)
            .collect();
        for plugin in forgotten {
            self.close_plugin(plugin);
        }
        // A plugin that has been parked may have failed since then.
        for track in &mut self.arrangement.tracks {
            if !self.plugins.contains_key(&track.id) {
                track.plugin = None;
            }
        }
        self.changed();
    }

    pub fn add_track(&mut self) -> Result<(), AudioError> {
        let track = self.arrangement.new_track(self.next_track_id);
        self.next_track_id += 1;
        self.edit(&EditCommand::InsertTrack {
            index: self.arrangement.tracks.len(),
            track,
            clips: Vec::new(),
        })
    }

    /// Changes a track's settings, unless it has been removed in the meantime. These changes
    /// cannot be undone.
    pub fn edit_track(&mut self, track_id: u64, edit: impl FnOnce(&mut Track)) {
        if let Some(track) = self.arrangement.track_mut(track_id) {
            edit(track);
            self.changed();
        }
    }

    /// Changes the master. As with tracks, this cannot be undone.
    pub fn edit_master(&mut self, edit: impl FnOnce(&mut Master)) {
        edit(&mut self.arrangement.master);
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
            id: self.arrangement.new_clip_id(),
            track_id,
            start_beat: start_beat.max(0.0),
            length_beats: samples_to_beats(samples.len(), self.arrangement.bpm, sample_rate),
            source_path,
            source_id: self.next_source_id,
            source_samples: samples.len(),
            offset_samples: 0,
            sample_rate,
            peak: Arc::new(peaks(&samples)),
        };
        // Before it becomes an edit, which would replace what can be redone.
        self.check_clips(std::slice::from_ref(&clip))?;
        self.next_source_id += 1;
        let id = clip.id;
        self.users
            .insert(clip.source_id, Arc::downgrade(&clip.peak));
        self.samples.insert(clip.source_id, Arc::new(samples));
        self.edit(&EditCommand::PutClips { clips: vec![clip] })?;
        Ok(id)
    }

    /// Frees the audio that no clip can use any more.
    fn drop_unused_audio(&mut self) {
        self.users.retain(|source_id, peak| {
            let used = peak.strong_count() > 0;
            if !used {
                self.samples.remove(source_id);
            }
            used
        });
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
        self.close_plugin(plugin);
        self.changed();
    }

    /// Shuts a plugin down, as soon as the audio thread has given it back.
    fn close_plugin(&mut self, mut plugin: LoadedPlugin) {
        match plugin.processor.take() {
            Some(processor) => plugin.slot.close(processor),
            None => self.closing.push(plugin),
        }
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
        self.drop_unused_audio();
        for plugin in self.parked.values_mut() {
            plugin.slot.update();
        }
        let mut changed = std::mem::take(&mut self.changed_plugins);
        for (track_id, plugin) in &mut self.plugins {
            if plugin.slot.update() && !changed.contains(track_id) {
                changed.push(*track_id);
            }
        }
        changed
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
            // Only fails if a clip has another sample rate, which `check_clips` and `switch`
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
            } else if let Some(plugin) = self.parked.values_mut().find(|p| p.instance == instance) {
                plugin.processor = Some(processor);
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
        let mut result = Ok(());
        self.plugins.retain(|track_id, plugin| {
            let Err(error) = plugin.fit(sample_rate) else {
                return true;
            };
            if let Some(track) = self.arrangement.track_mut(*track_id) {
                track.plugin = None;
            }
            self.arrangement_changed = true;
            if result.is_ok() {
                result = Err(error);
            }
            false
        });
        // If one of these fails, its track comes back without a plugin.
        self.parked
            .retain(|_, plugin| plugin.fit(sample_rate).is_ok());
        result
    }
}

impl LoadedPlugin {
    /// Restarts the plugin if it runs at another sample rate. The stream has to be closed.
    fn fit(&mut self, sample_rate: u32) -> Result<(), AudioError> {
        if self.slot.sample_rate() != sample_rate
            // If there is none, it was lost with a stream that did not shut down.
            && let Some(processor) = self.processor.take()
        {
            self.processor = Some(self.slot.set_sample_rate(processor, sample_rate)?);
        }
        Ok(())
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        // The plugins have to be shut down before the engine drops their audio halves.
        let _ = self.engine.stop();
        self.collect_plugins();
        let returned = self.engine.take_plugins();
        self.receive_plugins(returned);
        let parked = std::mem::take(&mut self.parked);
        for (_, mut plugin) in std::mem::take(&mut self.plugins).into_iter().chain(parked) {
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
    use std::collections::BTreeSet;
    use std::sync::Mutex;
    use trackrust_core::edit::{Clipboard, EditError};
    use trackrust_core::master::LIMITER_CEILING;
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

        fn edit(&mut self, command: EditCommand) {
            self.player.edit(&command).unwrap();
        }

        /// Lets the audio thread catch up with all changes and give back what it has retired.
        fn settle(&mut self) {
            for _ in 0..3 {
                self.run();
                self.player.update();
            }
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
        fixture.player.add_track().unwrap();
        fixture.edit(EditCommand::SetBpm { bpm: 60.0 });
        for _ in 0..2 {
            fixture.run();
            fixture.player.update();
        }
        let now = fixture.run();
        assert_near(now.peak, 0.25);
        assert_eq!((now.track_count, now.bpm), (5, 60.0));

        fixture.edit(EditCommand::RemoveTrack { track_id: 2 });
        fixture.run();
        assert_eq!(fixture.run().peak, 0.0);
    }

    #[test]
    fn loud_tracks_do_not_clip_unless_the_limiter_is_off() {
        let mut fixture = player(&[8_000]);
        for track_id in 1..=3 {
            fixture.add_clip(track_id, 0.9, 8_000);
        }
        fixture.player.clear_history();
        fixture.play();
        fixture.settle();
        let now = fixture.run();
        let loud = 3.0 * centred(0.9);
        assert_eq!(now.peak, LIMITER_CEILING);
        assert_eq!(now.master_levels, [LIMITER_CEILING; 2]);
        let expected = 20.0 * (loud / LIMITER_CEILING).log10();
        assert!((now.gain_reduction_db - expected).abs() < 1e-3);

        fixture.player.edit_master(|master| master.limiter = false);
        fixture.settle();
        // The limiter returns to normal within a few of its time constants.
        for _ in 0..40 {
            fixture.run();
        }
        let now = fixture.run();
        assert!((now.peak - loud).abs() < 1e-3);
        assert!(now.gain_reduction_db < 0.01);
        fixture.player.edit_master(|master| master.set_gain(0.1));
        fixture.settle();
        assert!((fixture.run().peak - loud * 0.1).abs() < 1e-3);
        // None of that can be undone.
        assert_eq!(fixture.player.history(), (false, false));
    }

    /// Every edit, and undoing and redoing it, gives the audio thread a new snapshot.
    #[test]
    fn edits_and_undoing_them_are_heard() {
        let mut fixture = player(&[8_000]);
        fixture.add_clip(1, 0.5, 8_000);
        fixture.player.clear_history();
        fixture.play();
        let levels = |fixture: &mut Fixture| {
            fixture.settle();
            fixture
                .player
                .engine_mut()
                .send(RtCommand::Seek(0))
                .unwrap();
            // Long enough for the level of the previous state to fall.
            let mut now = Telemetry::default();
            for _ in 0..40 {
                now = fixture.run();
            }
            assert_eq!(now.position, 4_000);
            [now.levels.get(0), now.levels.get(1)]
        };
        let there = [centred(0.5), 0.0];
        assert_eq!(levels(&mut fixture), there);
        assert_eq!(fixture.player.history(), (false, false));

        // One beat is 4000 samples, and the clip has 10000.
        fixture.edit(EditCommand::MoveClip {
            clip_id: 1,
            track_id: 2,
            start_beat: 0.0,
        });
        assert_eq!(levels(&mut fixture), [0.0, centred(0.5)]);
        fixture.edit(EditCommand::DeleteClips { ids: vec![1] });
        assert_eq!(levels(&mut fixture), [0.0, 0.0]);
        assert_eq!(fixture.player.history(), (true, false));

        fixture.player.undo().unwrap();
        assert_eq!(levels(&mut fixture), [0.0, centred(0.5)]);
        fixture.player.undo().unwrap();
        assert_eq!(levels(&mut fixture), there);
        assert_eq!(fixture.player.history(), (false, true));
        // There is nothing left, which is not an error.
        fixture.player.undo().unwrap();
        fixture.player.redo().unwrap();
        fixture.player.redo().unwrap();
        assert_eq!(levels(&mut fixture), [0.0, 0.0]);

        let missing = EditCommand::DeleteClips { ids: vec![1] };
        let result = fixture.player.edit(&missing);
        assert_eq!(result, Err(AudioError::EditError(EditError::ClipNotFound)));
    }

    #[test]
    fn audio_is_kept_as_long_as_a_clip_may_need_it() {
        let mut fixture = player(&[8_000]);
        fixture.add_clip(1, 0.5, 8_000);
        fixture.edit(EditCommand::SplitClip {
            clip_id: 1,
            at_beat: 1.0,
        });
        let audio = |fixture: &mut Fixture| {
            fixture.settle();
            let samples = &fixture.player.samples;
            let clips = &fixture.player.arrangement.clips;
            assert!(clips.iter().all(|c| samples.contains_key(&c.source_id)));
            samples.len()
        };
        assert_eq!(audio(&mut fixture), 1);
        // The clipboard of the UI.
        let copied = Clipboard::copy(&fixture.player.arrangement, &BTreeSet::from([2]));
        fixture.edit(EditCommand::RemoveTrack { track_id: 1 });
        assert_eq!(audio(&mut fixture), 1);
        fixture.player.clear_history();
        assert_eq!(audio(&mut fixture), 1);
        fixture.edit(EditCommand::PasteClips {
            clipboard: copied.clone(),
            track_id: 2,
            start_beat: 0.0,
        });
        fixture.play();
        fixture.run();
        assert_near(fixture.run().peak, centred(0.5));

        fixture.player.undo().unwrap();
        fixture.player.clear_history();
        assert_eq!(audio(&mut fixture), 1);
        drop(copied);
        assert_eq!(audio(&mut fixture), 0);
        assert!(fixture.player.users.is_empty());
    }

    /// Clips from the time before the device was changed can come back by undoing.
    #[test]
    fn undoing_does_not_bring_back_clips_that_cannot_be_played() {
        let mut fixture = player(&[8_000, 16_000]);
        fixture.add_clip(1, 0.5, 8_000);
        let copied = Clipboard::copy(&fixture.player.arrangement, &BTreeSet::from([1]));
        fixture.edit(EditCommand::DeleteClips { ids: vec![1] });
        fixture.switch().unwrap();
        fixture.add_clip(2, 0.25, 16_000);
        fixture.player.undo().unwrap();
        let before = fixture.player.arrangement.clone();
        for _ in 0..2 {
            let refused = fixture.player.undo();
            assert!(matches!(refused, Err(AudioError::SampleRateMismatch(_))));
            assert_eq!(fixture.player.history(), (true, true));
        }
        let paste = EditCommand::PasteClips {
            clipboard: copied,
            track_id: 1,
            start_beat: 0.0,
        };
        assert!(fixture.player.edit(&paste).is_err());
        assert_eq!(fixture.player.arrangement.clips, before.clips);
        fixture.settle();
        assert_eq!(fixture.run().peak, 0.0);
    }

    /// The same plugin instance returns, not a new one that has lost its settings.
    #[test]
    fn undoing_brings_plugins_back_as_they_were() {
        let mut fixture = player(&[8_000, 16_000]);
        fixture.add_clip(2, 0.5, 8_000);
        fixture.install(2, 8_000);
        fixture.player.set_plugin_param(2, GAIN_ID, 0.5).unwrap();
        fixture.play();
        fixture.settle();
        assert_near(fixture.run().peak, centred(0.25));

        fixture.player.changed_plugins.clear();
        fixture.edit(EditCommand::RemoveTrack { track_id: 2 });
        assert_eq!(fixture.player.update(), [2]);
        assert!(fixture.player.plugin_status(2).is_none());
        fixture.settle();
        assert_eq!(fixture.player.parked.len(), 1);
        assert!(fixture.player.closing.is_empty());

        fixture.player.undo().unwrap();
        assert_eq!(fixture.player.update(), [2]);
        fixture.settle();
        assert_eq!(fixture.player.arrangement().tracks[1].id, 2);
        assert!(fixture.player.arrangement().tracks[1].plugin.is_some());
        let gain = |fixture: &mut Fixture| {
            let status = fixture.player.plugin_status(2).unwrap();
            status.params[0].current
        };
        assert_eq!(gain(&mut fixture), 0.5);
        assert_near(fixture.run().peak, centred(0.25));

        // At once, while the audio thread still has the plugin.
        fixture.player.redo().unwrap();
        fixture.player.undo().unwrap();
        fixture.settle();
        assert_near(fixture.run().peak, centred(0.25));

        // It follows the device even while its track is gone.
        fixture.player.redo().unwrap();
        fixture.settle();
        fixture.switch().unwrap();
        assert_eq!(fixture.player.parked[&2].slot.sample_rate(), 16_000);

        // Once the track cannot be restored any more, its plugin is closed.
        fixture.player.clear_history();
        fixture.settle();
        assert!(fixture.player.parked.is_empty() && fixture.player.closing.is_empty());
        assert!(fixture.player.plugins.is_empty());
    }

    /// Undoing the creation of a track removes everything that was done to it since then.
    #[test]
    fn new_tracks_can_be_undone_with_their_plugin() {
        let mut fixture = player(&[8_000]);
        fixture.player.add_track().unwrap();
        fixture.install(5, 8_000);
        fixture.player.edit_track(5, |track| track.set_gain(0.5));
        fixture.player.undo().unwrap();
        fixture.settle();
        assert_eq!(fixture.run().track_count, 4);
        fixture.player.redo().unwrap();
        let track = fixture.player.arrangement().tracks[4].clone();
        assert_eq!((track.id, track.gain), (5, 0.5));
        assert!(track.plugin.is_some() && fixture.player.plugin_status(5).is_some());

        // Another edit takes the place of what could have been redone.
        fixture.player.undo().unwrap();
        fixture.player.add_track().unwrap();
        fixture.settle();
        assert_eq!(fixture.player.arrangement().tracks[4].id, 6);
        assert!(fixture.player.parked.is_empty() && fixture.player.closing.is_empty());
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
        fixture.player.add_track().unwrap();
        fixture.player.undo().unwrap();
        let result = fixture
            .player
            .add_clip(1, "folder/a.wav".into(), vec![0.5; 10], 44_100, 0.0);
        let Err(error) = result else {
            panic!("accepted");
        };
        let message = error.to_string();
        assert!(message.contains("a.wav is 44100 Hz") && message.contains("8000 Hz"));
        assert!(fixture.player.arrangement().clips.is_empty());
        assert_eq!(fixture.player.history(), (false, true));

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
        fixture.edit(EditCommand::RemoveTrack { track_id: 1 });
        fixture.player.clear_history();
        fixture.settle();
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
        player.add_track().unwrap();
        let added = player.add_clip(1, "a.wav".into(), vec![0.5; 10], 44_100, 0.0);
        assert!(added.is_ok());
        assert_eq!(player.arrangement().tracks.len(), 5);
    }
}
