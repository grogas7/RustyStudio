//! Owns the arrangement with its audio and plugins, and keeps a [`PlaybackEngine`] playing it
//! on the chosen device.

mod capture;
mod input;
mod leaving;
mod project;
mod recording;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use rustystudio_core::arrangement::{Arrangement, Clip, Track, peaks, samples_to_beats};
use rustystudio_core::automation::AutomationTarget;
use rustystudio_core::edit::EditCommand;
use rustystudio_core::error::RustyStudioError;
use rustystudio_core::input::{InputSource, InputStatus};
use rustystudio_core::instrument::{
    InstrumentControl, InstrumentKind, InstrumentProcessor, InstrumentSettings, Sample,
};
use rustystudio_core::master::Master;
use rustystudio_core::message::{
    BackendKind, DeviceInfo, Preferences, Recorded, RtCommand, TelemetryWriter, midi_input_channel,
};
use rustystudio_core::mixer::{
    ArrangementSnapshot, Bus, ClipSamples, MAX_BLOCK_FRAMES, PluginPlace, SampleRateMismatch,
    StripId, check_sample_rate,
};
use rustystudio_core::plugin::{
    EditorState, ParamInfo, PluginDescriptor, PluginError, PluginProcessor, PluginSlot,
};
use rustystudio_core::undo::UndoStack;

use super::backend::{Backends, SystemBackends};
use super::tone::test_tone;
use super::{AudioBackend, AudioCallback, AudioError, PlaybackEngine, load_sample, load_wav};
use crate::midi::MidiInputs;
use capture::Capture;
use input::AudioInput;
use leaving::Leaving;
use project::{OpenProject, initial_arrangement};
use recording::Take;

const INITIAL_TRACKS: u64 = 4;

/// Loads a plugin for a sample rate and a block size, see [`PluginSlot::new`].
type LoadPlugin = dyn Fn(
    &PluginDescriptor,
    u32,
    usize,
) -> Result<(PluginSlot, Box<PluginProcessor>), PluginError>;

/// A playback engine together with its current backend and everything that it plays.
///
/// Stays on one thread, as plugins and some audio devices require.
///
/// Every change to the arrangement is sent to the audio thread as a new snapshot, see
/// [`mixer`](rustystudio_core::mixer). Several changes in quick succession may share one.
/// Undoing and redoing are no different: the history belongs to this thread, and all that
/// the audio thread gets is another snapshot.
pub struct Player {
    engine: PlaybackEngine,
    /// `None` until a device has been opened.
    backend: Option<BackendKind>,
    /// The output that was asked for, or `None` for the default one of the backend.
    output: Option<String>,
    /// The sample rate that the user has chosen for outputs that leave the choice.
    sample_rate: Option<u32>,
    arrangement: Arrangement,
    history: UndoStack,
    /// The audio of every imported file that is still in use somewhere.
    samples: ClipSamples,
    /// Tells whether the audio with the same ID is still in use: every clip has a reference
    /// to its peaks, wherever it is. That may be in the arrangement, in the history, or in
    /// the clipboard of the UI.
    users: HashMap<u64, Weak<Vec<(f32, f32)>>>,
    /// The effects of all tracks and buses, and the plugins that are instruments.
    plugins: BTreeMap<PluginPlace, LoadedPlugin>,
    /// The plugins of tracks that have been removed but can be restored by undoing. They stay
    /// loaded, so that they come back exactly as they were.
    parked: BTreeMap<PluginPlace, LoadedPlugin>,
    /// The places that a plugin has left or returned to since the last [`update`](Self::update).
    changed_plugins: Vec<PluginPlace>,
    /// The instrument of each track that has one in the snapshot, except for those that are plugins.
    instruments: BTreeMap<u64, LoadedInstrument>,
    /// Buses, sends and instruments that have been removed, until they have faded out.
    leaving: Leaving,
    /// Plugins that are not wanted any more, until the audio thread has given them back.
    closing: Vec<LoadedPlugin>,
    /// Whether the engine still plays an older version of the arrangement.
    snapshot_outdated: bool,
    /// See [`take_arrangement_changed`](Self::take_arrangement_changed).
    arrangement_changed: bool,
    next_track_id: u64,
    next_bus_id: u64,
    next_source_id: u64,
    /// Plugins and instruments share these.
    next_instance: u64,
    midi: MidiInputs,
    input: AudioInput,
    /// What has been recorded so far, while recording.
    take: Option<Take>,
    /// The same for audio.
    capture: Option<Capture>,
    /// See [`set_recordings`](Self::set_recordings).
    recordings: Option<PathBuf>,
    /// See [`take_problem`](Self::take_problem).
    problem: Option<RustyStudioError>,
    project: OpenProject,
    backends: Box<dyn Backends>,
    load_plugin: Box<LoadPlugin>,
}

/// What has happened to the audio input.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioInputChange {
    /// The one that is open now.
    pub input: Option<InputStatus>,
    /// Why it is not the one that was asked for, or not there any more.
    pub problem: Option<String>,
}

/// An instrument in use.
struct LoadedInstrument {
    /// Tells the instrument apart from others that were on the same track before.
    instance: u64,
    /// What it was created with. Only the parameters can have changed since then.
    settings: InstrumentSettings,
    /// Sends the values of its parameters to the audio thread.
    control: InstrumentControl,
    /// While it is not in a snapshot.
    processor: Option<Box<InstrumentProcessor>>,
}

/// The control half of a plugin.
struct LoadedPlugin {
    /// Tells the plugin apart from others that were on the same track before.
    instance: u64,
    slot: PluginSlot,
    /// The audio half, while it is not in a snapshot.
    processor: Option<Box<PluginProcessor>>,
}

/// An effect or a plugin that is an instrument, for display.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginStatus {
    pub descriptor: PluginDescriptor,
    pub params: Vec<ParamInfo>,
    pub editor: EditorState,
    /// See [`PluginSlot::latency`].
    pub latency: Option<u32>,
}

impl Player {
    /// Creates a player with a few empty tracks and without a device. See
    /// [`open`](Self::open).
    pub fn new(telemetry: TelemetryWriter) -> Self {
        Self::with_backends(telemetry, Box::new(SystemBackends))
    }

    pub(super) fn with_backends(telemetry: TelemetryWriter, backends: Box<dyn Backends>) -> Self {
        // Without a device there is no sample rate, so there is nothing to prepare yet.
        let nothing = ArrangementSnapshot::empty();
        let (midi_sender, midi) = midi_input_channel();
        Self {
            engine: PlaybackEngine::new(Box::new(NoDevice), nothing, telemetry, midi),
            backend: None,
            output: None,
            sample_rate: None,
            arrangement: initial_arrangement(&Preferences::default()),
            history: UndoStack::default(),
            samples: ClipSamples::new(),
            users: HashMap::new(),
            plugins: BTreeMap::new(),
            parked: BTreeMap::new(),
            changed_plugins: Vec::new(),
            instruments: BTreeMap::new(),
            leaving: Leaving::default(),
            closing: Vec::new(),
            snapshot_outdated: true,
            arrangement_changed: true,
            next_track_id: INITIAL_TRACKS + 1,
            next_bus_id: 1,
            next_source_id: 1,
            next_instance: 1,
            midi: MidiInputs::new(midi_sender),
            input: AudioInput::default(),
            take: None,
            capture: None,
            recordings: None,
            problem: None,
            project: OpenProject::default(),
            backends,
            load_plugin: Box::new(PluginSlot::new),
        }
    }

    /// Opens the best backend that can play all clips, paused: the preferred one, then ASIO if
    /// this build has it, then WASAPI. `output` is one of the preferred backend, whose default
    /// output comes next. Calls `on_fallback` for everything that is passed over, with its name.
    pub fn open(
        &mut self,
        preferred: Option<BackendKind>,
        output: Option<&str>,
        mut on_fallback: impl FnMut(&str, &AudioError),
    ) -> Result<(), AudioError> {
        if let (Some(backend), Some(output)) = (preferred, output) {
            match self.switch(backend, Some(output)) {
                Ok(()) => return Ok(()),
                Err(error) => on_fallback(output, &error),
            }
        }
        let others = BackendKind::ALL.iter().rev().copied();
        let others = others.filter(|backend| Some(*backend) != preferred);
        let mut backends = preferred.into_iter().chain(others).peekable();
        while let Some(backend) = backends.next() {
            match self.switch(backend, None) {
                Err(error) if backends.peek().is_some() => on_fallback(backend.label(), &error),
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
        self.switch(backend, None)
    }

    /// Moves playback to another output of the same backend, or to its default one. The rest is
    /// the same as for [`set_backend`](Self::set_backend). The one in use is opened again, because it
    /// may have been unplugged in the meantime.
    pub fn set_output(&mut self, output: Option<&str>) -> Result<(), AudioError> {
        let backend = self.backend.ok_or(AudioError::DeviceNotFound)?;
        let result = self.switch(backend, output);
        #[cfg(all(windows, feature = "asio"))]
        if backend == BackendKind::Asio
            && let Err(
                error @ (AudioError::DeviceNotFound
                | AudioError::OutputNotFound
                | AudioError::StreamError(_)),
            ) = result
        {
            return Err(AudioError::DriverNotChanged(error.to_string()));
        }
        result
    }

    /// See [`AudioBackend::set_buffer_size`].
    pub fn set_buffer_size(&mut self, frames: u32) -> Result<(), AudioError> {
        let result = self.engine.set_buffer_size(frames);
        self.fit_input();
        result
    }

    /// The sample rate for outputs that are opened from now on, as far as they leave the choice. Clips that
    /// are there already decide before that, because there is no resampling.
    pub fn prefer_sample_rate(&mut self, sample_rate: Option<u32>) {
        self.sample_rate = sample_rate;
    }

    /// Lets the driver of the output run at another sample rate, and its input as well. Both are closed for a
    /// moment, and go on at the same time. If that does not work, everything is as before.
    pub fn set_sample_rate(&mut self, sample_rate: u32) -> Result<(), AudioError> {
        let backend = self.backend.ok_or(AudioError::DeviceNotFound)?;
        let info = self.engine.device_info();
        let current = info.sample_rate;
        let not_changed = |reason| AudioError::SampleRateNotChanged { current, reason };
        if !info.sample_rates.contains(&sample_rate) {
            let reason = format!("the driver does not support {sample_rate} Hz");
            return Err(not_changed(reason));
        }
        // Before the music stops for nothing.
        if let Err(SampleRateMismatch { name, file, .. }) =
            check_sample_rate(&self.arrangement.clips, sample_rate)
        {
            let reason = format!("{name} has {file} Hz, and there is no resampling yet");
            return Err(not_changed(reason));
        }
        if sample_rate != current {
            let output = self.output.clone();
            let result = self.switch_output(backend, output.as_deref(), Some(sample_rate));
            self.fit_input();
            match result {
                // The driver may have said yes and done something else.
                Ok(()) if self.engine.device_info().sample_rate == sample_rate => {}
                Ok(()) => return Err(not_changed("the driver has not accepted it".into())),
                Err(error) if self.engine.is_open() => {
                    let reason = format!("the driver does not run at {sample_rate} Hz ({error})");
                    return Err(not_changed(reason));
                }
                Err(error) => return Err(error),
            }
        }
        self.sample_rate = Some(sample_rate);
        Ok(())
    }

    /// The names of all outputs of the backend in use. This may take a moment.
    pub fn outputs(&self) -> Vec<String> {
        let outputs = self.backend.map(|backend| self.backends.outputs(backend));
        outputs.unwrap_or_default()
    }

    /// The name of the output that was asked for, or `None` for the default one.
    pub fn output(&self) -> Option<&str> {
        self.output.as_deref()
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
        if !self.history.undo(&mut self.arrangement)? {
            return Ok(());
        }
        if let Err(error) = self.check_clips(&self.arrangement.clips) {
            self.history.redo(&mut self.arrangement)?;
            return Err(error);
        }
        self.finish_edit();
        Ok(())
    }

    /// Repeats the edit that was undone last, if there is one.
    pub fn redo(&mut self) -> Result<(), AudioError> {
        if !self.history.redo(&mut self.arrangement)? {
            return Ok(());
        }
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
        let exists = |place: &PluginPlace| self.arrangement.strip_name(place.strip).is_some();
        let removed = self.plugins.extract_if(.., |place, _| !exists(place));
        for (place, mut plugin) in removed {
            plugin.slot.close_editor();
            self.parked.insert(place, plugin);
            self.changed_plugins.push(place);
        }
        let restored = self.parked.extract_if(.., |place, _| exists(place));
        for (place, plugin) in restored {
            self.plugins.insert(place, plugin);
            self.changed_plugins.push(place);
        }
        let can_return = |place: &PluginPlace| match place.strip {
            StripId::Track(id) | StripId::Instrument(id) => self.history.can_restore_track(id),
            StripId::Bus(_) => false,
        };
        let forgotten: Vec<LoadedPlugin> = self
            .parked
            .extract_if(.., |place, _| !can_return(place))
            .map(|(_, plugin)| plugin)
            .collect();
        for plugin in forgotten {
            self.close_plugin(plugin);
        }
        // A plugin that has been parked may have failed since then.
        let places = self.arrangement.plugin_places();
        let lost: Vec<PluginPlace> = places
            .filter(|place| !self.plugins.contains_key(place))
            .collect();
        for place in lost {
            self.clear_place(place);
        }
        self.changed();
    }

    /// Forgets that there was a plugin, together with the automation of its parameters.
    fn clear_place(&mut self, place: PluginPlace) {
        if let StripId::Instrument(track_id) = place.strip {
            self.arrangement.set_instrument(track_id, None);
        } else {
            self.arrangement.remove_effect(place);
        }
        self.forget_automation(|target| target.is_param_of(place));
    }

    /// Removes automation together with what it belongs to, also from the history. Buses, sends
    /// and plugins cannot be restored, and another plugin may use the same IDs for something
    /// else.
    fn forget_automation(&mut self, gone: impl Fn(AutomationTarget) -> bool) {
        self.arrangement.remove_automation(&gone);
        self.history.forget_automation(&gone);
    }

    pub fn add_track(&mut self) -> Result<(), AudioError> {
        let track = self.arrangement.new_track(self.next_track_id);
        self.next_track_id += 1;
        self.edit(&EditCommand::InsertTrack {
            index: self.arrangement.tracks.len(),
            track: Box::new(track),
            clips: Vec::new(),
            automation: Vec::new(),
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

    /// Changes how high a track is in the timeline. Neither the audio thread nor the history cares. The
    /// UI, which is where this comes from, shows it already.
    pub fn set_track_height(&mut self, track_id: u64, height: Option<f32>) {
        if let Some(track) = self.arrangement.track_mut(track_id) {
            track.set_height(height);
            self.project.touch();
        }
    }

    /// Gives a track another instrument, or takes it away. This cannot be undone either, and
    /// neither can the loss of what the user has set for the previous one, and of its automation. It
    /// may also change the source of the track, see [`Arrangement::set_instrument`].
    pub fn set_instrument(
        &mut self,
        track_id: u64,
        instrument: Option<InstrumentKind>,
    ) -> Result<(), AudioError> {
        self.change_source(track_id, |player| {
            if player.arrangement.set_instrument(track_id, instrument) {
                player.take_plugin_out(StripId::Instrument(track_id).into());
                player.forget_automation(|target| target.is_of_instrument(track_id));
                player.changed();
            }
        })
    }

    /// Loads a plugin as the instrument of a track, which keeps what it has if this fails. The same
    /// rules apply as for [`set_instrument`](Self::set_instrument).
    pub fn set_instrument_plugin(
        &mut self,
        track_id: u64,
        descriptor: &PluginDescriptor,
    ) -> Result<(), AudioError> {
        self.load_plugin(StripId::Instrument(track_id), descriptor)
            .map(|_| ())
    }

    /// Changes a parameter of the instrument of a track, if it has one with such a parameter.
    ///
    /// The audio thread does not get a new snapshot for this. All that it gets is the new value,
    /// through the queue of the instrument.
    pub fn set_instrument_param(&mut self, track_id: u64, param_id: u32, value: f64) {
        let Some(track) = self.arrangement.track_mut(track_id) else {
            return;
        };
        if track.set_instrument_param(param_id, value) {
            self.project.touch();
            self.arrangement_changed = true;
            self.send_instrument_params();
        }
    }

    /// Sends all values that the audio thread does not know yet.
    fn send_instrument_params(&mut self) {
        for (track_id, instrument) in &mut self.instruments {
            let track = self.arrangement.track(*track_id);
            if let Some(settings) = track.and_then(Track::instrument_settings) {
                instrument.control.send(&settings);
            }
        }
    }

    /// Loads a WAV file into the sampler of a track, unless that has another instrument by now. If
    /// the file cannot be read, the sampler keeps the one that it has. Like the choice of an
    /// instrument, this cannot be undone.
    ///
    /// The sampler ends all notes, and plays the next ones with the new sample. The audio thread gets
    /// a new instrument for that, see [`send_snapshot`](Self::send_snapshot).
    pub fn load_sample(&mut self, track_id: u64, path: &Path) -> Result<(), AudioError> {
        let has_sampler = |track: &Track| track.instrument == Some(InstrumentKind::Sampler);
        if !self.arrangement.track(track_id).is_some_and(has_sampler) {
            return Ok(());
        }
        // The project may be opened from another folder.
        let path = std::path::absolute(path).unwrap_or(path.to_owned());
        let audio = Some(Arc::new(load_sample(&path)?));
        self.edit_track(track_id, |track| {
            track.sampler.sample = Some(Sample { path, audio });
        });
        Ok(())
    }

    /// Takes the sample out of the sampler of a track. This cannot be undone either.
    pub fn clear_sample(&mut self, track_id: u64) {
        let track = self.arrangement.track(track_id);
        if track.is_some_and(|track| track.sampler.sample.is_some()) {
            self.edit_track(track_id, |track| track.sampler.sample = None);
        }
    }

    /// Whether a track gets what arrives from its source. Audio can be heard then as well, see
    /// [`Track::set_armed`].
    pub fn arm_track(&mut self, track_id: u64, armed: bool) -> Result<(), AudioError> {
        self.change_source(track_id, |player| {
            player.edit_track(track_id, |track| track.set_armed(armed));
        })
    }

    /// Changes what arming a track means.
    pub fn set_input_source(
        &mut self,
        track_id: u64,
        source: InputSource,
    ) -> Result<(), AudioError> {
        self.change_source(track_id, |player| {
            player.edit_track(track_id, |track| track.set_input_source(source));
        })
    }

    /// Makes a change after which a track may not get any MIDI any more. If so, the notes that it is
    /// recording end here.
    fn change_source(
        &mut self,
        track_id: u64,
        change: impl FnOnce(&mut Self),
    ) -> Result<(), AudioError> {
        // What was played before still goes to the tracks that were armed then.
        let result = self.update_recording();
        let takes_midi = |player: &Self| {
            let track = player.arrangement.track(track_id);
            track.is_some_and(Track::takes_midi)
        };
        let before = takes_midi(self);
        change(self);
        if before && !takes_midi(self) {
            let sample_rate = self.engine.device_info().sample_rate;
            let position = self.engine.position();
            let beat = samples_to_beats(position, self.arrangement.bpm, sample_rate);
            if let Some(take) = &mut self.take {
                take.disarm(track_id, beat);
            }
        }
        result
    }

    /// Collects what has been recorded since the last call. When the recording has ended, it
    /// becomes a clip on every armed track that has got notes or audio, which is an edit like any other.
    /// To be called regularly.
    pub fn update_recording(&mut self) -> Result<(), AudioError> {
        let mut result = Ok(());
        while let Some(recorded) = self.engine.take_recorded() {
            match recorded {
                Recorded::Started { beat } => self.take = Some(Take::new(beat)),
                Recorded::Event { beat, event } => {
                    if let Some(take) = &mut self.take {
                        let tracks = self.arrangement.tracks.iter();
                        let armed = tracks
                            .filter(|track| track.takes_midi())
                            .map(|track| track.id);
                        take.receive(beat, event, armed);
                    }
                }
                Recorded::Stopped { beat } => {
                    if let Some(take) = self.take.take() {
                        result = result.and(self.finish_recording(take, beat));
                    }
                }
            }
        }
        result
    }

    /// The names of all MIDI inputs, and of the one that is open.
    pub fn midi_inputs(&self) -> (&[String], Option<&str>) {
        (self.midi.ports(), self.midi.open_port())
    }

    /// Opens a MIDI input by its name. `None` closes the one that is open.
    pub fn select_midi_input(&mut self, port: Option<&str>) -> Result<(), AudioError> {
        let result = self.midi.select(port);
        self.midi_input_changed()?;
        result
    }

    /// Looks for MIDI devices that have been plugged in or out. Returns whether there are any,
    /// and an error if the open one is gone. To be called regularly.
    pub fn update_midi_inputs(&mut self) -> (bool, Result<(), AudioError>) {
        let (changed, lost) = self.midi.update();
        let Some(name) = lost else {
            return (changed, Ok(()));
        };
        let result = self.midi_input_changed().and_then(|()| {
            let reason = format!("The MIDI input {name} was disconnected");
            Err(AudioError::MidiError(reason))
        });
        (changed, result)
    }

    /// Keys that are down on the previous device would never be let go of.
    fn midi_input_changed(&mut self) -> Result<(), AudioError> {
        self.engine.set_midi_open(self.midi.open_port().is_some());
        self.engine.send(RtCommand::ReleaseNotes)
    }

    /// Changes the master. As with tracks, this cannot be undone.
    pub fn edit_master(&mut self, edit: impl FnOnce(&mut Master)) {
        edit(&mut self.arrangement.master);
        self.changed();
    }

    /// Adds a bus at the end and returns its ID. Without a name, it gets a number. Buses and
    /// sends are not part of the history either.
    pub fn add_bus(&mut self, name: &str) -> Result<u64, AudioError> {
        let id = self.next_bus_id;
        self.arrangement.add_bus(id, name)?;
        self.next_bus_id += 1;
        self.changed();
        Ok(id)
    }

    /// Removes a bus and all sends to it, and shuts its effects down as soon as the bus has
    /// faded out and the audio thread has given them back.
    pub fn remove_bus(&mut self, bus_id: u64) {
        let Some((bus, sends)) = self.arrangement.remove_bus(bus_id) else {
            return;
        };
        self.forget_automation(|target| target.needs_bus(bus_id));
        let is_on_bus = |place: &PluginPlace| place.strip == StripId::Bus(bus_id);
        let plugins = self.plugins.extract_if(.., |place, _| is_on_bus(place));
        let mut plugins: Vec<(PluginPlace, LoadedPlugin)> = plugins.collect();
        for (place, plugin) in &mut plugins {
            plugin.slot.close_editor();
            self.changed_plugins.push(*place);
        }
        self.leaving.add_bus(bus, sends, plugins);
        self.changed();
    }

    /// Changes a bus's settings, unless it has been removed in the meantime.
    pub fn edit_bus(&mut self, bus_id: u64, edit: impl FnOnce(&mut Bus)) {
        if let Some(bus) = self.arrangement.bus_mut(bus_id) {
            edit(bus);
            self.changed();
        }
    }

    pub fn add_send(&mut self, track_id: u64, bus_id: u64) -> Result<(), AudioError> {
        self.arrangement.add_send(track_id, bus_id)?;
        self.changed();
        Ok(())
    }

    /// Changes a send, unless it has been removed in the meantime.
    pub fn set_send(&mut self, track_id: u64, bus_id: u64, level_db: f32, enabled: bool) {
        self.arrangement
            .set_send(track_id, bus_id, level_db, enabled);
        self.changed();
    }

    pub fn remove_send(&mut self, track_id: u64, bus_id: u64) {
        if let Some(send) = self.arrangement.remove_send(track_id, bus_id) {
            let level = AutomationTarget::TrackSendLevel { track_id, bus_id };
            self.forget_automation(|target| target == level);
            self.leaving.add_send(track_id, send);
            self.changed();
        }
    }

    /// Adds a WAV file to a track and returns the ID of the new clip. The file has to have
    /// the device's sample rate, if a device is open.
    pub fn import_clip(
        &mut self,
        track_id: u64,
        path: &Path,
        start_beat: f64,
    ) -> Result<u64, AudioError> {
        // The project may be opened from another folder.
        let path = std::path::absolute(path).unwrap_or(path.to_owned());
        let wav = load_wav(&path)?;
        self.add_clip(track_id, path, wav.samples, wav.sample_rate, start_beat)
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
            missing: false,
        };
        // Before it becomes an edit, which would replace what can be redone.
        self.check_clips(std::slice::from_ref(&clip))?;
        self.next_source_id += 1;
        let id = clip.id;
        self.users
            .insert(clip.source_id, Arc::downgrade(&clip.peak));
        self.samples.insert(clip.source_id, Arc::new(samples));
        let clips = vec![clip.into()];
        self.edit(&EditCommand::PutClips { clips })?;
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

    /// Loads a plugin and returns where it is now. An effect comes after those that the track or bus has
    /// already. An instrument takes the place of the current one, which is kept if this fails. The
    /// automation of its parameters stays if it is the same plugin.
    pub fn load_plugin(
        &mut self,
        strip: StripId,
        descriptor: &PluginDescriptor,
    ) -> Result<PluginPlace, AudioError> {
        if self.backend.is_none() {
            return Err(AudioError::DeviceNotFound);
        }
        match (strip, self.arrangement.strip_name(strip)) {
            (StripId::Track(_) | StripId::Instrument(_), None) => {
                return Err(AudioError::TrackNotFound);
            }
            (StripId::Instrument(_), Some(_)) => {}
            // Before it is loaded, which may take a while.
            _ => self.arrangement.check_new_effect(strip)?,
        }
        let sample_rate = self.engine.device_info().sample_rate;
        let (slot, processor) = (self.load_plugin)(descriptor, sample_rate, MAX_BLOCK_FRAMES)?;
        let is_instrument = slot.descriptor().is_instrument;
        if is_instrument != matches!(strip, StripId::Instrument(_)) {
            slot.close(processor);
            return Err(PluginError::WrongKind { is_instrument }.into());
        }
        match strip {
            StripId::Instrument(track_id) => {
                self.change_source(track_id, |player| {
                    player.install_instrument(track_id, slot, processor);
                })?;
                Ok(strip.into())
            }
            _ => self.install_effect(strip, slot, processor),
        }
    }

    pub(super) fn install_effect(
        &mut self,
        strip: StripId,
        slot: PluginSlot,
        processor: Box<PluginProcessor>,
    ) -> Result<PluginPlace, AudioError> {
        let place = match self
            .arrangement
            .add_effect(strip, slot.descriptor().clone())
        {
            Ok(place) => place,
            Err(error) => {
                slot.close(processor);
                return Err(error.into());
            }
        };
        self.install_plugin(place, slot, processor);
        Ok(place)
    }

    fn install_instrument(
        &mut self,
        track_id: u64,
        slot: PluginSlot,
        processor: Box<PluginProcessor>,
    ) {
        let place = StripId::Instrument(track_id).into();
        let new = slot.descriptor();
        let old = self.plugins.get(&place).map(|old| old.slot.descriptor());
        let is_same = old.is_some_and(|old| (old.format, &old.id) == (new.format, &new.id));
        let descriptor = new.clone();
        if is_same {
            self.take_plugin_out(place);
            self.arrangement.update_plugin(place, descriptor);
        } else {
            self.unload_plugin(place);
            self.arrangement.set_instrument_plugin(track_id, descriptor);
            self.history
                .forget_automation(|target| target.is_of_instrument(track_id));
        }
        self.install_plugin(place, slot, processor);
    }

    /// The arrangement has to know about it already.
    fn install_plugin(
        &mut self,
        place: PluginPlace,
        slot: PluginSlot,
        processor: Box<PluginProcessor>,
    ) {
        let plugin = LoadedPlugin {
            instance: self.next_instance,
            slot,
            processor: Some(processor),
        };
        self.next_instance += 1;
        self.plugins.insert(place, plugin);
        self.changed();
    }

    /// Takes a plugin out of the signal path and shuts it down as soon as the audio thread has given it
    /// back. This also removes the automation of its parameters. The other effects stay as they are.
    pub fn unload_plugin(&mut self, place: impl Into<PluginPlace>) {
        let place = place.into();
        self.forget_automation(|target| target.is_param_of(place));
        self.take_plugin_out(place);
    }

    fn take_plugin_out(&mut self, place: PluginPlace) {
        let Some(mut plugin) = self.plugins.remove(&place) else {
            return;
        };
        match place.strip {
            // Whatever takes its place is up to the caller. If the audio thread has it, it fades out.
            StripId::Instrument(track_id) => {
                if plugin.processor.is_none() {
                    self.leaving.add_instrument(track_id, plugin.instance);
                }
            }
            _ => {
                self.arrangement.remove_effect(place);
            }
        }
        plugin.slot.close_editor();
        self.close_plugin(plugin);
        self.changed();
    }

    /// Lets the sound go past an effect, or through it again. It keeps running in the meantime.
    pub fn bypass_effect(&mut self, place: PluginPlace, bypass: bool) {
        if self.arrangement.set_bypass(place, bypass) {
            self.changed();
        }
    }

    /// Moves an effect to another index among those of its track or bus. It goes on with what it is playing.
    pub fn move_effect(&mut self, place: PluginPlace, index: usize) {
        if self.arrangement.move_effect(place, index) {
            self.changed();
        }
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
        place: impl Into<PluginPlace>,
        param_id: u32,
        value: f64,
    ) -> Result<(), AudioError> {
        match self.plugins.get_mut(&place.into()) {
            Some(plugin) => {
                plugin.slot.set_param(param_id, value)?;
                self.project.touch();
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// Notices what the user has changed in the windows of plugins.
    fn collect_plugin_edits(&mut self) {
        for (place, plugin) in &mut self.plugins {
            if plugin.slot.take_edited() {
                self.project.touch();
                // The audio thread only reports the values of one plugin, which is an effect.
                if place.instrument_of().is_some() && !self.changed_plugins.contains(place) {
                    self.changed_plugins.push(*place);
                }
            }
        }
    }

    /// Opens the plugin's own window. This thread has to handle its messages.
    pub fn open_plugin_editor(&mut self, place: impl Into<PluginPlace>) -> Result<(), AudioError> {
        match self.plugins.get_mut(&place.into()) {
            Some(plugin) => Ok(plugin.slot.open_editor()?),
            None => Ok(()),
        }
    }

    pub fn close_plugin_editor(&mut self, place: impl Into<PluginPlace>) {
        if let Some(plugin) = self.plugins.get_mut(&place.into()) {
            plugin.slot.close_editor();
        }
    }

    /// The plugin at a place with its parameters and the state of its editor.
    pub fn plugin_status(&mut self, place: impl Into<PluginPlace>) -> Option<PluginStatus> {
        let slot = &mut self.plugins.get_mut(&place.into())?.slot;
        Some(PluginStatus {
            params: slot.params(),
            editor: slot.editor_state(),
            latency: slot.latency(),
            descriptor: slot.descriptor().clone(),
        })
    }

    /// Sends outstanding changes to the audio thread, shuts down plugins that it has given
    /// back, and lets the others and their editors do their work on this thread. To be called
    /// regularly. Returns the places whose [`plugin_status`](Self::plugin_status) may
    /// have changed.
    pub fn update(&mut self) -> Vec<PluginPlace> {
        self.sync();
        self.update_input();
        // Usually there is nothing left to do, unless a queue was full.
        self.send_instrument_params();
        self.drop_unused_audio();
        for plugin in self.parked.values_mut() {
            plugin.slot.update();
        }
        let mut changed = std::mem::take(&mut self.changed_plugins);
        for (place, plugin) in &mut self.plugins {
            if plugin.slot.update() && !changed.contains(place) {
                changed.push(*place);
            }
        }
        self.collect_plugin_edits();
        changed
    }

    /// Something that went wrong although no command has failed.
    pub fn take_problem(&mut self) -> Option<RustyStudioError> {
        self.problem.take()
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

    /// To be called after every change to the arrangement.
    fn changed(&mut self) {
        self.project.touch();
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
            // do not let happen. If it did, what plays would stay as it is until the next change.
            if let Err(error) = self.send_snapshot() {
                self.snapshot_outdated = false;
                self.problem = Some(RustyStudioError::Unexpected(error.to_string()));
            }
            // Returns the old snapshot at once if there is no stream.
            self.collect_plugins();
        }
    }

    /// Builds a snapshot of the arrangement and gives it to the engine, together with the
    /// plugins that are not there yet.
    ///
    /// If something has been removed from the mixer, this one still contains it, but lets it fade out. It has
    /// gone from the next one, which cannot be sent before the audio thread has begun with
    /// this one. A track has room for a single instrument, so one that takes the place of another has to
    /// wait for the next one as well.
    fn send_snapshot(&mut self) -> Result<(), SampleRateMismatch> {
        let sample_rate = self.engine.device_info().sample_rate;
        self.update_instruments(sample_rate);
        let arrangement = self.leaving.with_what_fades(&self.arrangement);
        let mut snapshot = ArrangementSnapshot::new(&arrangement, &self.samples, sample_rate)?;
        for (track_id, instance) in self.leaving.instruments() {
            snapshot.set_instrument(track_id, instance, None, true);
        }
        let is_taken =
            |leaving: &Leaving, track_id: u64| leaving.instruments().any(|(id, _)| id == track_id);
        for (track_id, instrument) in &mut self.instruments {
            if is_taken(&self.leaving, *track_id) {
                continue;
            }
            let processor = instrument.processor.take();
            snapshot.set_instrument(*track_id, instrument.instance, processor, false);
        }
        for (place, plugin) in &mut self.plugins {
            if let Some(track_id) = place.instrument_of()
                && is_taken(&self.leaving, track_id)
            {
                continue;
            }
            snapshot.set_plugin(*place, plugin.instance, plugin.processor.take());
        }
        for (place, plugin) in self.leaving.plugins_mut() {
            snapshot.set_plugin(*place, plugin.instance, plugin.processor.take());
        }
        self.engine.set_snapshot(snapshot);
        self.snapshot_outdated = !self.leaving.is_empty();
        for plugin in self.leaving.clear() {
            self.close_plugin(plugin);
        }
        Ok(())
    }

    /// Creates the instruments that the arrangement has but the audio thread does not, and lets
    /// go of those that are not wanted any more.
    fn update_instruments(&mut self, sample_rate: u32) {
        let arrangement = &self.arrangement;
        let wanted = |track_id: u64| arrangement.track(track_id)?.instrument_settings();
        let is_gone = |track_id: &u64, instrument: &mut LoadedInstrument| {
            wanted(*track_id).is_none_or(|wanted| !wanted.is_same_sound(&instrument.settings))
        };
        for (track_id, instrument) in self.instruments.extract_if(.., is_gone) {
            // If its track is gone as well, there is nothing left that it could fade out in. If
            // the audio thread has never had it, it is dropped here.
            if instrument.processor.is_none() && arrangement.track(track_id).is_some() {
                self.leaving.add_instrument(track_id, instrument.instance);
            }
        }
        for track in &self.arrangement.tracks {
            if let Some(settings) = track.instrument_settings() {
                self.instruments.entry(track.id).or_insert_with(|| {
                    self.next_instance += 1;
                    let (control, processor) = InstrumentProcessor::new(&settings, sample_rate);
                    LoadedInstrument {
                        instance: self.next_instance - 1,
                        settings,
                        control,
                        processor: Some(processor),
                    }
                });
            }
        }
    }

    /// Drops the snapshots that the audio thread has finished with, and closes the plugins
    /// that are left in them.
    fn collect_plugins(&mut self) {
        for mut snapshot in self.engine.take_retired() {
            if let Some(snapshot) = Arc::get_mut(&mut snapshot) {
                self.receive_plugins(snapshot.take_plugins());
                self.receive_instruments(snapshot.take_instruments());
            }
        }
    }

    /// Drops the instruments that are not wanted any more.
    fn receive_instruments(&mut self, returned: Vec<(u64, Box<InstrumentProcessor>)>) {
        for (instance, processor) in returned {
            let mut instruments = self.instruments.values_mut();
            if let Some(instrument) = instruments.find(|i| i.instance == instance) {
                // Still in use, so it goes along with the next snapshot.
                instrument.processor = Some(processor);
                self.snapshot_outdated = true;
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
            } else if let Some(plugin) = self
                .parked
                .values_mut()
                .chain(self.leaving.plugins_mut().map(|(_, plugin)| plugin))
                .find(|plugin| plugin.instance == instance)
            {
                plugin.processor = Some(processor);
            }
        }
    }

    /// Reopens the stream with another backend or output, at the same time and in the same play
    /// state. On failure the previous stream is restored. Another output of the same backend gets
    /// the same buffer size, if it supports that.
    ///
    /// The plugins move along. If one of them cannot run at the new sample rate, that is an
    /// error too, and it is removed.
    fn switch(&mut self, backend: BackendKind, output: Option<&str>) -> Result<(), AudioError> {
        let clips = self.arrangement.clips.iter();
        let mut rates = clips.filter(|clip| !clip.missing).map(|c| c.sample_rate);
        let sample_rate = rates.next().or(self.sample_rate);
        let result = self.switch_output(backend, output, sample_rate);
        self.fit_input();
        result
    }

    fn switch_output(
        &mut self,
        backend: BackendKind,
        output: Option<&str>,
        sample_rate: Option<u32>,
    ) -> Result<(), AudioError> {
        // Close the old stream first: the new device may be the same hardware, and
        // only one ASIO driver can be loaded at a time.
        let old_info = self.engine.device_info();
        let old_rate = old_info.sample_rate;
        let _ = self.engine.stop();
        if self.capture.is_some() {
            // The rest would have another sample rate, or be about another time.
            let _ = self.engine.send(RtCommand::StopRecord);
            if let Err(error) = self.update_recording() {
                self.problem = Some(error.into());
            }
        }
        let old_position = self.engine.position();
        let old_playing = self.engine.is_playing();

        let opened = self.backends.open(backend, output, sample_rate);
        let opened = opened.and_then(|mut device| {
            let DeviceInfo {
                sample_rate,
                buffer_size,
                driver_inputs,
                ..
            } = device.device_info();
            check_sample_rate(&self.arrangement.clips, sample_rate)?;
            let frames = old_info.buffer_size;
            if self.backend == Some(backend) && frames > 0 && frames != buffer_size {
                // If it does not support that, its own size is as good.
                let _ = device.set_buffer_size(frames);
            }
            if driver_inputs.is_some() {
                // It may be one of the devices that the driver is about to use.
                self.close_input();
            }
            Ok((device, sample_rate))
        });
        let error = match opened {
            Ok((device, sample_rate)) => {
                let position = rescale(old_position, old_rate, sample_rate);
                let old_device = self.engine.replace_device(device, position, old_playing);
                match self.restart(sample_rate) {
                    Ok(()) => {
                        self.backend = Some(backend);
                        self.output = output.map(str::to_owned);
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
        // New ones for the new sample rate. All they lose is what they are playing right now.
        self.instruments.clear();
        self.send_snapshot()?;
        self.collect_plugins();
        self.connect_driver_input();
        self.engine.start()
    }

    /// Restarts the plugins that run at another sample rate. The stream has to be closed.
    /// Removes those that fail to restart, and returns the first error.
    fn fit_plugins(&mut self, sample_rate: u32) -> Result<(), AudioError> {
        self.collect_plugins();
        let returned = self.engine.take_plugins();
        self.receive_plugins(returned);
        // Without a stream, there is nothing to fade out.
        for plugin in self.leaving.clear() {
            self.close_plugin(plugin);
        }
        let mut result = Ok(());
        let mut lost = Vec::new();
        self.plugins.retain(|place, plugin| {
            let Err(error) = plugin.fit(sample_rate) else {
                return true;
            };
            lost.push(*place);
            self.arrangement_changed = true;
            self.project.touch();
            if result.is_ok() {
                result = Err(error);
            }
            false
        });
        for place in lost {
            self.clear_place(place);
            self.changed_plugins.push(place);
        }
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
        // Completes the file.
        self.end_capture();
        self.collect_plugins();
        let returned = self.engine.take_plugins();
        self.receive_plugins(returned);
        let plugins = std::mem::take(&mut self.plugins).into_values();
        let parked = std::mem::take(&mut self.parked).into_values();
        for mut plugin in plugins.chain(parked).chain(self.leaving.clear()) {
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
            ..DeviceInfo::default()
        }
    }
}

#[cfg(test)]
mod tests {
    mod effect_tests;
    mod instrument_tests;
    mod project_tests;
    mod recording_tests;
    mod sampler_tests;

    use super::StripId::{Bus as OnBus, Track as OnTrack};
    use super::*;
    use crate::audio::input::{InputBackend, InputCallback};
    use rustystudio_core::edit::{Clipboard, EditError};
    use rustystudio_core::input::{InputDeviceInfo, LatencyCompensation};
    use rustystudio_core::instrument::synth::{
        ATTACK, CUTOFF, DECAY, GAIN, RELEASE, RESONANCE, WAVEFORM,
    };
    use rustystudio_core::master::LIMITER_CEILING;
    use rustystudio_core::message::{Telemetry, TelemetryReader, telemetry_channel};
    use rustystudio_core::midi::{MAX_MIDI_QUEUE, MIN_NOTE_BEATS, MidiEvent, MidiNote};
    use rustystudio_core::mixer::{MAX_BUSES, MAX_TRACKS, MixerError};
    use rustystudio_core::plugin::test_plugin::{self, GAIN_ID};
    #[cfg(windows)]
    use rustystudio_core::plugin::vst3_test_plugin::{self, EDITOR_GAIN};
    use std::collections::BTreeSet;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;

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
                ..DeviceInfo::default()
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
            self.render();
            *self.telemetry.read()
        }

        /// Runs a callback of 100 frames and returns the left side.
        fn render(&mut self) -> Vec<f32> {
            self.render_sides()[0].clone()
        }

        /// The same for both sides.
        fn render_sides(&mut self) -> [Vec<f32>; 2] {
            let mut out = [0.0; 200];
            let mut callback = self.running.lock().unwrap();
            callback.as_mut().expect("running")(&mut out);
            [0, 1].map(|side| out.chunks(2).map(|frame| frame[side]).collect())
        }

        /// Does something that waits for the audio thread, which goes on in the meantime.
        fn with_audio<T>(&mut self, work: impl FnOnce(&mut Player) -> T) -> T {
            struct StopOnDrop<'a>(&'a AtomicBool);
            impl Drop for StopOnDrop<'_> {
                fn drop(&mut self) {
                    self.0.store(true, Ordering::Relaxed);
                }
            }
            let stop = AtomicBool::new(false);
            thread::scope(|scope| {
                scope.spawn(|| {
                    let mut out = [0.0; 200];
                    while !stop.load(Ordering::Relaxed) {
                        if let Some(callback) = self.running.lock().unwrap().as_mut() {
                            callback(&mut out);
                        }
                        thread::yield_now();
                    }
                });
                // Also if the work panics.
                let _stop = StopOnDrop(&stop);
                work(&mut self.player)
            })
        }

        fn switch(&mut self) -> Result<(), AudioError> {
            self.player.switch(BackendKind::Wasapi, None)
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

        /// Lets the telemetry report the plugin of a track or bus.
        fn select(&mut self, strip: StripId) {
            let command = RtCommand::SelectPlugin(strip.into());
            self.player.engine_mut().send(command).unwrap();
        }

        /// Lets the audio thread catch up with all changes and give back what it has retired.
        fn settle(&mut self) {
            for _ in 0..3 {
                self.run();
                self.player.update();
            }
        }

        fn install(&mut self, strip: StripId, sample_rate: u32) {
            let (slot, processor) = test_plugin::slot::<2>(sample_rate, MAX_BLOCK_FRAMES);
            self.player.install_effect(strip, slot, processor).unwrap();
        }

        /// Adds a bus and a send to it from the first track.
        fn add_bus(&mut self) -> u64 {
            let bus_id = self.player.add_bus("").unwrap();
            self.player.add_send(1, bus_id).unwrap();
            bus_id
        }
    }

    /// A player whose devices run at `rates`, one after the other.
    fn player(rates: &'static [u32]) -> Fixture {
        let running = Running::default();
        let devices = Arc::clone(&running);
        let rates = Mutex::new(rates.iter());
        let open =
            move |_: BackendKind, _: Option<&str>| -> Result<Box<dyn AudioBackend>, AudioError> {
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
        assert_near(now.levels.get(0)[0], centred(0.5));
        assert_near(now.levels.get(1)[0], centred(0.25));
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
            [now.levels.get(0)[0], now.levels.get(1)[0]]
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
        fixture.install(OnTrack(2), 8_000);
        fixture
            .player
            .set_plugin_param(OnTrack(2), GAIN_ID, 0.5)
            .unwrap();
        fixture.play();
        fixture.settle();
        assert_near(fixture.run().peak, centred(0.25));

        fixture.player.changed_plugins.clear();
        fixture.edit(EditCommand::RemoveTrack { track_id: 2 });
        assert_eq!(fixture.player.update(), [OnTrack(2).into()]);
        assert!(fixture.player.plugin_status(OnTrack(2)).is_none());
        fixture.settle();
        assert_eq!(fixture.player.parked.len(), 1);
        assert!(fixture.player.closing.is_empty());

        fixture.player.undo().unwrap();
        assert_eq!(fixture.player.update(), [OnTrack(2).into()]);
        fixture.settle();
        assert_eq!(fixture.player.arrangement().tracks[1].id, 2);
        assert!(fixture.player.arrangement().tracks[1].effects.len() == 1);
        let gain = |fixture: &mut Fixture| {
            let status = fixture.player.plugin_status(OnTrack(2)).unwrap();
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
        assert_eq!(
            fixture.player.parked[&OnTrack(2).into()].slot.sample_rate(),
            16_000
        );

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
        fixture.install(OnTrack(5), 8_000);
        fixture.player.edit_track(5, |track| track.set_gain(0.5));
        fixture.player.undo().unwrap();
        fixture.settle();
        assert_eq!(fixture.run().track_count, 4);
        fixture.player.redo().unwrap();
        let track = fixture.player.arrangement().tracks[4].clone();
        assert_eq!((track.id, track.gain), (5, 0.5));
        assert!(track.effects.len() == 1 && fixture.player.plugin_status(OnTrack(5)).is_some());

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
        let path =
            std::env::temp_dir().join(format!("rustystudio-{}-load.wav", std::process::id()));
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
        fixture.install(OnTrack(1), 8_000);
        fixture.run();
        fixture.install(OnTrack(3), 8_000);
        fixture.play();
        fixture.run();
        fixture
            .player
            .set_plugin_param(OnTrack(1), GAIN_ID, 0.5)
            .unwrap();
        fixture.select(OnTrack(1));
        let now = fixture.run();
        assert_near(now.peak, centred(0.25));
        assert_eq!(
            (now.plugin_place, now.params.values()),
            (Some(OnTrack(1).into()), &[0.5][..])
        );

        fixture.select(OnTrack(3));
        fixture.run();
        let now = fixture.run();
        assert_eq!(
            (now.plugin_place, now.params.values()),
            (Some(OnTrack(3).into()), &[1.0][..])
        );
        let status = fixture.player.plugin_status(OnTrack(1)).unwrap();
        assert_eq!(status.params[0].current, 0.5);
        assert!(fixture.player.plugin_status(OnTrack(2)).is_none());
        // The CLAP test plugin has no editor.
        assert_eq!(status.editor, EditorState::Unavailable);
        assert!(fixture.player.open_plugin_editor(OnTrack(1)).is_err());

        // Unloading waits for the audio thread, but not here.
        fixture.player.unload_plugin(OnTrack(1));
        assert!(fixture.player.plugin_status(OnTrack(1)).is_none());
        assert_eq!(fixture.player.arrangement().tracks[0].effects, []);
        assert_eq!(fixture.player.closing.len(), 1);
        for _ in 0..2 {
            fixture.run();
            fixture.player.update();
        }
        assert!(fixture.player.closing.is_empty());
        assert_near(fixture.run().levels.get(0)[0], centred(0.5));

        // Commands for a plugin that is gone are harmless.
        assert_eq!(
            fixture.player.set_plugin_param(OnTrack(1), GAIN_ID, 1.0),
            Ok(())
        );
        assert_eq!(fixture.player.open_plugin_editor(OnTrack(1)), Ok(()));
    }

    #[test]
    fn sends_and_buses_are_heard() {
        let mut fixture = player(&[8_000]);
        fixture.player.edit_master(|master| master.limiter = false);
        fixture.add_clip(1, 0.4, 8_000);
        fixture.play();
        let bus_id = fixture.add_bus();
        fixture.settle();
        let now = fixture.run();
        assert_near(now.peak, centred(0.8));
        assert_near(now.bus_levels.get(0)[1], centred(0.4));
        assert_eq!((now.track_count, now.bus_count), (4, 1));

        let mut check = |change: &dyn Fn(&mut Player), expected| {
            change(&mut fixture.player);
            fixture.settle();
            assert_near(fixture.run().peak, centred(expected));
        };
        check(&|p| p.set_send(1, bus_id, -20.0, true), 0.44);
        check(&|p| p.edit_bus(bus_id, |bus| bus.set_gain_db(-20.0)), 0.404);
        check(&|p| p.set_send(1, bus_id, 0.0, true), 0.44);
        check(&|p| p.edit_bus(bus_id, |bus| bus.mute = true), 0.4);
        check(&|p| p.edit_bus(bus_id, |bus| bus.mute = false), 0.44);
        check(&|p| p.remove_send(1, bus_id), 0.4);
        check(&|p| p.add_send(1, bus_id).unwrap(), 0.44);
        check(&|p| p.remove_bus(bus_id), 0.4);
        // Changes to what is gone are harmless.
        check(&|p| p.set_send(1, bus_id, 0.0, true), 0.4);
        check(&|p| p.edit_bus(bus_id, |bus| bus.mute = true), 0.4);
        check(&|p| p.remove_bus(bus_id), 0.4);
        check(&|p| p.remove_send(1, bus_id), 0.4);
        // None of this can be undone, and IDs are not used again.
        assert!(!fixture.player.history().1);
        assert_eq!(fixture.player.add_bus("Hall"), Ok(bus_id + 1));
        let bus = &fixture.player.arrangement().buses[0];
        assert_eq!((bus.id, &*bus.name), (bus_id + 1, "Hall"));
    }

    #[test]
    fn plugins_of_buses_stay_while_the_mixer_changes() {
        let mut fixture = player(&[8_000, 16_000]);
        fixture.player.edit_master(|master| master.limiter = false);
        fixture.add_clip(1, 0.4, 8_000);
        fixture.play();
        // Both have the ID 1.
        let bus_id = fixture.add_bus();
        assert_eq!(bus_id, 1);
        fixture.install(OnTrack(1), 8_000);
        fixture.install(OnBus(1), 8_000);
        let bus = &fixture.player.arrangement().buses[0];
        assert_eq!(bus.effects[0].plugin, test_plugin::descriptor::<2>());
        for (strip, gain) in [(OnTrack(1), 0.5), (OnBus(1), 2.0)] {
            fixture
                .player
                .set_plugin_param(strip, GAIN_ID, gain)
                .unwrap();
        }
        fixture.select(OnBus(1));
        fixture.settle();
        let now = fixture.run();
        // The test plugin halves the right side, so the left one is louder.
        assert_near(now.peak, centred(0.2 + 0.4));
        assert_near(now.bus_levels.get(0)[1], centred(0.4 / 2.0 / 2.0));
        assert_eq!(
            (now.plugin_place, now.params.values()),
            (Some(OnBus(1).into()), &[2.0][..])
        );

        let instances = |fixture: &Fixture| -> Vec<u64> {
            let plugins = fixture.player.plugins.values();
            plugins.map(|plugin| plugin.instance).collect()
        };
        let before = instances(&fixture);
        for step in 0..50 {
            let db = -(step as f32) / 10.0;
            fixture.player.edit_bus(1, |bus| bus.set_gain_db(db));
            fixture.player.edit_bus(1, |bus| bus.set_pan(db / 10.0));
            fixture.player.set_send(1, 1, db, step % 2 == 0);
            fixture.player.edit_track(1, |track| track.set_gain(0.5));
            let new_bus = fixture.player.add_bus("").unwrap();
            // The plugin is there in every single block. If it got lost on the way from one
            // snapshot to the next, it would come back only after a gap.
            assert_eq!(fixture.run().params.values(), [2.0], "{step}");
            fixture.player.remove_bus(new_bus);
            fixture.player.update();
            assert_eq!(fixture.run().params.values(), [2.0], "{step}");
        }
        fixture.settle();
        assert_eq!(instances(&fixture), before);
        assert!(fixture.player.closing.is_empty());
        let gain = |fixture: &mut Fixture, strip| {
            let status = fixture.player.plugin_status(strip).unwrap();
            status.params[0].current
        };
        assert_eq!(gain(&mut fixture, OnTrack(1)), 0.5);
        assert_eq!(gain(&mut fixture, OnBus(1)), 2.0);

        // They follow the device, too.
        fixture.edit(EditCommand::DeleteClips { ids: vec![1] });
        fixture.switch().unwrap();
        assert_eq!(
            fixture.player.plugins[&OnBus(1).into()].slot.sample_rate(),
            16_000
        );
        assert_eq!(gain(&mut fixture, OnBus(1)), 2.0);

        fixture.player.unload_plugin(OnBus(1));
        assert_eq!(fixture.player.arrangement().buses[0].effects, []);
        fixture.settle();
        assert!(fixture.player.closing.is_empty() && fixture.player.plugins.len() == 1);
    }

    /// The largest step from one sample to the next, for a sound that is steady otherwise.
    fn largest_step(sound: &[f32]) -> f32 {
        let steps = sound.windows(2).map(|pair| (pair[1] - pair[0]).abs());
        steps.fold(0.0, f32::max)
    }

    #[test]
    fn removed_buses_fade_out_and_their_plugins_are_closed() {
        let mut fixture = player(&[8_000]);
        fixture.player.edit_master(|master| master.limiter = false);
        fixture.add_clip(1, 0.4, 8_000);
        fixture.play();
        fixture.settle();
        let mut sound = fixture.render();
        let removals: [fn(&mut Player, u64); 4] = [
            |player, bus_id| player.remove_bus(bus_id),
            |player, bus_id| player.remove_send(1, bus_id),
            // All at once, before the audio thread gets to see any of it.
            |player, bus_id| {
                player.remove_send(1, bus_id);
                player.add_send(1, bus_id).unwrap();
                player.remove_send(1, bus_id);
                player.remove_bus(bus_id);
            },
            |player, bus_id| {
                player.edit_bus(bus_id, |bus| bus.solo = true);
                player.remove_bus(bus_id);
            },
        ];
        for remove in removals {
            let bus_id = fixture.add_bus();
            fixture.install(OnBus(bus_id), 8_000);
            for _ in 0..4 {
                sound.extend(fixture.render());
                fixture.player.update();
            }
            assert_near(*sound.last().unwrap(), centred(0.8));
            remove(&mut fixture.player, bus_id);
            for _ in 0..4 {
                sound.extend(fixture.render());
                fixture.player.update();
            }
            assert_near(*sound.last().unwrap(), centred(0.4));
            fixture.player.remove_bus(bus_id);
            assert!(fixture.player.plugin_status(OnBus(bus_id)).is_none());
            for _ in 0..3 {
                sound.extend(fixture.render());
                fixture.player.update();
            }
            assert!(fixture.player.leaving.is_empty() && fixture.player.closing.is_empty());
            assert!(fixture.player.plugins.is_empty());
            assert_eq!(fixture.run().bus_count, 0);
        }
        // Fading takes a block of 100 frames. A click would be a step of 0.28.
        let step = largest_step(&sound);
        assert!(step <= centred(0.4) / 100.0 + 1e-5, "{step}");

        // One that never got to the audio thread, and one that is still there at the end.
        for _ in 0..2 {
            let bus_id = fixture.add_bus();
            fixture.install(OnBus(bus_id), 8_000);
            fixture.player.remove_bus(bus_id);
        }
        fixture.settle();
        assert!(fixture.player.closing.is_empty());
        let bus_id = fixture.add_bus();
        fixture.install(OnBus(bus_id), 8_000);
        fixture.settle();
        fixture.player.remove_bus(bus_id);
    }

    #[test]
    fn the_mixer_has_limits() {
        let mut fixture = player(&[8_000]);
        let refused = |result: Result<(), AudioError>, expected: MixerError| {
            let error = result.unwrap_err();
            assert_eq!(error.to_string(), expected.to_string());
        };
        let player = &mut fixture.player;
        for _ in 4..MAX_TRACKS {
            player.add_track().unwrap();
        }
        refused(player.add_track(), MixerError::TooManyTracks);
        for _ in 0..MAX_BUSES {
            player.add_bus("").unwrap();
        }
        refused(player.add_bus("").map(|_| ()), MixerError::TooManyBuses);
        for track_id in 1..=16 {
            for bus_id in 1..=4 {
                player.add_send(track_id, bus_id).unwrap();
            }
        }
        refused(player.add_send(1, 5), MixerError::TooManySends);
        refused(player.add_send(17, 5), MixerError::TooManySendsInTotal);
        refused(player.add_send(17, 99), MixerError::BusNotFound);
        let descriptor = test_plugin::descriptor::<2>();
        let result = player.load_plugin(OnBus(99), &descriptor);
        refused(result.map(|_| ()), MixerError::BusNotFound);

        // A track with sends can only come back if there is room for them.
        fixture.edit(EditCommand::RemoveTrack { track_id: 1 });
        fixture.player.add_send(17, 5).unwrap();
        let result = fixture.player.undo();
        refused(result, MixerError::TooManySendsInTotal);
        fixture.player.remove_send(17, 5);
        fixture.player.undo().unwrap();
        fixture.settle();
        let now = fixture.run();
        assert_eq!((now.track_count, now.bus_count), (MAX_TRACKS, MAX_BUSES));
    }

    fn point(target: AutomationTarget, beat: f64, value: f64) -> EditCommand {
        EditCommand::AddAutomationPoint {
            target,
            beat,
            value,
        }
    }

    /// The whole way from an edit to the sound and back, with real snapshots and the history.
    #[test]
    fn automation_is_heard_while_playing_and_can_be_undone() {
        let mut fixture = player(&[8_000]);
        fixture.player.edit_master(|master| master.limiter = false);
        fixture.add_clip(1, 0.4, 8_000);
        fixture.install(OnTrack(1), 8_000);
        fixture.player.clear_history();
        fixture.select(OnTrack(1));
        fixture.play();
        let peak = |fixture: &mut Fixture| {
            fixture.settle();
            fixture.run().peak
        };
        assert_near(peak(&mut fixture), centred(0.4));
        let gain = AutomationTarget::param(OnTrack(1), GAIN_ID);
        for (target, value, expected) in [
            (gain, 0.5, 0.2),
            (AutomationTarget::TrackGain(1), -20.0, 0.02),
            (AutomationTarget::MasterGain, -20.0, 0.002),
        ] {
            fixture.edit(point(target, 0.0, value));
            assert_near(peak(&mut fixture), centred(expected));
        }
        fixture
            .player
            .set_plugin_param(OnTrack(1), GAIN_ID, 0.75)
            .unwrap();
        fixture.settle();
        assert_eq!(fixture.run().params.values(), [0.5]);
        // Stopping brings back what the user has set, and playing the automation.
        fixture.player.engine_mut().send(RtCommand::Pause).unwrap();
        fixture.settle();
        assert_eq!(fixture.run().params.values(), [0.75]);
        fixture.play();
        assert_near(peak(&mut fixture), centred(0.002));

        for expected in [0.02, 0.2, 0.3] {
            fixture.player.undo().unwrap();
            assert_near(peak(&mut fixture), centred(expected));
        }
        for _ in 0..3 {
            fixture.player.redo().unwrap();
        }
        assert_near(peak(&mut fixture), centred(0.002));

        // The track takes its automation and its plugin along, and brings both back.
        fixture.edit(EditCommand::RemoveTrack { track_id: 1 });
        fixture.settle();
        assert_eq!(fixture.player.arrangement().automation.len(), 1);
        fixture.player.undo().unwrap();
        assert_eq!(fixture.player.arrangement().automation.len(), 3);
        assert_near(peak(&mut fixture), centred(0.002));
    }

    #[test]
    fn automation_goes_with_its_plugin_bus_or_send() {
        let mut fixture = player(&[8_000, 16_000]);
        let bus_id = fixture.add_bus();
        for strip in [OnTrack(1), OnBus(bus_id)] {
            fixture.install(strip, 8_000);
        }
        let on_track = AutomationTarget::param(OnTrack(1), GAIN_ID);
        let on_bus = AutomationTarget::param(OnBus(bus_id), GAIN_ID);
        let send = AutomationTarget::TrackSendLevel {
            track_id: 1,
            bus_id,
        };
        let targets = |fixture: &Fixture| -> Vec<AutomationTarget> {
            let lanes = fixture.player.arrangement().automation.iter();
            lanes.map(|lane| lane.target).collect()
        };
        fixture.player.clear_history();
        for target in [on_track, on_bus, send] {
            fixture.edit(point(target, 0.0, 0.5));
        }
        assert_eq!(targets(&fixture), [send, on_track, on_bus]);
        // It stays where it is when another one of the same plugin comes, also at another sample rate.
        fixture.install(OnTrack(1), 8_000);
        fixture.switch().unwrap();
        assert_eq!(targets(&fixture).len(), 3);
        // The other one has a parameter with the same ID, but it is not automated.
        fixture.player.unload_plugin(OnTrack(1));
        assert_eq!(targets(&fixture), [send, on_bus]);
        fixture.player.remove_send(1, bus_id);
        assert_eq!(targets(&fixture), [on_bus]);
        fixture.player.remove_bus(bus_id);
        assert!(targets(&fixture).is_empty());
        // Nothing of that comes back.
        assert_eq!(fixture.player.history(), (false, false));
        let refused = fixture.player.edit(&point(on_bus, 0.0, 0.5));
        assert_eq!(
            refused.unwrap_err().to_string(),
            "the parameter does not exist"
        );
        fixture.settle();
        assert!(fixture.player.closing.is_empty());
    }

    /// Loads plugins without the audio thread taking part in between.
    #[test]
    fn plugins_that_were_never_used_are_closed_as_well() {
        let mut fixture = player(&[8_000]);
        for _ in 0..5 {
            fixture.install(OnTrack(1), 8_000);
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
        fixture.install(OnTrack(1), 8_000);
        fixture.select(OnTrack(1));
        fixture
            .player
            .set_plugin_param(OnTrack(1), GAIN_ID, 0.5)
            .unwrap();
        fixture.run();
        fixture.player.update();
        assert_eq!(fixture.run().params.values(), [0.5]);

        fixture.switch().unwrap();
        let now = fixture.run();
        assert_eq!((now.sample_rate, now.params.values()), (16_000, &[0.5][..]));
        let rate = |fixture: &Fixture| {
            fixture.player.plugins[&OnTrack(1).into()]
                .slot
                .sample_rate()
        };
        assert_eq!(rate(&fixture), 16_000);

        // The third device fails to start, so the plugin returns to the previous rate.
        assert!(fixture.switch().is_err());
        assert_eq!(rate(&fixture), 16_000);
        assert!(fixture.run().loaded_plugin.is_some());
        assert_eq!(
            fixture.player.plugin_status(OnTrack(1)).unwrap().params[0].current,
            0.5
        );
    }

    #[test]
    fn a_plugin_that_cannot_be_loaded_changes_nothing() {
        let mut fixture = player(&[8_000]);
        fixture.install(OnTrack(1), 8_000);
        let mut descriptor = test_plugin::descriptor::<2>();
        descriptor.path = "missing.clap".into();
        assert!(matches!(
            fixture.player.load_plugin(OnTrack(1), &descriptor),
            Err(AudioError::PluginError(_))
        ));
        assert!(fixture.player.plugin_status(OnTrack(1)).is_some());
        assert_eq!(
            fixture.player.load_plugin(OnTrack(99), &descriptor),
            Err(AudioError::TrackNotFound)
        );
    }

    impl Fixture {
        /// Gives a track the synthesizer, and arms it if that is wanted.
        fn add_synth(&mut self, track_id: u64, armed: bool) {
            self.player
                .set_instrument(track_id, Some(InstrumentKind::Synth))
                .unwrap();
            self.player.arm_track(track_id, armed).unwrap();
            self.settle();
        }

        /// Runs callbacks until a beat, which is 40 of them. The control thread does its work
        /// in between.
        fn run_to(&mut self, beat: f64) -> f32 {
            let mut peak = 0.0_f32;
            // More than enough for every test, in case that the beat never comes.
            for _ in 0..1_000 {
                if self.player.engine.position() as f64 >= beat * 4_000.0 {
                    return peak;
                }
                peak = peak.max(self.run().peak);
                self.player.update();
                self.player.update_recording().unwrap();
            }
            panic!("the playhead does not get to beat {beat}");
        }

        fn send(&mut self, command: RtCommand) {
            self.player.engine_mut().send(command).unwrap();
            self.run();
            self.player.update_recording().unwrap();
        }

        fn inject(&mut self, events: &[MidiEvent]) {
            self.player.midi.inject(events);
        }

        /// The start and the length of the only MIDI clip, and its notes with pitch, velocity,
        /// start and length.
        #[track_caller]
        fn recorded(&self) -> (f64, f64, Vec<RecordedNote>) {
            let [clip] = &self.player.arrangement().midi_clips[..] else {
                panic!("{:?}", self.player.arrangement().midi_clips);
            };
            let notes = clip.notes.iter();
            let notes = notes.map(|n| (n.pitch, n.velocity, n.start_beat, n.length_beats));
            (clip.start_beat, clip.length_beats, notes.collect())
        }
    }

    type RecordedNote = (u8, u8, f64, f64);

    fn on(pitch: u8, velocity: u8) -> MidiEvent {
        MidiEvent::note_on(0, pitch, velocity)
    }

    fn off(pitch: u8) -> MidiEvent {
        MidiEvent::note_off(0, pitch)
    }

    /// The whole way from the queue of the MIDI device to a clip that can be played and undone.
    #[test]
    fn midi_is_recorded_to_a_clip() {
        let mut fixture = player(&[8_000]);
        fixture.add_synth(2, true);
        fixture.player.clear_history();
        fixture.send(RtCommand::Seek(8_000));
        // A note that is played before recording is heard but not recorded.
        fixture.inject(&[on(50, 100)]);
        assert!(fixture.run().peak > 0.0);
        fixture.inject(&[off(50)]);
        fixture.settle();

        fixture.player.start_recording().unwrap();
        assert!(fixture.run().recording);
        fixture.run_to(3.0);
        fixture.inject(&[on(60, 90)]);
        assert!(fixture.run_to(3.5) > 0.0);
        fixture.inject(&[on(64, 40), off(60)]);
        fixture.run_to(4.0);
        // Both in the same buffer.
        fixture.inject(&[on(67, 127), off(67), off(64)]);
        fixture.run_to(5.0);
        // Still held at the end.
        fixture.inject(&[on(72, 1)]);
        fixture.run_to(5.5);
        assert!(fixture.player.arrangement().midi_clips.is_empty());
        fixture
            .player
            .engine_mut()
            .send(RtCommand::StopRecord)
            .unwrap();
        let now = fixture.run();
        assert!(now.playing && !now.recording);
        fixture.player.update_recording().unwrap();
        fixture.send(RtCommand::Stop);

        let expected = vec![
            (60, 90, 1.0, 0.5),
            (64, 40, 1.5, 0.5),
            (67, 127, 2.0, MIN_NOTE_BEATS),
            (72, 1, 3.0, 0.5),
        ];
        assert_eq!(fixture.recorded(), (2.0, 3.5, expected.clone()));
        let clip = fixture.player.arrangement().midi_clips[0].clone();
        assert_eq!((clip.track_id, &*clip.name), (2, "MIDI 1"));

        // It is played like any other clip.
        for _ in 0..4 {
            fixture.settle();
        }
        fixture.send(RtCommand::Play);
        assert_eq!(fixture.run_to(3.0), 0.0);
        assert!(fixture.run_to(3.5) > 0.05);

        assert_eq!(fixture.player.history(), (true, false));
        fixture.player.undo().unwrap();
        assert!(fixture.player.arrangement().midi_clips.is_empty());
        assert_eq!(fixture.player.history(), (false, true));
        fixture.player.redo().unwrap();
        assert_eq!(fixture.player.arrangement().midi_clips, [clip]);
    }

    #[test]
    fn recording_takes_an_armed_track() {
        let mut fixture = player(&[8_000]);
        assert_eq!(
            fixture.player.start_recording(),
            Err(AudioError::NothingArmed)
        );
        let now = fixture.run();
        assert!(!now.recording && !now.playing);

        // Tracks can be armed and disarmed while recording. An instrument is not needed, but the track
        // has to listen to MIDI. At first, it is audio, for which there is no input here.
        fixture.player.arm_track(1, true).unwrap();
        let result = fixture.player.start_recording();
        assert_eq!(result, Err(AudioError::InputNotFound));
        let none = InputSource::None;
        fixture.player.set_input_source(1, none).unwrap();
        let result = fixture.player.start_recording();
        assert_eq!(result, Err(AudioError::NothingArmed));
        for track_id in [1, 3] {
            let midi = InputSource::Midi;
            fixture.player.set_input_source(track_id, midi).unwrap();
        }
        fixture.player.arm_track(1, true).unwrap();
        fixture.settle();
        fixture.player.start_recording().unwrap();
        fixture.run_to(1.0);
        fixture.inject(&[on(60, 100)]);
        fixture.run_to(1.5);
        fixture.player.arm_track(1, false).unwrap();
        fixture.player.arm_track(3, true).unwrap();
        fixture.run_to(2.0);
        fixture.inject(&[off(60), on(62, 100)]);
        fixture.run_to(3.0);
        fixture.send(RtCommand::Pause);
        let clips = &fixture.player.arrangement().midi_clips;
        let notes: Vec<_> = clips
            .iter()
            .flat_map(|c| {
                c.notes
                    .iter()
                    .map(|n| (c.track_id, n.pitch, n.length_beats))
            })
            .collect();
        assert_eq!(notes, [(1, 60, 0.5), (3, 62, 1.0)]);

        // Nothing is played, so nothing is created.
        fixture.player.clear_history();
        fixture.player.start_recording().unwrap();
        fixture.run_to(5.0);
        fixture.send(RtCommand::Stop);
        assert_eq!(fixture.player.arrangement().midi_clips.len(), 2);
        assert_eq!(fixture.player.history(), (false, false));
        // Neither if the track is gone.
        fixture.player.start_recording().unwrap();
        fixture.inject(&[on(60, 100)]);
        fixture.run_to(1.0);
        fixture.edit(EditCommand::RemoveTrack { track_id: 3 });
        fixture.send(RtCommand::Stop);
        assert_eq!(fixture.player.arrangement().midi_clips.len(), 1);
    }

    #[test]
    fn stopping_goes_back_to_where_the_loop_begins() {
        let mut fixture = player(&[8_000]);
        fixture.edit(EditCommand::SetLoopRange {
            start: 2.0,
            end: 4.0,
        });
        fixture.settle();
        let mut stop_at = |command| {
            fixture.send(command);
            fixture.send(RtCommand::Seek(10_000));
            fixture.play();
            fixture.run();
            fixture.send(RtCommand::Pause);
            let paused = fixture.run();
            assert!(!paused.playing && paused.position > 10_000);
            fixture.send(RtCommand::Stop);
            let stopped = fixture.run();
            assert!(!stopped.playing);
            stopped.position
        };
        assert_eq!(stop_at(RtCommand::SetLoop(false)), 0);
        assert_eq!(stop_at(RtCommand::SetLoop(true)), 8_000);
        // Without a range, everything is repeated.
        fixture.edit(EditCommand::ClearLoopRange);
        fixture.settle();
        fixture.send(RtCommand::Stop);
        assert_eq!(fixture.run().position, 0);

        // Another project begins at the start, wherever the loop of this one was.
        fixture.edit(EditCommand::SetLoopRange {
            start: 2.0,
            end: 4.0,
        });
        fixture.settle();
        fixture.send(RtCommand::Stop);
        assert_eq!(fixture.run().position, 8_000);
        fixture.with_audio(Player::new_project);
        assert_eq!(fixture.run().position, 0);
    }

    /// The loop is ignored while recording. Whatever else moves the playhead ends it.
    #[test]
    fn the_playhead_never_jumps_while_recording() {
        let mut fixture = player(&[8_000]);
        fixture.add_synth(1, true);
        fixture.edit(EditCommand::SetLoopRange {
            start: 0.0,
            end: 1.0,
        });
        fixture.settle();
        fixture.send(RtCommand::SetLoop(true));
        fixture.player.start_recording().unwrap();
        fixture.run_to(0.5);
        fixture.inject(&[on(60, 100)]);
        fixture.run_to(2.0);
        let now = fixture.run();
        assert!(now.looping && now.recording && now.position > 8_000);
        fixture
            .player
            .engine_mut()
            .send(RtCommand::StopRecord)
            .unwrap();
        // Back into the loop.
        assert!(fixture.run().position < 4_000);
        fixture.player.update_recording().unwrap();
        let (start, length, notes) = fixture.recorded();
        assert_eq!((start, length), (0.0, 2.025));
        assert_eq!(notes, [(60, 100, 0.5, 1.525)]);
        fixture.player.undo().unwrap();

        for jump in [RtCommand::Seek(16_000), RtCommand::Stop] {
            fixture.send(RtCommand::Pause);
            fixture.send(RtCommand::Seek(4_000));
            fixture.player.start_recording().unwrap();
            fixture.inject(&[on(60, 100)]);
            fixture.run_to(1.5);
            fixture.send(jump);
            assert_eq!(fixture.recorded().1, 0.5);
            assert!(!fixture.run().recording);
            fixture.player.undo().unwrap();
        }
        fixture.send(RtCommand::Stop);
        fixture.player.start_recording().unwrap();
        fixture.inject(&[on(60, 100)]);
        fixture.run_to(1.5);
        fixture.edit(EditCommand::SetBpm { bpm: 60.0 });
        let now = fixture.run();
        assert!(now.playing && !now.recording);
        fixture.player.update_recording().unwrap();
        assert_eq!(fixture.recorded().1, 1.5);
    }

    #[test]
    fn instruments_stay_while_the_arrangement_changes() {
        let mut fixture = player(&[8_000, 16_000]);
        fixture.add_synth(1, true);
        fixture.add_synth(2, false);
        let instances = |fixture: &Fixture| -> Vec<(u64, u64)> {
            let instruments = fixture.player.instruments.iter();
            instruments.map(|(id, i)| (*id, i.instance)).collect()
        };
        let before = instances(&fixture);
        assert_eq!(before.len(), 2);
        fixture.play();
        for step in 0..50 {
            fixture.inject(&[on(60, 100)]);
            // It is there in every single block, and starts to sound at once.
            assert!(fixture.run().peak > 0.0, "{step}");
            fixture.inject(&[off(60)]);
            fixture
                .player
                .edit_track(1, |track| track.set_gain(1.0 - step as f32 / 100.0));
            fixture.player.add_track().unwrap();
            // The note fades out across the change.
            assert!(fixture.run().peak > 0.0, "{step}");
            fixture.player.undo().unwrap();
            fixture.player.update();
        }
        assert_eq!(instances(&fixture), before);
        fixture.settle();

        // New ones for the new sample rate.
        fixture.switch().unwrap();
        fixture.inject(&[on(69, 127)]);
        let mut sound = Vec::new();
        for _ in 0..80 {
            sound.extend(fixture.render());
        }
        let crossings = sound.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0);
        // Half a second of 440 Hz.
        assert!((218..=221).contains(&crossings.count()));

        // It fades out, and nothing of it is left. The track comes back with a new one.
        fixture.player.set_instrument(1, None).unwrap();
        let mut end = fixture.render();
        end.insert(0, *sound.last().unwrap());
        let step = largest_step(&end);
        assert!(step < 0.05 && end[100].abs() < 0.005, "{step}");
        fixture.settle();
        assert_eq!(fixture.run().peak, 0.0);
        assert!(fixture.player.leaving.is_empty());
        assert_eq!(instances(&fixture).len(), 1);
        fixture.edit(EditCommand::RemoveTrack { track_id: 2 });
        fixture.settle();
        assert!(instances(&fixture).is_empty() && fixture.player.leaving.is_empty());
        fixture.player.undo().unwrap();
        fixture.settle();
        assert_eq!(instances(&fixture).len(), 1);
    }

    /// A player with two instruments that play a long note each, the first one on the left and
    /// the second one on the right. The clips have the IDs 1 and 2.
    fn playing_two_notes() -> Fixture {
        let mut fixture = player(&[8_000]);
        fixture.player.edit_master(|master| master.limiter = false);
        for (track_id, pan, pitch) in [(1, -1.0, 60), (2, 1.0, 67)] {
            fixture.add_synth(track_id, false);
            fixture
                .player
                .edit_track(track_id, |track| track.set_pan(pan));
            fixture.edit(EditCommand::AddMidiClip {
                track_id,
                start_beat: 0.0,
                length_beats: 16.0,
                name: String::new(),
            });
            fixture.edit(EditCommand::AddNote {
                clip_id: track_id,
                note: MidiNote {
                    pitch,
                    velocity: 127,
                    start_beat: 0.0,
                    length_beats: 16.0,
                    channel: 0,
                },
            });
        }
        fixture.add_bus();
        fixture.settle();
        fixture.player.clear_history();
        fixture.settle();
        fixture.play();
        fixture.run_to(0.5);
        fixture
    }

    fn rms(sound: &[f32]) -> f32 {
        let sum: f32 = sound.iter().map(|sample| sample * sample).sum();
        (sum / sound.len() as f32).sqrt()
    }

    /// How much louder a sound is than another one, in decibels.
    fn louder(sound: &[f32], reference: &[f32]) -> f32 {
        20.0 * (rms(sound) / rms(reference)).log10()
    }

    /// Every step of a fader is a snapshot of its own. Compares what is heard with the same notes
    /// without anybody touching a fader.
    #[test]
    fn dragging_a_fader_does_not_cut_notes() {
        let mut reference = playing_two_notes();
        let mut fixture = playing_two_notes();
        // Without the sends, so that only the faders matter.
        for fixture in [&mut reference, &mut fixture] {
            fixture.player.remove_send(1, 1);
            fixture.settle();
        }
        // The fader of another track, and everything about a bus.
        for step in 0..60 {
            let part = step as f32 / 60.0;
            let player = &mut fixture.player;
            match step % 4 {
                0 => player.edit_track(3, |track| track.set_gain(part)),
                1 => player.edit_bus(1, |bus| bus.set_gain_db(-part)),
                2 => player.edit_bus(1, |bus| bus.mute = !bus.mute),
                _ => player.edit_track(4, |track| track.set_pan(part)),
            }
            assert_eq!(fixture.render_sides(), reference.render_sides(), "{step}");
            fixture.player.update();
        }
        // Its own fader changes the level by as much as it says, and nothing else.
        for step in 1..=60 {
            let gain = 1.0 - step as f32 / 100.0;
            fixture.player.edit_track(1, |track| track.set_gain(gain));
            let [left, right] = fixture.render_sides();
            let [expected_left, expected_right] = reference.render_sides();
            let change = louder(&left, &expected_left) - 20.0 * gain.log10();
            assert!(change.abs() < 0.5, "{change} dB at {gain}");
            assert_eq!(right, expected_right, "{step}");
            fixture.player.update();
        }
        // The master at last, and back again.
        for gain in [0.9, 0.8, 0.9, 1.0] {
            fixture.player.edit_master(|master| master.set_gain(gain));
            fixture.player.edit_track(1, |track| track.set_gain(1.0));
            fixture.settle();
            reference.settle();
        }
        let [left, right] = fixture.render_sides();
        let [expected_left, expected_right] = reference.render_sides();
        assert!(louder(&left, &expected_left).abs() < 0.01);
        assert!(louder(&right, &expected_right).abs() < 0.01);
    }

    fn param(track_id: u64, param_id: u32) -> AutomationTarget {
        AutomationTarget::InstrumentParam { track_id, param_id }
    }

    /// The sliders of the synthesizer change how a note sounds. Everything that they do not
    /// change stays the same to the sample, and there is no new snapshot in between.
    #[test]
    fn moving_the_sliders_of_an_instrument_does_not_cut_notes() {
        let mut reference = playing_two_notes();
        let mut fixture = playing_two_notes();
        // Has nothing to do with a note that is in its sustain already.
        for step in 0..60 {
            let part = f64::from(step) / 60.0;
            let (param_id, value) = match step % 3 {
                0 => (ATTACK, 2.0 * part),
                1 => (DECAY, 2.0 * part),
                _ => (RELEASE, 0.001),
            };
            fixture.player.set_instrument_param(1, param_id, value);
            // There is no snapshot on its way, and none that waits to be sent.
            let player = &mut fixture.player;
            assert!(!player.snapshot_outdated && player.engine.is_ready_for_snapshot());
            assert_eq!(fixture.render_sides(), reference.render_sides(), "{step}");
            fixture.player.update();
        }
        // The gain changes the level by as much as it says, while it is moving as well.
        for step in 0..60 {
            let gain = 0.8 - f64::from(step) / 100.0;
            fixture.player.set_instrument_param(1, GAIN, gain);
            // There is no snapshot on its way, and none that waits to be sent.
            let player = &mut fixture.player;
            assert!(!player.snapshot_outdated && player.engine.is_ready_for_snapshot());
            let [left, right] = fixture.render_sides();
            let [expected_left, expected_right] = reference.render_sides();
            let change = louder(&left, &expected_left) - 20.0 * (gain as f32 / 0.8).log10();
            assert!(change.abs() < 0.5, "{change} dB at {gain}");
            assert_eq!(right, expected_right, "{step}");
            fixture.player.update();
        }
        // It cuts off nothing on the way to another waveform and a lower cutoff, and back.
        for (param_id, value) in [
            (WAVEFORM, 1.0),
            (CUTOFF, 300.0),
            (RESONANCE, 0.8),
            (RESONANCE, 0.0),
            (CUTOFF, 20_000.0),
            (WAVEFORM, 0.0),
            (GAIN, 0.8),
        ] {
            fixture.player.set_instrument_param(1, param_id, value);
            for _ in 0..4 {
                let [left, _] = fixture.render_sides();
                assert!(rms(&left) > 0.01, "{param_id}");
                reference.render_sides();
                fixture.player.update();
            }
        }
        let [left, _] = fixture.render_sides();
        let [expected, _] = reference.render_sides();
        assert!(louder(&left, &expected).abs() < 0.01);
    }

    #[test]
    fn the_parameters_of_an_instrument_belong_to_it() {
        let mut fixture = player(&[8_000, 16_000]);
        // Without an instrument, there is nothing to set.
        fixture.player.set_instrument_param(1, GAIN, 0.3);
        fixture.player.set_instrument_param(99, GAIN, 0.3);
        let params = |fixture: &Fixture| fixture.player.arrangement().tracks[0].instrument_params;
        assert!(params(&fixture).is_default());
        fixture.add_synth(1, true);
        fixture.player.set_instrument_param(1, GAIN, 7.0);
        fixture.player.set_instrument_param(1, 99, 0.3);
        assert_eq!(params(&fixture).gain, 1.0);
        fixture.player.set_instrument_param(1, GAIN, 0.4);
        assert!(!fixture.player.history().0);

        // How loud a note is after its decay, compared to the default gain.
        let level = |fixture: &mut Fixture| {
            fixture.inject(&[on(69, 127)]);
            for _ in 0..40 {
                fixture.run();
                fixture.player.update();
            }
            let level = fixture.run().peak / centred(0.25 * 0.7);
            fixture.inject(&[off(69)]);
            fixture.settle();
            level
        };
        assert!((level(&mut fixture) - 0.5).abs() < 0.01);
        // Another device takes a new instrument, which knows all of it.
        fixture.switch().unwrap();
        assert!((level(&mut fixture) - 0.5).abs() < 0.01);
        // So does a track that comes back.
        fixture.edit(EditCommand::RemoveTrack { track_id: 1 });
        fixture.settle();
        fixture.player.undo().unwrap();
        fixture.settle();
        assert!((level(&mut fixture) - 0.5).abs() < 0.01);

        // With the instrument, everything about it goes, and undoing does not bring it back.
        for target in [param(1, CUTOFF), AutomationTarget::TrackPan(1)] {
            fixture.edit(EditCommand::AddAutomationPoint {
                target,
                beat: 0.0,
                value: 0.5,
            });
        }
        fixture.player.set_instrument(1, None).unwrap();
        fixture
            .player
            .set_instrument(1, Some(InstrumentKind::Synth))
            .unwrap();
        assert!(params(&fixture).is_default());
        let targets = |fixture: &Fixture| -> Vec<AutomationTarget> {
            let lanes = fixture.player.arrangement().automation.iter();
            lanes.map(|lane| lane.target).collect()
        };
        assert_eq!(targets(&fixture), [AutomationTarget::TrackPan(1)]);
        fixture.player.undo().unwrap();
        assert!(targets(&fixture).is_empty());
        // The curve of the instrument is not in the history any more.
        assert_eq!(fixture.player.history(), (false, true));
        fixture.player.redo().unwrap();
        assert_eq!(targets(&fixture), [AutomationTarget::TrackPan(1)]);
        assert_eq!(fixture.player.history(), (true, false));
        // Both happened before the audio thread got to see any of it.
        fixture.settle();
        assert!((level(&mut fixture) - 1.0).abs() < 0.01);
        // Choosing the same one again changes nothing.
        fixture.player.set_instrument_param(1, GAIN, 0.4);
        fixture
            .player
            .set_instrument(1, Some(InstrumentKind::Synth))
            .unwrap();
        assert_eq!(params(&fixture).gain, 0.4);
    }

    /// While playing, the curve has the parameter. The value that the user sets waits.
    #[test]
    fn automation_of_an_instrument_gives_the_manual_value_back() {
        let mut fixture = playing_two_notes();
        let mut reference = playing_two_notes();
        let change = |fixture: &mut Fixture, reference: &mut Fixture| {
            for fixture in [&mut *fixture, &mut *reference] {
                fixture.settle();
            }
            let [left, _] = fixture.render_sides();
            let [expected, _] = reference.render_sides();
            louder(&left, &expected)
        };
        fixture.edit(EditCommand::AddAutomationPoint {
            target: param(1, GAIN),
            beat: 0.0,
            value: 0.4,
        });
        let half = 20.0 * 0.5_f32.log10();
        assert!((change(&mut fixture, &mut reference) - half).abs() < 0.1);
        fixture.player.set_instrument_param(1, GAIN, 0.2);
        assert!((change(&mut fixture, &mut reference) - half).abs() < 0.1);
        fixture.edit(EditCommand::SetAutomationEnabled {
            target: param(1, GAIN),
            enabled: false,
        });
        assert!((change(&mut fixture, &mut reference) - 2.0 * half).abs() < 0.1);
        let params = fixture.player.arrangement().tracks[0].instrument_params;
        assert_eq!(params.gain, 0.2);
    }

    /// Choosing a track does not even take a new snapshot.
    #[test]
    fn selecting_a_track_does_not_cut_notes() {
        let mut reference = playing_two_notes();
        let mut fixture = playing_two_notes();
        for fixture in [&mut reference, &mut fixture] {
            fixture.install(OnTrack(3), 8_000);
            fixture.settle();
        }
        fixture.player.take_arrangement_changed();
        for strip in [OnTrack(3), OnTrack(2), OnBus(1), OnTrack(1), OnTrack(3)] {
            fixture.select(strip);
            fixture.player.update();
            // The queue for snapshots is still empty, and there is nothing to be sent.
            assert!(fixture.player.engine_mut().is_ready_for_snapshot());
            assert!(!fixture.player.snapshot_outdated);
            assert_eq!(fixture.render_sides(), reference.render_sides());
            // The telemetry follows at once.
            let now = *fixture.telemetry.read();
            let expected = Some(strip).filter(|strip| *strip == OnTrack(3));
            assert_eq!(now.plugin_place, expected.map(PluginPlace::from));
        }
        assert!(!fixture.player.take_arrangement_changed());

        // It stays the same when the stream is opened again.
        fixture.player.engine_mut().stop().unwrap();
        fixture.player.engine_mut().start().unwrap();
        assert_eq!(fixture.run().plugin_place, Some(OnTrack(3).into()));
    }

    #[test]
    fn editing_a_clip_only_ends_the_notes_of_its_track() {
        let mut reference = playing_two_notes();
        let mut fixture = playing_two_notes();
        let resize = |clip_id| EditCommand::ResizeNote {
            clip_id,
            note_index: 0,
            length_beats: 15.0,
        };
        // An edit and undoing it, on one track after the other.
        for (side, clip_id) in [(0, 1), (1, 2)] {
            for undone in [false, true] {
                // Starts the note again.
                for fixture in [&mut reference, &mut fixture] {
                    fixture.send(RtCommand::Stop);
                    fixture.play();
                    fixture.run_to(0.5);
                }
                if undone {
                    fixture.player.undo().unwrap();
                } else {
                    fixture.edit(resize(clip_id));
                }
                // The notes that end fade out within a tenth of a second.
                for block in 0..12 {
                    let (sound, expected) = (fixture.render_sides(), reference.render_sides());
                    // Panning lets a tiny bit of the other track through.
                    let mut other = sound[1 - side].iter().zip(&expected[1 - side]);
                    let is_same = other.all(|(a, b)| (a - b).abs() < 1e-6);
                    assert!(is_same, "{clip_id} {block}");
                    if block > 8 {
                        assert!(rms(&sound[side]) < 1e-6, "{clip_id} {block}");
                        assert!(rms(&expected[side]) > 0.1);
                    }
                    fixture.player.update();
                }
            }
        }
    }

    #[test]
    fn lost_midi_events_are_counted() {
        let mut fixture = player(&[8_000]);
        fixture.add_synth(1, true);
        let events = vec![on(60, 100); MAX_MIDI_QUEUE + 10];
        fixture.inject(&events);
        assert_eq!(fixture.run().midi_events_dropped, 10);
        // The control thread is busy, so the recording does not fit into its queue. The end of
        // the recording still does.
        fixture.player.start_recording().unwrap();
        for _ in 0..3 {
            fixture.inject(&vec![on(60, 100); 500]);
            fixture.run();
        }
        let lost = fixture.run().midi_events_dropped;
        assert!(lost > 400, "{lost}");
        fixture.send(RtCommand::StopRecord);
        assert_eq!(fixture.recorded().2.len(), 1_510 - lost as usize);

        // What arrives while there is no stream is too old when it starts again.
        fixture.player.engine_mut().stop().unwrap();
        fixture.inject(&[on(60, 100)]);
        fixture.player.engine_mut().start().unwrap();
        // The notes that were held before fade out.
        for _ in 0..4 {
            fixture.settle();
        }
        assert_eq!(fixture.run().peak, 0.0);
        assert!(!fixture.run().midi_input_active);
    }

    /// The complete way of an edit in the plugin's own window to the sound and the telemetry.
    #[cfg(windows)]
    #[test]
    fn edits_in_the_editor_change_the_sound() {
        let mut fixture = player(&[8_000]);
        fixture.add_clip(2, 0.5, 8_000);
        let (slot, processor) = vst3_test_plugin::slot(8_000, MAX_BLOCK_FRAMES);
        fixture
            .player
            .install_effect(OnTrack(2), slot, processor)
            .unwrap();
        fixture.select(OnTrack(2));
        fixture.play();
        fixture.run();
        fixture.player.update();
        assert_near(fixture.run().peak, centred(0.5));

        // The test plugin's editor turns down the gain when it opens.
        fixture.player.open_plugin_editor(OnTrack(2)).unwrap();
        assert_eq!(fixture.player.update(), [OnTrack(2).into()]);
        let editor =
            |fixture: &mut Fixture| fixture.player.plugin_status(OnTrack(2)).unwrap().editor;
        assert_eq!(editor(&mut fixture), EditorState::Open);
        let now = fixture.run();
        assert_eq!(now.params.values()[0], EDITOR_GAIN);
        assert_near(now.peak, centred(0.5 * EDITOR_GAIN as f32));

        fixture.player.close_plugin_editor(OnTrack(2));
        assert_eq!(editor(&mut fixture), EditorState::Closed);
    }

    #[test]
    fn the_latency_of_plugins_is_reported_but_not_added() {
        let mut fixture = player(&[8_000, 16_000]);
        fixture.install(OnTrack(1), 8_000);
        let engine = fixture.player.engine().reported_latency();
        let latency =
            |fixture: &mut Fixture| fixture.player.plugin_status(OnTrack(1)).unwrap().latency;
        assert_eq!(latency(&mut fixture), Some(test_plugin::latency(8_000)));
        fixture.settle();
        // Nothing has changed since then.
        assert_eq!(fixture.player.update(), []);
        fixture.switch().unwrap();
        assert_eq!(fixture.player.update(), [OnTrack(1).into()]);
        assert_eq!(latency(&mut fixture), Some(test_plugin::latency(16_000)));
        assert_eq!(fixture.player.engine().reported_latency(), engine);
        assert_eq!(fixture.run().latency_ms, engine.as_secs_f32() * 1_000.0);
    }

    /// Outputs with names and sample rates, see [`FakeDevice`]. The first one is the default.
    struct FakeOutputs {
        outputs: &'static [(&'static str, u32)],
        running: Running,
        input: RunningInput,
    }

    /// An input that delivers what a test wants. It only supports 8 kHz.
    struct FakeInput {
        name: String,
        buffer_frames: u32,
        running: RunningInput,
    }

    /// What the test and the running [`FakeInput`] share.
    #[derive(Clone, Default)]
    struct RunningInput {
        callback: Arc<Mutex<Option<InputCallback>>>,
        is_lost: Arc<AtomicBool>,
        /// The names and buffer sizes of all inputs that were started so far.
        started: Arc<Mutex<Vec<(String, u32)>>>,
    }

    impl RunningInput {
        /// Delivers a buffer. Both channels are the same.
        fn deliver(&self, samples: &[f32]) {
            let buffer: Vec<f32> = samples.iter().flat_map(|s| [*s, *s]).collect();
            let mut callback = self.callback.lock().unwrap();
            callback.as_mut().expect("listening")(&buffer);
        }

        fn is_listening(&self) -> bool {
            self.callback.lock().unwrap().is_some()
        }

        fn started(&self) -> usize {
            self.started.lock().unwrap().len()
        }
    }

    impl InputBackend for FakeInput {
        fn start(&mut self, wanted: u32, callback: InputCallback) -> Result<(), AudioError> {
            if wanted != 8_000 {
                let default = 8_000;
                return Err(AudioError::InputSampleRateNotSupported { wanted, default });
            }
            let mut running = self.running.callback.lock().unwrap();
            assert!(running.is_none(), "the previous one is still listening");
            *running = Some(callback);
            let start = (self.name.clone(), self.buffer_frames);
            self.running.started.lock().unwrap().push(start);
            Ok(())
        }
        fn stop(&mut self) {
            *self.running.callback.lock().unwrap() = None;
        }
        fn device_info(&self) -> InputDeviceInfo {
            InputDeviceInfo {
                name: self.name.clone(),
                channels: 2,
                default_sample_rate: 8_000,
            }
        }
        fn buffer_frames(&self) -> u32 {
            self.buffer_frames
        }
        /// It is never late, so that tests hear at once what it delivers.
        fn reserve(&self) -> u32 {
            0
        }
        fn failure(&self) -> Option<AudioError> {
            let is_lost = self.running.is_lost.load(Ordering::Relaxed);
            is_lost.then_some(AudioError::InputNotFound)
        }
    }

    impl Backends for FakeOutputs {
        fn open(
            &self,
            _: BackendKind,
            output: Option<&str>,
            _: Option<u32>,
        ) -> Result<Box<dyn AudioBackend>, AudioError> {
            let mut outputs = self.outputs.iter();
            let found = outputs.find(|(name, _)| output.is_none_or(|output| output == *name));
            Ok(Box::new(FakeDevice {
                sample_rate: found.ok_or(AudioError::OutputNotFound)?.1,
                running: Arc::clone(&self.running),
            }))
        }

        fn outputs(&self, _: BackendKind) -> Vec<String> {
            let names = self.outputs.iter().map(|(name, _)| (*name).to_owned());
            names.collect()
        }

        fn open_input(
            &self,
            name: &str,
            buffer_frames: u32,
        ) -> Result<Box<dyn InputBackend>, AudioError> {
            if !["Microphone", "Line"].contains(&name) {
                return Err(AudioError::InputNotFound);
            }
            Ok(Box::new(FakeInput {
                name: name.to_owned(),
                buffer_frames,
                running: self.input.clone(),
            }))
        }

        fn inputs(&self) -> Vec<InputDeviceInfo> {
            let info = |name| self.open_input(name, 0).unwrap().device_info();
            ["Microphone", "Line"].map(info).into()
        }
    }

    /// Speakers at 8 kHz, headphones at the same rate, an interface at 16 kHz, and a device that
    /// does not start.
    fn player_with_outputs() -> Fixture {
        player_with_inputs().0
    }

    /// The same, together with the control over its inputs.
    fn player_with_inputs() -> (Fixture, RunningInput) {
        let input = RunningInput::default();
        let mut fixture = player(&[8_000]);
        fixture.player.backends = Box::new(FakeOutputs {
            outputs: &[
                ("Speakers", 8_000),
                ("Headphones", 8_000),
                ("Interface", 16_000),
                ("Broken", 1),
            ],
            running: Arc::clone(&fixture.running),
            input: input.clone(),
        });
        (fixture, input)
    }

    /// Arms a track for the audio input, which can be heard from then on.
    fn monitor(fixture: &mut Fixture, track_id: u64) {
        let player = &mut fixture.player;
        player
            .set_input_source(track_id, InputSource::Audio)
            .unwrap();
        player.arm_track(track_id, true).unwrap();
        // Fades in.
        fixture.settle();
    }

    /// From the callback of the input device to the output, without playback.
    #[test]
    fn the_input_is_heard_through_a_track() {
        let (mut fixture, input) = player_with_inputs();
        let names: Vec<String> = fixture
            .player
            .inputs()
            .into_iter()
            .map(|i| i.name)
            .collect();
        assert_eq!(names, ["Microphone", "Line"]);
        assert!(!fixture.run().input_active);

        fixture.player.select_input(Some("Microphone")).unwrap();
        monitor(&mut fixture, 1);
        input.deliver(&[0.5; 100]);
        let now = fixture.run();
        assert!(now.input_active && !now.playing);
        assert_eq!(now.input_peak, 0.5);
        assert_near(now.levels.get(0)[0], centred(0.5));
        assert_near(now.peak, centred(0.5));
        assert_eq!((now.levels.get(1), now.input_dropped), ([0.0; 2], 0));

        // The level is known without a monitor as well.
        fixture.player.edit_track(1, |track| track.monitor = false);
        fixture.settle();
        input.deliver(&[0.8; 100]);
        let now = fixture.run();
        assert_eq!((now.peak, now.input_peak), (0.0, 0.8));

        // Arming the track again brings it back. Neither disarmed nor with MIDI can it be heard.
        type Change = fn(&mut Player);
        let changes: [(Change, bool); 5] = [
            (|player| player.arm_track(1, true).unwrap(), true),
            (|player| player.arm_track(1, false).unwrap(), false),
            (|player| player.arm_track(1, true).unwrap(), true),
            (
                |player| player.set_input_source(1, InputSource::Midi).unwrap(),
                false,
            ),
            (
                |player| player.set_input_source(1, InputSource::Audio).unwrap(),
                true,
            ),
        ];
        for (change, is_heard) in changes {
            change(&mut fixture.player);
            fixture.settle();
            input.deliver(&[0.8; 100]);
            assert_near(
                fixture.run().peak,
                if is_heard { centred(0.8) } else { 0.0 },
            );
        }

        // Without an input, everything is silent.
        fixture.player.select_input(None).unwrap();
        assert!(!input.is_listening());
        let now = fixture.run();
        assert_eq!((now.input_active, now.input_peak), (false, 0.0));
        assert_eq!(fixture.player.input_status(), None);
    }

    /// The input stays as it is when only the output changes, and otherwise follows it.
    #[test]
    fn the_input_is_only_opened_again_if_it_has_to_be() {
        let (mut fixture, input) = player_with_inputs();
        fixture.player.select_input(Some("Microphone")).unwrap();
        monitor(&mut fixture, 1);
        let started = |expected: &[(&str, u32)]| {
            let started = input.started.lock().unwrap();
            let started: Vec<_> = started
                .iter()
                .map(|(name, size)| (&**name, *size))
                .collect();
            assert_eq!(started, expected);
        };
        started(&[("Microphone", 100)]);
        fixture.player.take_input_change().unwrap();

        // The same queue goes on with another output. What was in it is too old by then.
        input.deliver(&[0.9; 100]);
        fixture.player.set_output(Some("Headphones")).unwrap();
        started(&[("Microphone", 100)]);
        input.deliver(&[0.5; 100]);
        let now = fixture.run();
        assert_eq!((now.input_peak, now.input_underruns), (0.5, 0));
        assert_near(now.peak, centred(0.5));
        assert_eq!(fixture.player.take_input_change(), None);
        // Neither does an output that does not work make a difference.
        fixture.player.set_output(Some("Broken")).unwrap_err();
        started(&[("Microphone", 100)]);
        input.deliver(&[0.25; 100]);
        assert_near(fixture.run().peak, centred(0.25));

        // This one has a sample rate that the input does not support.
        fixture.player.set_output(Some("Interface")).unwrap();
        assert!(!input.is_listening());
        let change = fixture.player.take_input_change().unwrap();
        assert_eq!(change.input, None);
        let problem = change.problem.unwrap();
        assert!(problem.contains("8000 Hz") && problem.contains("16000 Hz"));
        assert!(!fixture.run().input_active);
        // It comes back with an output that fits.
        fixture.player.set_output(None).unwrap();
        started(&[("Microphone", 100); 2]);
        let change = fixture.player.take_input_change().unwrap();
        assert_eq!(
            (change.input.unwrap().buffer_frames, change.problem),
            (100, None)
        );
        input.deliver(&[0.5; 100]);
        assert_near(fixture.run().peak, centred(0.5));
    }

    #[test]
    fn another_input_takes_over_during_playback() {
        let (mut fixture, input) = player_with_inputs();
        fixture.player.select_input(Some("Microphone")).unwrap();
        monitor(&mut fixture, 1);
        fixture.play();
        fixture.run();
        for name in ["Line", "Microphone", "Line"] {
            // Faster than the audio callback can follow.
            fixture.player.select_input(Some(name)).unwrap();
        }
        assert_eq!(input.started(), 4);
        let before = fixture.player.engine().position();
        fixture.settle();
        input.deliver(&[0.5; 100]);
        let now = fixture.run();
        assert_near(now.peak, centred(0.5));
        assert_eq!((now.position, now.playing), (before + 400, true));
        assert_eq!(fixture.player.input_status().unwrap().name, "Line");
        let change = fixture.player.take_input_change().unwrap();
        assert_eq!(change.input.unwrap().name, "Line");
    }

    #[test]
    fn inputs_that_are_not_there_leave_none() {
        let (mut fixture, input) = player_with_inputs();
        fixture.player.select_input(Some("Microphone")).unwrap();
        let error = fixture.player.select_input(Some("Gone")).unwrap_err();
        assert_eq!(error, AudioError::InputNotFound);
        assert!(!input.is_listening());
        let change = fixture.player.take_input_change().unwrap();
        assert_eq!(change.problem, Some(error.to_string()));
        // It is not looked for again.
        fixture.player.set_output(Some("Headphones")).unwrap();
        assert_eq!(fixture.player.take_input_change(), None);

        // Unplugged while in use.
        fixture.player.select_input(Some("Microphone")).unwrap();
        fixture.player.take_input_change().unwrap();
        fixture.player.update();
        assert_eq!(fixture.player.take_input_change(), None);
        input.is_lost.store(true, Ordering::Relaxed);
        fixture.player.update();
        let change = fixture.player.take_input_change().unwrap();
        assert_eq!(
            (change.input, change.problem),
            (None, Some(error.to_string()))
        );
        assert!(!fixture.run().input_active);

        // Without an output, there is no sample rate for it.
        let nothing = Box::new(|_: BackendKind, _: Option<&str>| Err(AudioError::DeviceNotFound));
        let mut player = Player::with_backends(telemetry_channel().0, nothing);
        assert_eq!(
            player.select_input(Some("Microphone")),
            Err(AudioError::DeviceNotFound)
        );
    }

    #[test]
    fn the_latency_is_estimated_or_set_by_the_user() {
        let (mut fixture, _input) = player_with_inputs();
        // 100 frames at 8 kHz for the output, and the same for the input.
        assert_eq!(fixture.player.input_latency(), 100);
        fixture.player.select_input(Some("Microphone")).unwrap();
        assert_eq!(fixture.player.input_latency(), 200);
        fixture.player.set_preferences(Preferences {
            input_latency: LatencyCompensation::Manual(7.5),
            ..Preferences::default()
        });
        assert_eq!(fixture.player.input_latency(), 60);
    }

    /// A driver like those of ASIO: its input belongs to it, and its sample rate can be chosen. Everything that
    /// happens to it is written down.
    #[derive(Clone)]
    struct FakeDriver {
        sample_rate: u32,
        channels: u16,
        /// What is set while nobody has chosen anything.
        rates: &'static [u32],
        /// It says that it supports this rate, but does not.
        rejected: u32,
        /// Why only the output can be opened.
        input_problem: Option<AudioError>,
        history: Arc<Mutex<Vec<String>>>,
        input: Arc<Mutex<Option<InputCallback>>>,
        /// Handed over for the next start.
        next_input: Arc<Mutex<Option<InputCallback>>>,
        running: Running,
        /// The devices of their own, which the driver may want to use as well.
        others: RunningInput,
    }

    impl FakeDriver {
        fn log(&self, text: String) {
            self.history.lock().unwrap().push(text);
        }

        /// What has happened since the last call.
        fn events(&self) -> Vec<String> {
            std::mem::take(&mut self.history.lock().unwrap())
        }

        /// Delivers a buffer. Both channels are the same.
        fn deliver(&self, samples: &[f32]) {
            let buffer: Vec<f32> = samples.iter().flat_map(|s| [*s, *s]).collect();
            self.input.lock().unwrap().as_mut().expect("listening")(&buffer);
        }
    }

    impl AudioBackend for FakeDriver {
        fn start(&mut self, callback: AudioCallback) -> Result<(), AudioError> {
            assert!(!self.others.is_listening(), "the device is still in use");
            assert!(self.running.lock().unwrap().is_none(), "the output is open");
            assert!(self.input.lock().unwrap().is_none(), "the input is open");
            if self.sample_rate == self.rejected {
                self.log(format!("rejects {}", self.sample_rate));
                return Err(AudioError::StreamError("no such clock".into()));
            }
            let input = self.next_input.lock().unwrap().take();
            let input = input.filter(|_| self.channels > 0 && self.input_problem.is_none());
            let both = if input.is_some() { "both" } else { "output" };
            self.log(format!("starts {both} at {}", self.sample_rate));
            *self.input.lock().unwrap() = input;
            *self.running.lock().unwrap() = Some(callback);
            Ok(())
        }
        fn stop(&mut self) -> Result<(), AudioError> {
            *self.input.lock().unwrap() = None;
            if self.running.lock().unwrap().take().is_some() {
                self.log("stops".into());
            }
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
                name: "Driver".into(),
                sample_rate: self.sample_rate,
                channels: 2,
                buffer_size: 100,
                backend_name: "ASIO".into(),
                sample_rates: self.rates.to_vec(),
                driver_inputs: Some(self.channels),
            }
        }
        fn set_input_callback(&mut self, callback: InputCallback) {
            *self.next_input.lock().unwrap() = Some(callback);
        }
        fn input_problem(&self) -> Option<AudioError> {
            self.input_problem.clone()
        }
    }

    /// Those of [`player_with_inputs`], and a driver with the name "Driver".
    struct WithDriver(FakeOutputs, FakeDriver);

    impl Backends for WithDriver {
        fn open(
            &self,
            kind: BackendKind,
            output: Option<&str>,
            sample_rate: Option<u32>,
        ) -> Result<Box<dyn AudioBackend>, AudioError> {
            if output != Some("Driver") {
                return self.0.open(kind, output, sample_rate);
            }
            let mut driver = self.1.clone();
            let wanted = sample_rate.filter(|rate| driver.rates.contains(rate));
            driver.sample_rate = wanted.unwrap_or(driver.sample_rate);
            Ok(Box::new(driver))
        }

        fn outputs(&self, kind: BackendKind) -> Vec<String> {
            self.0.outputs(kind)
        }

        fn open_input(
            &self,
            name: &str,
            buffer_frames: u32,
        ) -> Result<Box<dyn InputBackend>, AudioError> {
            self.0.open_input(name, buffer_frames)
        }

        fn inputs(&self) -> Vec<InputDeviceInfo> {
            self.0.inputs()
        }
    }

    /// Plays through a device with a microphone of its own, next to a driver at 8 kHz. `change` can make
    /// that a worse one.
    fn player_with_driver(
        change: impl FnOnce(&mut FakeDriver),
    ) -> (Fixture, RunningInput, FakeDriver) {
        let (mut fixture, others) = player_with_inputs();
        let mut driver = FakeDriver {
            sample_rate: 8_000,
            channels: 2,
            rates: &[8_000, 16_000, 32_000],
            rejected: 32_000,
            input_problem: None,
            history: Arc::default(),
            input: Arc::default(),
            next_input: Arc::default(),
            running: Arc::clone(&fixture.running),
            others: others.clone(),
        };
        change(&mut driver);
        let devices = FakeOutputs {
            outputs: &[("Speakers", 8_000), ("Interface", 16_000)],
            running: Arc::clone(&fixture.running),
            input: others.clone(),
        };
        fixture.player.backends = Box::new(WithDriver(devices, driver.clone()));
        (fixture, others, driver)
    }

    #[test]
    fn a_driver_brings_its_own_input() {
        let (mut fixture, others, driver) = player_with_driver(|_| {});
        fixture.player.select_input(Some("Microphone")).unwrap();
        monitor(&mut fixture, 1);
        assert!(others.is_listening());
        fixture.player.take_input_change().unwrap();

        // The microphone is closed first, which the driver checks.
        fixture.player.set_output(Some("Driver")).unwrap();
        assert_eq!(driver.events(), ["starts both at 8000"]);
        assert!(!others.is_listening());
        let status = InputStatus {
            name: "Driver".into(),
            channels: 2,
            sample_rate: 8_000,
            buffer_frames: 100,
        };
        let change = fixture.player.take_input_change().unwrap();
        assert_eq!((change.input, change.problem), (Some(status.clone()), None));
        assert_eq!(fixture.player.input_status(), Some(status));
        assert_eq!(fixture.player.input_latency(), 200);

        // Each buffer is heard at once, without one in reserve.
        for level in [0.5, 0.25, 0.75] {
            driver.deliver(&[level; 100]);
            let now = fixture.run();
            assert!(now.input_active);
            assert_eq!((now.input_peak, now.input_underruns), (level, 0));
            assert_near(now.peak, centred(level));
            // The level falls slowly.
            fixture.player.set_output(Some("Driver")).unwrap();
        }

        // Another microphone has to wait until it is possible again.
        driver.events();
        let started = others.started();
        fixture.player.select_input(Some("Line")).unwrap();
        fixture.player.update();
        assert_eq!((others.started(), driver.events().len()), (started, 0));
        assert_eq!(fixture.player.input_status().unwrap().name, "Driver");
        fixture.player.set_output(Some("Speakers")).unwrap();
        assert_eq!(driver.events(), ["stops"]);
        assert!(others.is_listening());
        assert_eq!(fixture.player.input_status().unwrap().name, "Line");
        others.deliver(&[0.5; 100]);
        assert_near(fixture.run().peak, centred(0.5));

        // Nobody has chosen an input, so there is none afterwards.
        fixture.player.select_input(None).unwrap();
        fixture.player.set_output(Some("Driver")).unwrap();
        assert!(fixture.player.input_status().is_some());
        fixture.player.take_input_change().unwrap();
        fixture.player.set_output(Some("Speakers")).unwrap();
        let change = fixture.player.take_input_change().unwrap();
        assert_eq!((change.input, change.problem), (None, None));
        assert!(!fixture.run().input_active);
    }

    #[test]
    fn another_sample_rate_opens_input_and_output_together() {
        let (mut fixture, _, driver) = player_with_driver(|_| {});
        fixture.player.set_output(Some("Driver")).unwrap();
        fixture.install(OnTrack(2), 8_000);
        monitor(&mut fixture, 1);
        fixture.play();
        fixture.run();
        let position = fixture.player.engine().position();
        driver.events();

        fixture.player.set_sample_rate(16_000).unwrap();
        assert_eq!(driver.events(), ["stops", "starts both at 16000"]);
        let status = fixture.player.input_status().unwrap();
        assert_eq!((status.sample_rate, status.buffer_frames), (16_000, 100));
        let change = fixture.player.take_input_change().unwrap();
        assert_eq!((change.input, change.problem), (Some(status), None));
        driver.deliver(&[0.5; 100]);
        let now = fixture.run();
        // The music and the input go on.
        assert_eq!((now.sample_rate, now.playing), (16_000, true));
        assert_eq!(now.position, position * 2 + 100);
        assert_near(now.levels.get(0)[0], centred(0.5));
        let plugin = &fixture.player.plugins[&OnTrack(2).into()];
        assert_eq!(plugin.slot.sample_rate(), 16_000);

        // And back. The same one again is no reason to stop.
        fixture.player.set_sample_rate(8_000).unwrap();
        assert_eq!(driver.events(), ["stops", "starts both at 8000"]);
        fixture.player.set_sample_rate(8_000).unwrap();
        assert!(driver.events().is_empty());
        // It is used again, whatever the driver is set to.
        fixture.player.set_sample_rate(16_000).unwrap();
        fixture.player.set_output(Some("Speakers")).unwrap();
        fixture.player.set_output(Some("Driver")).unwrap();
        assert_eq!(driver.events().last().unwrap(), "starts both at 16000");
    }

    #[test]
    fn a_rejected_sample_rate_leaves_everything_as_it_was() {
        let (mut fixture, _, driver) = player_with_driver(|_| {});
        fixture.player.set_output(Some("Driver")).unwrap();
        fixture.player.set_sample_rate(16_000).unwrap();
        monitor(&mut fixture, 1);
        fixture.play();
        fixture.run();
        let position = fixture.player.engine().position();
        driver.events();
        let mut error = |rate| fixture.player.set_sample_rate(rate).unwrap_err();
        let message = error(32_000).to_string();
        for part in ["stays at 16000 Hz", "32000 Hz", "no such clock"] {
            assert!(message.contains(part), "{message}");
        }
        let expected = ["stops", "rejects 32000", "starts both at 16000"];
        assert_eq!(driver.events(), expected);
        // One that is not on the list does not even stop the music.
        assert!(error(44_100).to_string().contains("does not support 44100"));
        assert!(driver.events().is_empty());

        assert_eq!(fixture.player.input_status().unwrap().sample_rate, 16_000);
        driver.deliver(&[0.5; 100]);
        let now = fixture.run();
        assert_eq!((now.sample_rate, now.playing), (16_000, true));
        assert_eq!(now.position, position + 100);
        assert_near(now.peak, centred(0.5));
        // Neither is it tried again later.
        fixture.player.set_output(Some("Driver")).unwrap();
        assert_eq!(driver.events(), ["stops", "starts both at 16000"]);
    }

    /// There is no resampling.
    #[test]
    fn clips_decide_about_the_sample_rate() {
        let (mut fixture, _, driver) = player_with_driver(|_| {});
        fixture.player.prefer_sample_rate(Some(16_000));
        fixture.player.set_output(Some("Driver")).unwrap();
        assert_eq!(driver.events(), ["starts both at 16000"]);
        fixture.player.set_output(Some("Speakers")).unwrap();
        fixture.add_clip(1, 0.5, 8_000);
        driver.events();
        // The preferred one would be of no use.
        fixture.player.set_output(Some("Driver")).unwrap();
        assert_eq!(driver.events(), ["starts both at 8000"]);
        let error = fixture.player.set_sample_rate(16_000).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("a.wav has 8000 Hz"), "{message}");
        assert!(driver.events().is_empty());
        fixture.play();
        assert!(fixture.run().peak > 0.0);
    }

    #[test]
    fn a_driver_plays_without_an_input() {
        // It has none.
        let (mut fixture, others, driver) = player_with_driver(|driver| driver.channels = 0);
        fixture.player.select_input(Some("Microphone")).unwrap();
        fixture.player.set_output(Some("Driver")).unwrap();
        assert_eq!(driver.events(), ["starts output at 8000"]);
        assert!(!others.is_listening());
        // That is no problem, and no reason to look for another device.
        let change = fixture.player.take_input_change().unwrap();
        assert_eq!((change.input, change.problem), (None, None));
        assert!(!fixture.run().input_active);
        assert_eq!(fixture.player.input_latency(), 100);
        fixture.player.set_sample_rate(16_000).unwrap();
        assert_eq!(driver.events(), ["stops", "starts output at 16000"]);

        // It has one that cannot be opened.
        let problem = AudioError::InputError("in use".into());
        let (mut fixture, _, driver) =
            player_with_driver(|driver| driver.input_problem = Some(problem.clone()));
        fixture.player.set_output(Some("Driver")).unwrap();
        assert_eq!(driver.events(), ["starts output at 8000"]);
        let change = fixture.player.take_input_change().unwrap();
        assert_eq!(
            (change.input, change.problem),
            (None, Some(problem.to_string()))
        );
        fixture.play();
        assert!(fixture.run().playing);
    }

    #[test]
    fn other_outputs_do_not_leave_the_choice_of_the_sample_rate() {
        let (mut fixture, others) = player_with_inputs();
        fixture.player.select_input(Some("Microphone")).unwrap();
        fixture.player.prefer_sample_rate(Some(16_000));
        fixture.player.set_output(Some("Headphones")).unwrap();
        for rate in [8_000, 16_000] {
            let error = fixture.player.set_sample_rate(rate).unwrap_err();
            assert!(matches!(error, AudioError::SampleRateNotChanged { .. }));
        }
        assert_eq!(fixture.run().sample_rate, 8_000);
        assert!(others.is_listening() && others.started() == 1);
        let mut player = Player::new(telemetry_channel().0);
        assert_eq!(
            player.set_sample_rate(8_000),
            Err(AudioError::DeviceNotFound)
        );
    }

    /// None of this is worth interrupting a note of a clip for, or loading a plugin again.
    #[test]
    fn the_input_of_a_track_can_change_while_it_plays() {
        let (mut fixture, _input) = player_with_inputs();
        fixture.add_synth(1, true);
        fixture.install(OnTrack(1), 8_000);
        fixture.edit(EditCommand::AddMidiClip {
            track_id: 1,
            start_beat: 0.0,
            length_beats: 8.0,
            name: "Notes".into(),
        });
        fixture.edit(EditCommand::AddNote {
            clip_id: 1,
            note: MidiNote {
                pitch: 60,
                velocity: 100,
                start_beat: 0.0,
                length_beats: 8.0,
                channel: 0,
            },
        });
        fixture.settle();
        fixture.play();
        fixture.settle();
        let plugin = fixture.player.plugins[&OnTrack(1).into()].instance;
        for (source, armed, monitor) in [
            (InputSource::Audio, true, true),
            (InputSource::Audio, true, false),
            (InputSource::Midi, true, true),
            (InputSource::None, false, true),
            (InputSource::Midi, false, false),
        ] {
            fixture.player.set_input_source(1, source).unwrap();
            fixture.player.arm_track(1, armed).unwrap();
            fixture
                .player
                .edit_track(1, |track| track.monitor = monitor);
            for _ in 0..20 {
                fixture.settle();
            }
            // It would have faded out by now.
            assert!(fixture.run().peak > 0.05, "{source:?} {armed} {monitor}");
        }
        assert_eq!(fixture.player.plugins[&OnTrack(1).into()].instance, plugin);
        assert!(fixture.player.engine().position() < 8 * 4_000);
        // The history only has the clip and its note.
        assert_eq!(fixture.player.undo(), Ok(()));
        assert_eq!(fixture.player.undo(), Ok(()));
        assert_eq!(fixture.player.history(), (false, true));
    }

    /// Another source ends the notes, like disarming the track.
    #[test]
    fn notes_end_when_a_track_does_not_listen_to_midi_any_more() {
        let mut fixture = player(&[8_000]);
        fixture
            .player
            .set_input_source(2, InputSource::Midi)
            .unwrap();
        fixture.player.arm_track(2, true).unwrap();
        fixture.settle();
        fixture.player.start_recording().unwrap();
        fixture.run_to(1.0);
        fixture.inject(&[on(60, 100)]);
        fixture.run_to(2.0);
        fixture
            .player
            .set_input_source(2, InputSource::Audio)
            .unwrap();
        fixture.run_to(3.0);
        fixture.send(RtCommand::Stop);
        assert_eq!(fixture.recorded().2, [(60, 100, 1.0, 1.0)]);
        assert_eq!(fixture.player.arrangement().midi_clips[0].track_id, 2);
        assert!(fixture.player.arrangement().clips.is_empty());
    }

    #[test]
    fn choosing_an_output_goes_on_at_the_same_time() {
        let mut fixture = player_with_outputs();
        assert_eq!(fixture.player.outputs().len(), 4);
        assert_eq!(fixture.player.output(), None);
        fixture.play();
        fixture.run();
        fixture.player.set_output(Some("Interface")).unwrap();
        assert_eq!(fixture.player.output(), Some("Interface"));
        let now = fixture.run();
        // Twice as many samples for the same time.
        assert_eq!((now.position, now.playing), (300, true));
        assert_eq!(now.sample_rate, 16_000);
        fixture.player.set_output(None).unwrap();
        assert_eq!(fixture.player.output(), None);
        assert_eq!(fixture.run().sample_rate, 8_000);

        // The device is gone, and comes back.
        *fixture.running.lock().unwrap() = None;
        fixture.player.set_output(None).unwrap();
        assert!(fixture.run().playing);
    }

    #[test]
    fn outputs_that_do_not_work_leave_the_old_one_playing() {
        let mut fixture = player_with_outputs();
        fixture.player.set_output(Some("Headphones")).unwrap();
        fixture.play();
        fixture.run();
        let error = fixture.player.set_output(Some("Broken")).unwrap_err();
        assert_eq!(error, AudioError::StreamError("busy".into()));

        fixture.add_clip(1, 0.5, 8_000);
        let mut choose = |name| fixture.player.set_output(Some(name)).unwrap_err();
        // There is no resampling, so the clip has to fit.
        assert!(matches!(
            choose("Interface"),
            AudioError::SampleRateMismatch(_)
        ));
        assert_eq!(choose("Gone"), AudioError::OutputNotFound);
        assert_eq!(fixture.player.output(), Some("Headphones"));
        let now = fixture.run();
        assert!(now.playing && now.peak > 0.0);
        assert_eq!((now.position, now.sample_rate), (200, 8_000));
    }

    #[cfg(all(windows, feature = "asio"))]
    #[test]
    fn an_asio_driver_that_cannot_be_changed_says_what_to_do() {
        let mut fixture = player_with_outputs();
        fixture.player.set_backend(BackendKind::Asio).unwrap();
        for name in ["Gone", "Broken"] {
            let error = fixture.player.set_output(Some(name)).unwrap_err();
            assert!(matches!(error, AudioError::DriverNotChanged(_)));
            assert!(error.to_string().contains("ASIO control panel"));
        }
        assert_eq!(fixture.player.backend(), Some(BackendKind::Asio));
        assert_eq!(fixture.run().sample_rate, 8_000);
    }

    #[test]
    fn a_missing_output_leads_to_the_default_one() {
        let mut fixture = player_with_outputs();
        let mut passed_over = Vec::new();
        let backend = Some(BackendKind::Wasapi);
        fixture
            .player
            .open(backend, Some("Gone"), |name, error| {
                passed_over.push((name.to_owned(), error.clone()));
            })
            .unwrap();
        assert_eq!(passed_over, [("Gone".into(), AudioError::OutputNotFound)]);
        assert_eq!(fixture.player.output(), None);
        assert_eq!(fixture.run().sample_rate, 8_000);
        // Nothing to say if it is there.
        fixture
            .player
            .open(backend, Some("Interface"), |name, _| panic!("{name}"))
            .unwrap();
        assert_eq!(fixture.player.output(), Some("Interface"));
    }

    #[test]
    fn another_output_gets_the_same_buffer_size() {
        struct Sized(u32, Arc<Mutex<Vec<u32>>>);
        impl AudioBackend for Sized {
            fn start(&mut self, _: AudioCallback) -> Result<(), AudioError> {
                Ok(())
            }
            fn stop(&mut self) -> Result<(), AudioError> {
                Ok(())
            }
            fn set_buffer_size(&mut self, frames: u32) -> Result<(), AudioError> {
                self.1.lock().unwrap().push(frames);
                // As if it only supported its own.
                Err(AudioError::BufferSizeNotSupported { frames })
            }
            fn reported_latency(&self) -> Duration {
                Duration::ZERO
            }
            fn device_info(&self) -> DeviceInfo {
                DeviceInfo {
                    name: "sized".into(),
                    sample_rate: 8_000,
                    channels: 2,
                    buffer_size: self.0,
                    backend_name: "test".into(),
                    ..DeviceInfo::default()
                }
            }
        }
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&asked);
        let open = move |_: BackendKind, output: Option<&str>| {
            let frames = if output.is_some() { 480 } else { 256 };
            Ok(Box::new(Sized(frames, Arc::clone(&log))) as Box<dyn AudioBackend>)
        };
        let mut player = Player::with_backends(telemetry_channel().0, Box::new(open));
        player.open(None, None, |_, _| {}).unwrap();
        assert!(asked.lock().unwrap().is_empty());
        player.set_output(Some("Other")).unwrap();
        assert_eq!(*asked.lock().unwrap(), [256]);
        assert_eq!(player.engine().device_info().buffer_size, 480);
    }

    #[test]
    fn the_preferred_backend_is_tried_first() {
        for preferred in BackendKind::ALL {
            let tried = Arc::new(Mutex::new(Vec::new()));
            let log = Arc::clone(&tried);
            let open = move |backend: BackendKind, _: Option<&str>| {
                log.lock().unwrap().push(backend);
                Err(AudioError::DeviceNotFound)
            };
            let mut player = Player::with_backends(telemetry_channel().0, Box::new(open));
            assert!(player.open(Some(*preferred), None, |_, _| {}).is_err());
            let tried = tried.lock().unwrap();
            assert_eq!(tried[0], *preferred);
            assert_eq!(tried.len(), BackendKind::ALL.len());
        }
    }

    #[test]
    fn without_a_device_there_is_still_an_arrangement() {
        let (writer, mut reader) = telemetry_channel();
        let mut player = Player::with_backends(
            writer,
            Box::new(|_: BackendKind, _: Option<&str>| Err(AudioError::DeviceNotFound)),
        );
        assert_eq!(
            player.open(None, None, |_, _| {}),
            Err(AudioError::DeviceNotFound)
        );
        assert!(player.engine_mut().send(RtCommand::Play).is_err());
        assert!(!reader.read().playing);
        player.add_track().unwrap();
        let added = player.add_clip(1, "a.wav".into(), vec![0.5; 10], 44_100, 0.0);
        assert!(added.is_ok());
        assert_eq!(player.arrangement().tracks.len(), 5);
    }
}
