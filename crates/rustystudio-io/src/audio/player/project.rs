//! Saves and opens projects.
//!
//! All of this happens on the control thread, one thing after the other. So nothing can be saved
//! while a project is being opened, and the other way round. In the meantime, the audio thread
//! plays on, and only ever gets a snapshot, as after any other change.
//!
//! # Saving
//!
//! Playback goes on. Only the plugins have to stop for a moment, one after the other, while they
//! save their state, see [`PluginSlot::suspend`](rustystudio_core::plugin::PluginSlot::suspend).
//! Saving by hand and autosaving are the same in this respect.
//!
//! # Opening
//!
//! The file is read first. If that fails, nothing has changed. Then playback stops, the audio
//! thread gets an empty arrangement and gives all plugins back, and these are closed. After that,
//! audio files and plugins are loaded, and one snapshot with all of them ends the silence.
//!
//! What cannot be found does not get in the way of the rest: clips stay as they are but
//! [silent](rustystudio_core::arrangement::Clip::missing), and so do samplers without their
//! [sample](rustystudio_core::instrument::Sample). Plugins are left out. There is a warning about each
//! of them.
//!
//! # Changes
//!
//! Everything that would be lost without saving counts as a change, and undoing it again is one as
//! well: the project is only unchanged right after it was saved or opened. Finding out whether it
//! really is the same as the file again would take a comparison with all of it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use rustystudio_core::arrangement::{Arrangement, peaks};
use rustystudio_core::automation::AutomationTarget;
use rustystudio_core::instrument::{SampleAudio, plugin_param_id};
use rustystudio_core::message::{Preferences, ProjectStatus, RtCommand};
use rustystudio_core::mixer::{MAX_BLOCK_FRAMES, PluginPlace, StripId};
use rustystudio_core::plugin::{ParamInfo, PluginDescriptor, PluginError, PluginState};
use rustystudio_core::project::{Project, ProjectError, SavedPluginState};
use rustystudio_core::recovery::{Recoverable, Recovery, RecoveryEntry};

use super::{AudioError, INITIAL_TRACKS, LoadedPlugin, Player};
use crate::audio::{load_sample, load_wav};

/// How long to wait for the audio thread, in addition to a few buffers. It only takes that long if
/// the device has stopped working.
const AUDIO_TIMEOUT: Duration = Duration::from_millis(250);
const BUFFERS_TO_WAIT: u32 = 8;

/// The rate at which plugins are loaded without a device. Opening one restarts them.
const DEFAULT_SAMPLE_RATE: u32 = 48_000;

/// What there is to know about a project apart from its contents.
#[derive(Default)]
pub(super) struct OpenProject {
    status: ProjectStatus,
    /// When the first change was made that is not in the autosaved copy either.
    pub changed_since: Option<Instant>,
    /// Whether there is an autosaved copy of this project.
    has_copy: bool,
    recovery: Option<Recovery>,
    pub preferences: Preferences,
    /// How often the audio thread did not react in time. Unlike the time itself, this does not depend
    /// on how busy the computer is.
    #[cfg(test)]
    pub waits_in_vain: u32,
}

impl OpenProject {
    /// Takes note of a change that would be lost without saving.
    pub fn touch(&mut self) {
        self.status.dirty = true;
        self.changed_since.get_or_insert_with(Instant::now);
    }

    fn clean(&mut self) {
        self.status.dirty = false;
        self.changed_since = None;
    }

    /// Deletes the autosaved copy, if there is one, because the project has been saved, or because
    /// the user does not want to save it.
    fn forget_copy(&mut self) {
        if std::mem::take(&mut self.has_copy)
            && let Some(recovery) = &self.recovery
        {
            // If this fails, the user is asked about it the next time.
            let _ = recovery.remove(self.status.path.as_deref());
        }
    }
}

/// The arrangement that the program starts with.
pub(super) fn initial_arrangement(preferences: &Preferences) -> Arrangement {
    let mut arrangement = Arrangement {
        snap: preferences.snap,
        ..Arrangement::default()
    };
    for track_id in 1..=INITIAL_TRACKS {
        arrangement.add_track(track_id);
    }
    // Several loud tracks should not clip unless the user wants them to.
    arrangement.master.limiter = true;
    arrangement
}

impl Player {
    pub fn project_status(&self) -> &ProjectStatus {
        &self.project.status
    }

    /// Where autosaved copies go. Without this, there are none.
    pub fn set_recovery(&mut self, recovery: Recovery) {
        self.project.recovery = Some(recovery);
    }

    /// `snap` only matters for the next new project.
    pub fn set_preferences(&mut self, preferences: Preferences) {
        self.project.preferences = preferences;
    }

    /// Forgets that there have been changes, for what the program itself does at the start.
    pub fn set_unchanged(&mut self) {
        self.project.clean();
    }

    /// Replaces everything by a few empty tracks. Whether the user wants to lose what has not been
    /// saved has to be clear by now, for this and everything below that opens something.
    pub fn new_project(&mut self) {
        let arrangement = initial_arrangement(&self.project.preferences);
        self.replace(Project::new(arrangement), None);
    }

    /// Opens a project file. Returns warnings about everything that is not as it was when the
    /// project was saved. If the file cannot be read, nothing changes.
    pub fn open_project(&mut self, path: &Path) -> Result<Vec<String>, AudioError> {
        let project = Project::load(path)?;
        Ok(self.replace(project, Some(path.to_owned())))
    }

    /// Opens an autosaved copy as the project that it is a copy of, with unsaved changes. The copy
    /// stays until the project is saved.
    pub fn recover_project(&mut self, entry: &RecoveryEntry) -> Result<Vec<String>, AudioError> {
        let Some(recovery) = &self.project.recovery else {
            return Ok(Vec::new());
        };
        let project = Project::load(&recovery.file(entry))?;
        let warnings = self.replace(project, entry.project_path.clone());
        self.project.status.dirty = true;
        self.project.has_copy = true;
        Ok(warnings)
    }

    /// Finds what can be recovered, see [`Recovery::scan`].
    pub fn find_recoverable(&self) -> Result<Vec<Recoverable>, AudioError> {
        match &self.project.recovery {
            Some(recovery) => Ok(recovery.scan()?),
            None => Ok(Vec::new()),
        }
    }

    /// Deletes an autosaved copy that the user does not want.
    pub fn discard_recoverable(&self, entry: &RecoveryEntry) -> Result<(), AudioError> {
        if let Some(recovery) = &self.project.recovery {
            let result = recovery.remove(entry.project_path.as_deref());
            result.map_err(|error| ProjectError::Io(error.to_string()))?;
        }
        Ok(())
    }

    /// Saves the project to a file, which is the one of the project from now on.
    pub fn save_project(&mut self, path: &Path) -> Result<(), AudioError> {
        // Automation that is being written is a part of it as far as it has got.
        self.update_writing();
        self.finish_passes();
        let project = self.capture();
        project.save(path)?;
        self.project.forget_copy();
        // There may be one of another project that was at the same place.
        if let Some(recovery) = &self.project.recovery {
            let _ = recovery.remove(Some(path));
        }
        self.project.status.path = Some(path.to_owned());
        self.project.clean();
        Ok(())
    }

    /// Deletes the autosaved copy. To be called before the program ends, if the user wants it to:
    /// if there still are unsaved changes, they are not needed any more.
    pub fn close_project(&mut self) {
        self.project.forget_copy();
        self.project.clean();
    }

    /// Saves a copy if it is time for that. The time begins with the first change after the last
    /// copy, so nothing happens as long as there are no changes. To be called regularly.
    ///
    /// A recording is not interrupted, neither by the work nor by plugins that are silent for a moment, and
    /// automation that is being written is not divided into several steps. The copy is made afterwards.
    pub fn autosave_if_due(&mut self) -> Result<(), AudioError> {
        if self.is_recording() || self.is_writing() {
            return Ok(());
        }
        let project = &mut self.project;
        let (Some(interval), Some(since)) = (
            project.preferences.autosave_interval(),
            project.changed_since,
        ) else {
            return Ok(());
        };
        if since.elapsed() < interval || project.recovery.is_none() {
            return Ok(());
        }
        let copy = self.capture();
        let OpenProject {
            status, recovery, ..
        } = &self.project;
        let result = match recovery {
            Some(recovery) => recovery.autosave(&copy, status.path.as_deref()),
            None => Ok(()),
        };
        // After an error, it takes just as long until the next attempt.
        self.project.changed_since = result.is_err().then(Instant::now);
        self.project.has_copy |= result.is_ok();
        Ok(result?)
    }

    /// Everything that is saved.
    fn capture(&mut self) -> Project {
        // Whatever the user has changed in the window of a plugin until now is part of it.
        self.collect_plugin_edits();
        let mut project = Project::new(self.arrangement.clone());
        project.midi_input = self.midi.open_port().map(str::to_owned);
        project.plugin_states = self.capture_plugins();
        project
    }

    /// The states of all plugins. The audio thread leaves each of them alone while it saves, and
    /// is not waited for again if it does not react.
    fn capture_plugins(&mut self) -> Vec<SavedPluginState> {
        // Otherwise they are neither here nor in use.
        if self.is_restarting() {
            self.wait_for_audio(|player| {
                player.sync();
                !player.is_restarting()
            });
        }
        let places: Vec<PluginPlace> = self.plugins.keys().copied().collect();
        let mut is_responding = true;
        let mut states = Vec::new();
        for place in places {
            // The audio thread can only have the plugin while a stream is open.
            let is_in_use = self.engine.is_open()
                && self
                    .plugins
                    .get(&place)
                    .is_some_and(|plugin| plugin.processor.is_none());
            if is_in_use && is_responding {
                if let Some(plugin) = self.plugins.get(&place) {
                    plugin.slot.suspend();
                }
                is_responding = self.wait_for_audio(|player| {
                    let plugin = player.plugins.get(&place);
                    plugin.is_none_or(|plugin| plugin.slot.is_suspended())
                });
            }
            let automated = self.automated_places(place);
            if let Some(plugin) = self.plugins.get_mut(&place) {
                let state = plugin.slot.save_state(!is_in_use || is_responding);
                plugin.slot.resume();
                let saved = SavedPluginState::new(place, &state);
                states.push(saved.with_param_ids(&plugin.slot.params(), &automated));
            }
        }
        states
    }

    /// The places of the parameters that lanes refer to, if a plugin is the instrument of a track. The
    /// lanes of effects have their IDs.
    fn automated_places(&self, place: PluginPlace) -> Vec<usize> {
        let Some(instrument) = place.instrument_of() else {
            return Vec::new();
        };
        let lanes = self.arrangement.automation.iter();
        let params = lanes.filter_map(|lane| lane.target.instrument_plugin_param());
        params
            .filter(|(track_id, _)| *track_id == instrument)
            .map(|(_, place)| place)
            .collect()
    }

    /// Waits until the audio thread has done something. Returns whether it has.
    fn wait_for_audio(&mut self, mut is_done: impl FnMut(&mut Self) -> bool) -> bool {
        let buffers = self.engine.reported_latency() * BUFFERS_TO_WAIT;
        let end = Instant::now() + AUDIO_TIMEOUT + buffers;
        loop {
            if is_done(self) {
                return true;
            }
            if !self.engine.is_open() || Instant::now() >= end {
                #[cfg(test)]
                {
                    self.project.waits_in_vain += 1;
                }
                return false;
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Lets another project take the place of the current one, and returns warnings.
    fn replace(&mut self, project: Project, path: Option<PathBuf>) -> Vec<String> {
        self.project.forget_copy();
        self.close_everything();
        let mut warnings = Vec::new();
        self.arrangement = project.arrangement.clone();
        self.load_audio(&mut warnings);
        self.load_samples(&mut warnings);
        self.load_plugins(&project, &mut warnings);
        self.restore_midi_input(project.midi_input.as_deref(), &mut warnings);

        let tracks = self.arrangement.tracks.iter();
        self.next_track_id = tracks.map(|track| track.id + 1).max().unwrap_or(1);
        let buses = self.arrangement.buses.iter();
        self.next_bus_id = buses.map(|bus| bus.id + 1).max().unwrap_or(1);
        self.changed();
        self.project.status.path = path;
        self.project.clean();
        warnings
    }

    /// Stops playback and shuts down all plugins. Afterwards, the arrangement is empty.
    fn close_everything(&mut self) {
        // Only fails if the audio thread does not respond, and then it is silent anyway.
        let _ = self.engine.send(RtCommand::Stop);
        // The loop of this project does not matter to the next one.
        let _ = self.engine.send(RtCommand::Seek(0));
        self.touch = None;
        self.writing.reset();
        self.history.clear();
        self.arrangement = Arrangement::default();
        let plugins = std::mem::take(&mut self.plugins).into_values();
        let parked = std::mem::take(&mut self.parked).into_values();
        for mut plugin in plugins.chain(parked) {
            plugin.slot.close_editor();
            self.close_plugin(plugin);
        }
        self.leaving.clear();
        self.put_away.clear();
        self.next_slots.clear();
        self.changed_plugins.clear();
        self.changed_params.clear();
        self.manual_params.clear();
        self.changed();
        // If the audio thread takes longer, the plugins are closed later.
        self.wait_for_audio(|player| {
            player.sync();
            !player.snapshot_outdated
                && player.closing.is_empty()
                && player.engine.is_ready_for_snapshot()
        });
        // A recording that has ended just now belongs to the arrangement that is gone.
        while self.engine.take_recorded().is_some() {}
        self.take = None;
        // Its file stays, in case that somebody misses it.
        self.end_capture();
        self.drop_unused_audio();
    }

    /// Loads the files of all clips. Clips that cannot be played are marked as such.
    fn load_audio(&mut self, warnings: &mut Vec<String>) {
        let device_rate = self.backend.map(|_| self.engine.device_info().sample_rate);
        // Every file is only loaded once. The result is the audio's new ID with its peaks and
        // length, or an error.
        let mut files: HashMap<PathBuf, Result<Source, String>> = HashMap::new();
        for clip in &mut self.arrangement.clips {
            let source = files.entry(clip.source_path.clone()).or_insert_with(|| {
                let id = self.next_source_id;
                self.next_source_id += 1;
                let wav = load_wav(&clip.source_path).map_err(|error| error.to_string())?;
                let source = Source {
                    id,
                    length: wav.samples.len(),
                    sample_rate: wav.sample_rate,
                    peak: Arc::new(peaks(&wav.samples)),
                };
                if device_rate.is_none_or(|rate| rate == wav.sample_rate) {
                    self.users.insert(id, Arc::downgrade(&source.peak));
                    self.samples.insert(id, Arc::new(wav.samples));
                }
                Ok(source)
            });
            let problem = match source {
                Err(error) => Some(error.clone()),
                Ok(source) if source.sample_rate != clip.sample_rate => {
                    Some("the file has another sample rate than before".into())
                }
                Ok(source) if source.length <= clip.offset_samples => {
                    Some("the file has become too short".into())
                }
                Ok(source) => {
                    clip.source_id = source.id;
                    clip.source_samples = source.length;
                    clip.peak = Arc::clone(&source.peak);
                    let device_rate = device_rate.unwrap_or(clip.sample_rate);
                    (device_rate != clip.sample_rate).then(|| {
                        format!(
                            "it has {} Hz, but the device runs at {device_rate} Hz, and there is \
                             no resampling yet. Choose a device that fits and open the project again",
                            clip.sample_rate
                        )
                    })
                }
            };
            if let Some(problem) = problem {
                clip.missing = true;
                clip.peak = Arc::default();
                warnings.push(format!("The clip {} is silent: {problem}", clip.name()));
            }
        }
    }

    /// Loads the samples of all samplers. The others stay silent. Any sample rate will do, unlike with
    /// clips.
    fn load_samples(&mut self, warnings: &mut Vec<String>) {
        let mut files: HashMap<PathBuf, Result<Arc<SampleAudio>, String>> = HashMap::new();
        for track in &mut self.arrangement.tracks {
            let Some(sample) = &mut track.sampler.sample else {
                continue;
            };
            let audio = files.entry(sample.path.clone()).or_insert_with(|| {
                let audio = load_sample(&sample.path).map_err(|error| error.to_string())?;
                Ok(Arc::new(audio))
            });
            match audio {
                Ok(audio) => sample.audio = Some(Arc::clone(audio)),
                Err(error) => warnings.push(format!(
                    "The sampler on {} is silent, because its sample is missing: {error}",
                    track.name
                )),
            }
        }
    }

    /// Loads the plugins of the arrangement and restores their states. Removes those that are not
    /// there any more.
    fn load_plugins(&mut self, project: &Project, warnings: &mut Vec<String>) {
        let places: Vec<PluginPlace> = self.arrangement.plugin_places().collect();
        for place in places {
            let Some(wanted) = self.arrangement.plugin_at(place).cloned() else {
                continue;
            };
            let on = self.arrangement.strip_name(place.strip).unwrap_or_default();
            let about = format!("{} on {on}", wanted.name);
            let saved = project.plugin_state(place);
            match self.load_with_state(place, &wanted, saved, &about, warnings) {
                Ok(mut plugin) => {
                    let descriptor = plugin.slot.descriptor().clone();
                    self.arrangement.update_plugin(place, descriptor);
                    if let Some(track_id) = place.instrument_of() {
                        let params = plugin.slot.params();
                        self.find_automated(track_id, saved, &params, &about, warnings);
                    }
                    self.plugins.insert(place, plugin);
                }
                Err(error) => {
                    warnings.push(format!(
                        "{about} is missing: {error}. The project has been opened without it. If \
                         you save it like this, the settings of the plugin are lost"
                    ));
                    self.clear_place(place);
                }
            }
        }
    }

    /// Lets the lanes of an instrument refer to the places where its parameters are now. Another
    /// version of the plugin may have them in another order.
    fn find_automated(
        &mut self,
        track_id: u64,
        saved: Option<&SavedPluginState>,
        params: &[ParamInfo],
        about: &str,
        warnings: &mut Vec<String>,
    ) {
        let Some(saved) = saved else {
            return;
        };
        let (mut lost, mut guessed) = (0, 0);
        for place in self.automated_places(StripId::Instrument(track_id).into()) {
            match saved.find_place(place, params) {
                Some((_, true)) => {}
                Some((_, false)) => guessed += 1,
                None => lost += 1,
            }
        }
        self.arrangement.change_automation_targets(|target| {
            match target.instrument_plugin_param() {
                Some((track, place)) if track == track_id => {
                    let (place, _) = saved.find_place(place, params)?;
                    let param_id = plugin_param_id(place)?;
                    Some(AutomationTarget::InstrumentParam { track_id, param_id })
                }
                _ => Some(target),
            }
        });
        if guessed > 0 {
            warnings.push(format!(
                "{about} has changed. Please check its automation, which may be about other parameters \
                 now"
            ));
        }
        if lost > 0 {
            warnings.push(format!(
                "{about} does not have all parameters any more that were automated. Their automation \
                 is gone"
            ));
        }
    }

    /// Loads a plugin for the [place](Arrangement::plugin_identity) that it has in the arrangement.
    pub(super) fn load_with_state(
        &mut self,
        identity: PluginPlace,
        wanted: &PluginDescriptor,
        saved: Option<&SavedPluginState>,
        about: &str,
        warnings: &mut Vec<String>,
    ) -> Result<LoadedPlugin, AudioError> {
        let sample_rate = match self.backend {
            Some(_) => self.engine.device_info().sample_rate,
            None => DEFAULT_SAMPLE_RATE,
        };
        // Finds the plugin by its ID.
        let (mut slot, mut processor) = (self.load_plugin)(wanted, sample_rate, MAX_BLOCK_FRAMES)?;
        if slot.descriptor().is_instrument != wanted.is_instrument {
            let is_instrument = slot.descriptor().is_instrument;
            slot.close(processor);
            return Err(PluginError::WrongKind { is_instrument }.into());
        }
        let found = &slot.descriptor().name;
        if *found != wanted.name {
            warnings.push(format!("{about} is called {found} now"));
        }
        let params = slot.params();
        let state: Option<PluginState> = saved.and_then(|saved| saved.to_state(&params));
        match state {
            Some(state) => {
                let (restarted, result) = slot.restore_state(processor, &state)?;
                processor = restarted;
                if let Err(error) = result {
                    warnings.push(format!("{about} may sound different: {error}"));
                }
            }
            None => warnings.push(format!(
                "{about} has its default settings, because the project has no valid ones"
            )),
        }
        self.next_instance += 1;
        let instance = self.next_instance - 1;
        Ok(LoadedPlugin::new(identity, instance, slot, processor))
    }

    /// Opens the MIDI input that was open when the project was saved. If there was none, the one
    /// that is open now stays open: that one is a choice of the user, too.
    fn restore_midi_input(&mut self, port: Option<&str>, warnings: &mut Vec<String>) {
        if let Some(port) = port
            && let Err(error) = self.select_midi_input(Some(port))
        {
            warnings.push(format!("No MIDI input is in use: {error}"));
        }
    }
}

/// An audio file of a project.
struct Source {
    id: u64,
    length: usize,
    sample_rate: u32,
    peak: Arc<Vec<(f32, f32)>>,
}
