//! The control thread: owns the engine and carries out the UI's commands.

use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rustystudio_core::error::RustyStudioError;
use rustystudio_core::input::InputStatus;
use rustystudio_core::message::{
    AudioCommand, AudioEvent, BackendKind, CommandReceiver, EventSender, Preferences,
    ProjectStatus, TelemetryWriter,
};
use rustystudio_core::mixer::{PluginPlace, StripId};
use rustystudio_core::plugin::{
    self, CachedPlugins, EditorState, PluginDescriptor, PluginError, PluginScan, ScanReport,
    load_plugin_cache, save_plugin_cache,
};
use rustystudio_core::project::PROJECT_EXTENSION;
use rustystudio_core::recovery::Recovery;

use super::{AudioBackend, AudioError, AudioInputChange, CallbackMeter, Player, PluginStatus};

/// How often to let plugins and drivers do their work on the control thread. Commands do
/// not wait for this.
const UPDATE_INTERVAL: Duration = Duration::from_millis(10);

/// The longest that window messages may keep the thread from its other work at a time. Some
/// plugins repaint their editor without end.
#[cfg(windows)]
const MAX_MESSAGE_TIME: Duration = Duration::from_millis(50);

/// What the control thread begins with.
#[derive(Debug, Clone, Default)]
pub struct StartOptions {
    /// A project to open, or a WAV file for the first track.
    pub file: Option<PathBuf>,
    /// The [label](BackendKind::label) of the backend that the user prefers.
    pub backend: Option<String>,
    /// The name of the output of this backend that the user prefers.
    pub output: Option<String>,
    /// The size of the buffer that the user prefers for this backend.
    pub buffer_frames: Option<u32>,
    /// The sample rate that the user prefers, for backends that leave the choice.
    pub sample_rate: Option<u32>,
    pub midi_input: Option<String>,
    /// The name of the audio input that the user prefers.
    pub audio_input: Option<String>,
    pub preferences: Preferences,
    /// The folder for autosaved copies. Without one, nothing is autosaved.
    pub recovery: Option<PathBuf>,
    /// The folder for recordings of projects that have never been saved.
    pub recordings: Option<PathBuf>,
    /// The file with the results of the last plugin scan. If it is not there yet or cannot be
    /// used, there is a scan. Without a name for it, only when the user wants one.
    pub plugin_cache: Option<PathBuf>,
    /// Plays to this instead of opening a device, so that nobody hears anything.
    pub meter: Option<CallbackMeter>,
}

/// Starts the control thread. It opens an arrangement with a few empty tracks, or a project, and
/// then handles commands until every sender is gone.
///
/// If something that the user prefers is not available, it reports that and does without.
///
/// The thread opens the audio device and loads plugins itself because those are tied to
/// the thread that created them. For plugins, this is the "main thread" of CLAP and the "UI
/// thread" of VST3, so it also owns their editor windows.
pub fn spawn_control_thread(
    options: StartOptions,
    commands: CommandReceiver,
    events: EventSender,
    telemetry: TelemetryWriter,
) -> Result<JoinHandle<()>, RustyStudioError> {
    let thread = thread::Builder::new().name("audio-control".into());
    let thread = thread.spawn(move || {
        let player = match options.meter.clone() {
            Some(meter) => {
                let open = move |_: BackendKind, _: Option<&str>| {
                    Ok(Box::new(meter.device()) as Box<dyn AudioBackend>)
                };
                Player::with_backends(telemetry, Box::new(open))
            }
            None => Player::new(telemetry),
        };
        let mut control = Control::new(player, events);
        control.open(&options);
        loop {
            match commands.recv_timeout(UPDATE_INTERVAL) {
                Ok(command) => control.handle(command),
                Err(error) if error.is_timeout() => {}
                Err(_) => break,
            }
            control.update();
        }
        // Closes the editor and unloads the plugin, which has to come before the end of
        // all plugins.
        drop(control);
        plugin::shut_down();
    })?;
    Ok(thread)
}

/// Handles pending messages for windows that belong to this thread: plugin editors, and
/// those that ASIO drivers create, such as ASIO4ALL's control panel. They freeze unless the
/// thread does so, and many plugins rely on it for timers as well.
#[cfg(windows)]
fn handle_window_messages() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
    };

    let start = std::time::Instant::now();
    // SAFETY: `message` is valid for writes, and the other functions only read a
    // message that `PeekMessageW` has filled in.
    unsafe {
        let mut message: MSG = std::mem::zeroed();
        while start.elapsed() < MAX_MESSAGE_TIME
            && PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0
        {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

struct Control {
    player: Player,
    events: EventSender,
    /// The plugin scan that is running, if any. Each file is scanned by a process of its
    /// own, which this thread only looks after between its other tasks.
    scan: Option<PluginScan>,
    start_scan: Box<dyn Fn() -> Result<PluginScan, PluginError>>,
    /// See [`StartOptions::plugin_cache`].
    plugin_cache: Option<PathBuf>,
    /// What the UI knows about [`Player::history`].
    history: (bool, bool),
    /// What the UI knows about [`Player::project_status`], or `None` if it is to be told again.
    project: Option<ProjectStatus>,
    /// See [`AudioCommand::KeepEditorsInFront`].
    editors_in_front: bool,
}

impl Control {
    fn new(player: Player, events: EventSender) -> Self {
        Self {
            player,
            events,
            scan: None,
            start_scan: Box::new(PluginScan::start),
            plugin_cache: None,
            history: (false, false),
            project: None,
            editors_in_front: true,
        }
    }

    fn open(&mut self, options: &StartOptions) {
        self.plugin_cache.clone_from(&options.plugin_cache);
        // Before anything that takes longer, because the browser waits for it.
        let is_scanned = self.recall_plugins();
        self.player.set_preferences(options.preferences);
        if let Some(folder) = &options.recovery {
            self.player.set_recovery(Recovery::new(folder.clone()));
        }
        if let Some(folder) = &options.recordings {
            self.player.set_recordings(folder.clone());
        }
        // The first one was created without the preferences.
        self.player.new_project();
        let is_project = |path: &&Path| {
            let extension = path.extension();
            extension.is_some_and(|extension| extension.eq_ignore_ascii_case(PROJECT_EXTENSION))
        };
        let project = options.file.as_deref().filter(is_project);
        let audio = options.file.as_deref().filter(|path| !is_project(path));

        let first_track = self.player.arrangement().tracks.first().map(|t| t.id);
        if let (Some(path), Some(track_id)) = (audio, first_track)
            && let Err(error) = self.player.import_clip(track_id, path, 0.0)
        {
            self.report(error);
        }
        let mut result = self.open_device(options);
        if let (Err(error), (true, _)) = (&result, self.player.history()) {
            // Probably no device runs at the file's sample rate. Go on without it.
            self.report(error.clone());
            result = self.player.undo().and_then(|()| self.open_device(options));
        }
        if let Err(error) = result {
            self.report(error);
        }
        if let Some(port) = &options.midi_input
            && let Err(error) = self.player.select_midi_input(Some(port))
        {
            self.report(error);
        }
        if let Some(input) = &options.audio_input
            && let Err(error) = self.player.select_input(Some(input))
        {
            let _ = self.player.take_input_change();
            let problem = format!("Not using {input}: {error}");
            self.announce_input(None, Some(problem));
        }
        // The user has not done anything yet.
        self.player.clear_history();
        self.player.set_unchanged();
        self.announce_device();
        self.announce_inputs();
        self.announce_changes();
        self.update_midi();
        // Also if there are none.
        self.announce_midi_inputs();
        match self.player.find_recoverable() {
            Ok(found) if found.is_empty() => {}
            Ok(found) => self.emit(AudioEvent::RecoveryFound(found)),
            Err(error) => self.report(error),
        }
        if let Some(path) = project {
            let path = std::path::absolute(path).unwrap_or(path.to_owned());
            self.open_project(|player| player.open_project(&path));
        }
        if !is_scanned && let Err(error) = self.scan_plugins() {
            self.report(error);
        }
    }

    /// Tells the UI what the last scan has found. Returns false if there has to be another one.
    fn recall_plugins(&self) -> bool {
        let Some(file) = &self.plugin_cache else {
            return true;
        };
        match load_plugin_cache(file) {
            Ok(Some(CachedPlugins { report, missing })) => {
                self.announce_plugins(report, missing);
                true
            }
            Ok(None) => false,
            Err(error) => {
                let file = file.display();
                self.emit(AudioEvent::Error(format!(
                    "Scanning for plugins again, {file} is damaged: {error}"
                )));
                false
            }
        }
    }

    fn announce_plugins(&self, report: ScanReport, missing: usize) {
        self.emit(AudioEvent::PluginsScanned {
            plugins: report.plugins,
            skipped: report.skipped,
            missing,
        });
    }

    /// Opens the device that the user prefers, or else any.
    fn open_device(&mut self, options: &StartOptions) -> Result<(), AudioError> {
        let events = self.events.clone();
        let report = |message| {
            let _ = events.send(AudioEvent::Error(message));
        };
        let label = options.backend.as_deref();
        let preferred = label.and_then(BackendKind::from_label);
        if let (Some(label), None) = (label, preferred) {
            report(format!(
                "Not using {label}: it is not part of this version of RustyStudio"
            ));
        }
        let output = options.output.as_deref();
        self.player.prefer_sample_rate(options.sample_rate);
        self.player.open(preferred, output, |name, error| {
            report(format!("Not using {name}: {error}"));
        })?;
        // The size was chosen for one backend, and others may not like it.
        let frames = options
            .buffer_frames
            .filter(|_| label.is_none() || self.player.backend() == preferred)
            .filter(|frames| *frames != self.player.engine().device_info().buffer_size);
        if let Some(frames) = frames
            && let Err(error) = self.player.set_buffer_size(frames)
        {
            report(format!("Not using a buffer of {frames} frames: {error}"));
        }
        Ok(())
    }

    /// Regular work that no command asks for.
    fn update(&mut self) {
        #[cfg(windows)]
        handle_window_messages();
        plugin::arrange_editors(self.editors_in_front);
        for place in self.player.update() {
            self.announce_plugin(place);
        }
        if self.scan.as_mut().is_some_and(PluginScan::poll) {
            self.announce_scan();
        }
        self.update_midi();
        self.update_input();
        if let Err(error) = self.player.update_recording() {
            self.report(error);
        }
        if let Err(error) = self.player.autosave_if_due() {
            self.emit(AudioEvent::Error(format!("Could not autosave: {error}")));
        }
        if let Some(problem) = self.player.take_problem() {
            self.report(problem);
        }
        // A recording may have become a clip.
        self.announce_changes();
    }

    /// Notices when MIDI devices come and go.
    fn update_midi(&mut self) {
        let (changed, result) = self.player.update_midi_inputs();
        if changed {
            self.announce_midi_inputs();
        }
        if let Err(error) = result {
            self.report(error);
        }
    }

    /// Tells the UI what has happened to the audio input, for whatever reason.
    fn update_input(&mut self) {
        if let Some(AudioInputChange { input, problem }) = self.player.take_input_change() {
            self.announce_input(input, problem);
        }
    }

    fn announce_input(&self, input: Option<InputStatus>, problem: Option<String>) {
        if let Some(problem) = &problem {
            self.emit(AudioEvent::Error(problem.clone()));
        }
        self.emit(AudioEvent::InputDeviceChanged { input, problem });
    }

    fn announce_inputs(&self) {
        self.emit(AudioEvent::InputDevicesListed(self.player.inputs()));
    }

    fn announce_midi_inputs(&self) {
        let (ports, open) = self.player.midi_inputs();
        self.emit(AudioEvent::MidiInputsChanged {
            ports: ports.to_vec(),
            open: open.map(str::to_owned),
        });
    }

    fn scan_plugins(&mut self) -> Result<(), AudioError> {
        if self.scan.is_none() {
            self.scan = Some((self.start_scan)()?);
            self.announce_scan();
        }
        Ok(())
    }

    /// Reports the progress of the scan, or its result if it is finished, which is also kept for
    /// the next start.
    fn announce_scan(&mut self) {
        if let Some(scan) = self.scan.take_if(|scan| scan.is_finished()) {
            let report = scan.into_report();
            if let Some(file) = &self.plugin_cache
                && let Err(error) = save_plugin_cache(file, &report)
            {
                self.emit(AudioEvent::Error(format!(
                    "Could not remember the plugins: {error}"
                )));
            }
            self.announce_plugins(report, 0);
        } else if let Some(scan) = &self.scan {
            let (done, total) = scan.progress();
            self.emit(AudioEvent::PluginScanProgress { done, total });
        }
    }

    fn handle(&mut self, command: AudioCommand) {
        // It may move the playhead, and what was written belongs to where it was.
        self.player.update_writing();
        if command.changes_project() {
            // The UI has assumed that this works, and has to know if it does not.
            self.project = None;
        }
        let result = match command {
            AudioCommand::SetBufferSize(frames) => {
                let result = self.player.set_buffer_size(frames);
                self.announce_device();
                result
            }
            AudioCommand::SetSampleRate(sample_rate) => {
                let result = self.player.set_sample_rate(sample_rate);
                self.announce_device();
                self.announce_all_plugins();
                result
            }
            AudioCommand::SetBackend(backend) => {
                let result = self.player.set_backend(backend);
                self.announce_device();
                // Plugins that do not support the new sample rate are removed, which `update` reports.
                self.announce_all_plugins();
                result
            }
            AudioCommand::SetOutputDevice { name } => {
                let result = self.player.set_output(name.as_deref());
                self.announce_device();
                self.announce_all_plugins();
                result
            }
            AudioCommand::ListOutputDevices => {
                self.announce_outputs();
                Ok(())
            }
            AudioCommand::SetInputDevice { name } => {
                // Reported by `update_input`, like everything else about the input.
                let _ = self.player.select_input(name.as_deref());
                Ok(())
            }
            AudioCommand::ListInputDevices => {
                self.announce_inputs();
                Ok(())
            }
            AudioCommand::Undo => self.player.undo(),
            AudioCommand::Redo => self.player.redo(),
            AudioCommand::AddTrack => self.player.add_track(),
            AudioCommand::ImportClip {
                track_id,
                path,
                start_beat,
            } => self
                .player
                .import_clip(track_id, &path, start_beat)
                .map(|_| ()),
            AudioCommand::SetTrackArmed { track_id, armed } => {
                self.player.arm_track(track_id, armed)
            }
            AudioCommand::SetTrackMonitor { track_id, monitor } => {
                self.player.set_monitor(track_id, monitor);
                Ok(())
            }
            AudioCommand::SetTrackHeight { track_id, height } => {
                self.player.set_track_height(track_id, height);
                Ok(())
            }
            AudioCommand::SetTrackInstrument {
                track_id,
                instrument,
            } => {
                let result = self.player.set_instrument(track_id, instrument);
                // It may have been a plugin.
                self.announce_plugin(StripId::Instrument(track_id).into());
                result
            }
            AudioCommand::SetInstrumentPlugin { track_id, plugin } => {
                self.load_plugin(StripId::Instrument(track_id), &plugin)
            }
            AudioCommand::LoadSample { track_id, path } => self.player.load_sample(track_id, &path),
            AudioCommand::StartRecord => self.player.start_recording(),
            AudioCommand::SetMidiInputPort { port } => {
                let result = self.player.select_midi_input(port.as_deref());
                self.announce_midi_inputs();
                result
            }
            AudioCommand::AddBus { name } => self.player.add_bus(&name).map(|_| ()),
            AudioCommand::ScanPlugins => self.scan_plugins(),
            AudioCommand::AddEffect { strip, plugin } => self.load_plugin(strip, &plugin),
            AudioCommand::RemoveEffect { place } => {
                let result = self.player.unload_plugin(place);
                self.announce_plugin(place);
                result
            }
            AudioCommand::SetPluginParam {
                place,
                param_id,
                value,
            } => self.player.set_plugin_param(place, param_id, value),
            AudioCommand::TouchControl { target, again } => {
                self.player.touch(target, again);
                Ok(())
            }
            AudioCommand::SetAutomationMode(mode) => {
                self.player.set_automation_mode(mode);
                Ok(())
            }
            AudioCommand::ReleaseControl => {
                self.player.release();
                Ok(())
            }
            AudioCommand::OpenPluginEditor { place } => {
                let result = self.player.open_plugin_editor(place);
                self.announce_plugin(place);
                let status = self.player.plugin_status(place);
                match status.map(|status| status.editor) {
                    // Nothing went wrong. The UI shows the parameters instead.
                    Some(EditorState::Unavailable) => Ok(()),
                    _ => result,
                }
            }
            AudioCommand::ClosePluginEditor { place } => {
                self.player.close_plugin_editor(place);
                self.announce_plugin(place);
                Ok(())
            }
            AudioCommand::RefreshLatency { place } => {
                // Reported by `update`, once that is done.
                self.player.refresh_latency(place);
                Ok(())
            }
            AudioCommand::KeepEditorsInFront(in_front) => {
                self.editors_in_front = in_front;
                Ok(())
            }
            AudioCommand::NewProject => {
                self.open_project(|player| {
                    player.new_project();
                    Ok(Vec::new())
                });
                Ok(())
            }
            AudioCommand::OpenProject { path } => {
                self.open_project(|player| player.open_project(&path));
                Ok(())
            }
            AudioCommand::RecoverProject { entry } => {
                self.open_project(|player| player.recover_project(&entry));
                Ok(())
            }
            AudioCommand::DiscardRecovery { entry } => self.player.discard_recoverable(&entry),
            AudioCommand::SaveProject { path } => {
                let result = self.player.save_project(&path);
                self.announce_changes();
                self.emit(match result {
                    Ok(()) => AudioEvent::ProjectSaved,
                    Err(error) => AudioEvent::ProjectFailed(error.to_string()),
                });
                Ok(())
            }
            AudioCommand::CloseProject => {
                self.player.close_project();
                Ok(())
            }
            AudioCommand::SetPreferences(preferences) => {
                self.player.set_preferences(preferences);
                Ok(())
            }
            // What these are about should be there. For the others, it does not matter if it has been
            // removed in the meantime.
            AudioCommand::Edit(command) => self.player.edit(&command),
            AudioCommand::AddSend { track_id, bus_id } => self.player.add_send(track_id, bus_id),
            other => match (other.as_edit(), other.real_time()) {
                (Some(command), _) => self.player.change(&command),
                (None, Some(command)) => self.player.engine_mut().send(command),
                (None, None) => Ok(()),
            },
        };
        self.announce_changes();
        self.update_input();
        if let Err(error) = result {
            self.report(error);
        }
    }

    /// Opens another project, or reports why that is not possible.
    fn open_project(&mut self, open: impl FnOnce(&mut Player) -> Result<Vec<String>, AudioError>) {
        match open(&mut self.player) {
            Ok(warnings) => {
                // First of all, because the UI forgets everything about the last project.
                self.emit(AudioEvent::ProjectOpened { warnings });
                self.project = None;
                self.announce_changes();
                self.announce_all_plugins();
                self.announce_midi_inputs();
            }
            Err(error) => self.emit(AudioEvent::ProjectFailed(error.to_string())),
        }
    }

    fn load_plugin(
        &mut self,
        strip: StripId,
        descriptor: &PluginDescriptor,
    ) -> Result<(), AudioError> {
        let place = self.player.load_plugin(strip, descriptor)?;
        self.announce_plugin(place);
        Ok(())
    }

    fn announce_device(&self) {
        if let Some(backend) = self.player.backend() {
            self.emit(AudioEvent::DeviceOpened {
                backend,
                info: self.player.engine().device_info(),
                output: self.player.output().map(str::to_owned),
            });
            self.announce_outputs();
        }
    }

    fn announce_outputs(&self) {
        self.emit(AudioEvent::OutputDevicesListed(self.player.outputs()));
    }

    /// Tells the UI about the arrangement and the project if they have changed. The UI may have
    /// shown a change already, but this is what counts.
    fn announce_changes(&mut self) {
        if self.player.take_arrangement_changed() {
            let arrangement = self.player.arrangement().clone();
            self.emit(AudioEvent::ArrangementChanged(arrangement));
        }
        // After the arrangement, so that the curve never goes back to what it was.
        if let Some(lanes) = self.player.take_written() {
            self.emit(AudioEvent::AutomationWritten(lanes));
        }
        for (place, param_id, value) in self.player.take_changed_params() {
            self.emit(AudioEvent::PluginParamChanged {
                place,
                param_id,
                value,
            });
        }
        let history = self.player.history();
        if self.history != history {
            self.history = history;
            let (can_undo, can_redo) = history;
            self.emit(AudioEvent::HistoryChanged { can_undo, can_redo });
        }
        let project = self.player.project_status();
        if self.project.as_ref() != Some(project) {
            let project = project.clone();
            self.project = Some(project.clone());
            self.emit(AudioEvent::ProjectChanged(project));
        }
    }

    fn announce_plugin(&mut self, place: PluginPlace) {
        let event = match self.player.plugin_status(place) {
            Some(PluginStatus {
                descriptor,
                params,
                editor,
                latency,
            }) => AudioEvent::PluginLoaded {
                place,
                descriptor,
                params,
                editor,
                latency,
            },
            None => AudioEvent::PluginUnloaded { place },
        };
        self.emit(event);
    }

    fn announce_all_plugins(&mut self) {
        let places: Vec<PluginPlace> = self.player.arrangement().plugin_places().collect();
        for place in places {
            self.announce_plugin(place);
        }
    }

    /// Tells the user what went wrong, as a message in the window.
    fn report(&self, error: impl Into<RustyStudioError>) {
        let error: RustyStudioError = error.into();
        self.emit(AudioEvent::Error(error.to_string()));
    }

    fn emit(&self, event: AudioEvent) {
        // Fails while the UI is shutting down, when nobody needs the event.
        let _ = self.events.send(event);
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use rustystudio_core::arrangement::Arrangement;
    use rustystudio_core::automation::AutomationTarget;
    use rustystudio_core::edit::EditCommand;
    use rustystudio_core::message::{DeviceInfo, EventReceiver, event_channel, telemetry_channel};
    use rustystudio_core::project::Project;

    use super::*;
    use crate::audio::{AudioBackend, AudioCallback};

    /// A control thread without a thread, and without any device.
    fn control() -> (Control, EventReceiver) {
        let (telemetry, _) = telemetry_channel();
        let (events, receiver) = event_channel();
        let no_device = Box::new(|_: BackendKind, _: Option<&str>| Err(AudioError::DeviceNotFound));
        let player = Player::with_backends(telemetry, no_device);
        let mut control = Control::new(player, events);
        control.start_scan = Box::new(|| panic!("nobody has asked for a scan"));
        (control, receiver)
    }

    /// The events since the last call, apart from those that have nothing to do with projects.
    fn about_project(events: &EventReceiver) -> Vec<AudioEvent> {
        let is_other = |event: &AudioEvent| {
            matches!(
                event,
                AudioEvent::ArrangementChanged(_)
                    | AudioEvent::HistoryChanged { .. }
                    | AudioEvent::MidiInputsChanged { .. }
                    | AudioEvent::PluginUnloaded { .. }
            )
        };
        events.try_iter().filter(|event| !is_other(event)).collect()
    }

    fn status(path: Option<&Path>, dirty: bool) -> AudioEvent {
        AudioEvent::ProjectChanged(ProjectStatus {
            path: path.map(Path::to_owned),
            dirty,
        })
    }

    fn folder(name: &str) -> PathBuf {
        let name = format!("rustystudio-control-{}-{name}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn starts_with_what_is_available() {
        let folder = folder("start");
        let path = folder.join("song.rustudio");
        let project = Project::new(Arrangement {
            bpm: 99.0,
            ..Arrangement::default()
        });
        project.save(&path).unwrap();
        let recovery = Recovery::new(folder.join("recovery"));
        recovery.autosave(&project, None).unwrap();

        let (mut control, events) = control();
        control.open(&StartOptions {
            file: Some(path.clone()),
            backend: Some("Nonsense".into()),
            output: None,
            buffer_frames: Some(1),
            sample_rate: Some(1),
            meter: None,
            midi_input: Some("Nobody's keyboard".into()),
            audio_input: Some("Nobody's microphone".into()),
            preferences: Preferences::default(),
            recovery: Some(folder.join("recovery")),
            recordings: Some(folder.join("recordings")),
            plugin_cache: None,
        });
        let events: Vec<AudioEvent> = events.try_iter().collect();
        let errors: Vec<&String> = events
            .iter()
            .filter_map(|event| match event {
                AudioEvent::Error(error) => Some(error),
                _ => None,
            })
            .collect();
        for text in [
            "Nonsense",
            "no audio output device",
            "Nobody's keyboard",
            "Nobody's microphone",
        ] {
            assert!(errors.iter().any(|error| error.contains(text)), "{text}");
        }
        assert!(
            events
                .iter()
                .any(|event| matches!(event, AudioEvent::RecoveryFound(found) if found.len() == 1))
        );
        // The UI has to forget the last project before it hears about the new one.
        let opened = AudioEvent::ProjectOpened { warnings: vec![] };
        let opened = events.iter().position(|event| *event == opened).unwrap();
        assert!(matches!(
            &events[opened + 1],
            AudioEvent::ArrangementChanged(arrangement) if arrangement.bpm == 99.0
        ));
        assert!(events[opened..].contains(&status(Some(&path), false)));
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn reports_what_happens_to_the_project() {
        let folder = folder("report");
        let path = folder.join("song.rustudio");
        let (mut control, events) = control();
        control.open(&StartOptions::default());
        about_project(&events);

        let edit = || AudioCommand::Edit(EditCommand::SetBpm { bpm: 99.0 });
        control.handle(edit());
        assert_eq!(about_project(&events), [status(None, true)]);
        let save = |path: &Path| AudioCommand::SaveProject {
            path: path.to_owned(),
        };
        control.handle(save(&folder.join("missing").join("song.rustudio")));
        assert!(matches!(
            &about_project(&events)[..],
            [AudioEvent::ProjectFailed(_)]
        ));
        control.handle(save(&path));
        assert_eq!(
            about_project(&events),
            [status(Some(&path), false), AudioEvent::ProjectSaved]
        );

        // The UI has shown a star, but nothing has changed.
        control.handle(AudioCommand::ImportClip {
            track_id: 1,
            path: folder.join("missing.wav"),
            start_beat: 0.0,
        });
        assert!(about_project(&events).contains(&status(Some(&path), false)));

        control.handle(AudioCommand::NewProject);
        let opened = AudioEvent::ProjectOpened { warnings: vec![] };
        assert_eq!(
            about_project(&events),
            [opened.clone(), status(None, false)]
        );
        control.handle(AudioCommand::OpenProject {
            path: folder.join("missing.rustudio"),
        });
        assert!(matches!(
            &about_project(&events)[..],
            [AudioEvent::ProjectFailed(_)]
        ));
        control.handle(AudioCommand::OpenProject { path: path.clone() });
        assert_eq!(about_project(&events), [opened, status(Some(&path), false)]);
        assert_eq!(control.player.arrangement().bpm, 99.0);
        fs::remove_dir_all(&folder).unwrap();
    }

    /// A device that is there but never asks for any sound.
    struct SilentDevice;

    impl AudioBackend for SilentDevice {
        fn start(&mut self, _: AudioCallback) -> Result<(), AudioError> {
            Ok(())
        }
        fn stop(&mut self) -> Result<(), AudioError> {
            Ok(())
        }
        fn set_buffer_size(&mut self, frames: u32) -> Result<(), AudioError> {
            Err(AudioError::BufferSizeNotSupported { frames })
        }
        fn reported_latency(&self) -> Duration {
            Duration::ZERO
        }
        fn device_info(&self) -> DeviceInfo {
            DeviceInfo {
                name: "silent".into(),
                sample_rate: 48_000,
                channels: 2,
                buffer_size: 256,
                backend_name: "test".into(),
                ..DeviceInfo::default()
            }
        }
    }

    /// Whatever arrives, however little sense it makes, ends up as a message in the window or is
    /// ignored. The arrangement stays valid, and the next command works.
    #[test]
    fn malformed_commands_are_reported_and_change_nothing() {
        use rustystudio_core::automation::AutomationTarget as Target;
        use rustystudio_core::midi::MidiNote;

        const NOBODY: u64 = 99;
        let folder = folder("malformed");
        let (telemetry, _) = telemetry_channel();
        let (sender, events) = event_channel();
        let devices = Box::new(|_: BackendKind, _: Option<&str>| {
            Ok(Box::new(SilentDevice) as Box<dyn AudioBackend>)
        });
        let player = Player::with_backends(telemetry, devices);
        let mut control = Control::new(player, sender);
        control.open(&StartOptions::default());
        for command in [
            AudioCommand::AddBus { name: "".into() },
            AudioCommand::Edit(EditCommand::AddMidiClip {
                track_id: 1,
                start_beat: 0.0,
                length_beats: 4.0,
                name: "Notes".into(),
            }),
            AudioCommand::Edit(EditCommand::AddAutomationPoint {
                target: Target::TrackGain(1),
                beat: 0.0,
                value: 0.0,
            }),
        ] {
            control.handle(command);
        }
        let errors = |events: &EventReceiver| -> Vec<String> {
            let texts = events.try_iter().filter_map(|event| match event {
                AudioEvent::Error(text) | AudioEvent::ProjectFailed(text) => Some(text),
                _ => None,
            });
            texts.collect()
        };
        assert!(errors(&events).is_empty());
        let before = control.player.arrangement().clone();

        let plugin = PluginDescriptor {
            format: plugin::PluginFormat::Clap,
            id: "nobody.knows.this".into(),
            name: "Missing".into(),
            vendor: String::new(),
            version: String::new(),
            path: folder.join("missing.clap"),
            is_instrument: false,
        };
        let point = |target, index| EditCommand::MoveAutomationPoint {
            target,
            index,
            beat: 1.0,
            value: 0.0,
        };
        let note = |pitch, length_beats| EditCommand::AddNote {
            clip_id: 1,
            note: MidiNote {
                pitch,
                velocity: 100,
                start_beat: 0.0,
                length_beats,
                channel: 0,
            },
        };
        let reported = [
            AudioCommand::Edit(point(Target::TrackGain(1), 5)),
            AudioCommand::Edit(point(Target::TrackGain(1), usize::MAX)),
            AudioCommand::Edit(point(Target::BusGain(NOBODY), 0)),
            AudioCommand::Edit(EditCommand::DeleteAutomationPoint {
                target: Target::TrackGain(1),
                index: 1,
            }),
            AudioCommand::Edit(EditCommand::AddAutomationPoint {
                target: Target::MasterGain,
                beat: f64::NAN,
                value: 0.0,
            }),
            AudioCommand::Edit(EditCommand::AddAutomationPoint {
                target: Target::InstrumentParam {
                    track_id: 1,
                    param_id: 77,
                },
                beat: 0.0,
                value: 0.0,
            }),
            AudioCommand::Edit(EditCommand::MoveClip {
                clip_id: 1,
                track_id: NOBODY,
                start_beat: 0.0,
            }),
            AudioCommand::Edit(EditCommand::MoveClip {
                clip_id: 1,
                track_id: 1,
                start_beat: f64::INFINITY,
            }),
            AudioCommand::Edit(EditCommand::DeleteClips { ids: vec![NOBODY] }),
            AudioCommand::Edit(EditCommand::SplitClip {
                clip_id: 1,
                at_beat: 400.0,
            }),
            AudioCommand::Edit(note(200, 1.0)),
            AudioCommand::Edit(note(60, -1.0)),
            AudioCommand::Edit(EditCommand::DeleteNotes {
                clip_id: 1,
                note_indices: vec![3],
            }),
            AudioCommand::Edit(EditCommand::RemoveTrack { track_id: NOBODY }),
            AudioCommand::Edit(EditCommand::SetBpm { bpm: f64::NAN }),
            // One bad part spoils the whole.
            AudioCommand::Edit(EditCommand::Batch {
                commands: vec![
                    EditCommand::SetBpm { bpm: 90.0 },
                    EditCommand::DeleteClips { ids: vec![NOBODY] },
                ],
            }),
            AudioCommand::ImportClip {
                track_id: 1,
                path: folder.join("missing.wav"),
                start_beat: 0.0,
            },
            AudioCommand::AddSend {
                track_id: NOBODY,
                bus_id: 1,
            },
            AudioCommand::AddSend {
                track_id: 1,
                bus_id: NOBODY,
            },
            AudioCommand::AddEffect {
                strip: StripId::Track(NOBODY),
                plugin: plugin.clone(),
            },
            AudioCommand::AddEffect {
                strip: StripId::Track(1),
                plugin: plugin.clone(),
            },
            AudioCommand::SetInstrumentPlugin {
                track_id: NOBODY,
                plugin: plugin.clone(),
            },
            AudioCommand::SetInstrumentPlugin {
                track_id: 1,
                plugin: plugin.clone(),
            },
            AudioCommand::AddEffect {
                strip: StripId::Bus(1),
                plugin,
            },
            AudioCommand::SetBufferSize(0),
            AudioCommand::SetSampleRate(0),
            // This device does not leave the choice.
            AudioCommand::SetSampleRate(96_000),
            AudioCommand::SetMidiInputPort {
                port: Some("Nobody's keyboard".into()),
            },
            AudioCommand::StartRecord,
            AudioCommand::OpenProject {
                path: PathBuf::new(),
            },
            AudioCommand::OpenProject {
                path: folder.clone(),
            },
            AudioCommand::SaveProject {
                path: PathBuf::new(),
            },
            AudioCommand::SaveProject {
                path: folder.clone(),
            },
        ];
        for command in reported {
            let name = format!("{command:?}");
            control.handle(command);
            control.update();
            let errors = errors(&events);
            assert_eq!(errors.len(), 1, "{name}: {errors:?}");
            // Short enough for the line at the bottom of the window.
            assert!((5..300).contains(&errors[0].len()), "{errors:?}");
            assert_eq!(*control.player.arrangement(), before, "{name}");
        }

        // The track or plugin may just have been removed, so these are no errors. Values that make
        // no sense leave things as they are.
        let ignored = [
            AudioCommand::SetTrackGain {
                track_id: NOBODY,
                gain: 1.0,
            },
            AudioCommand::SetTrackGain {
                track_id: 1,
                gain: f32::NAN,
            },
            AudioCommand::SetTrackPan {
                track_id: 1,
                pan: f32::INFINITY,
            },
            AudioCommand::SetTrackArmed {
                track_id: NOBODY,
                armed: true,
            },
            AudioCommand::SetTrackInstrument {
                track_id: NOBODY,
                instrument: None,
            },
            AudioCommand::SetInstrumentParam {
                track_id: 1,
                param_id: 0,
                value: 1.0,
            },
            AudioCommand::LoadSample {
                track_id: NOBODY,
                path: folder.join("missing.wav"),
            },
            AudioCommand::ClearSample { track_id: 1 },
            AudioCommand::SetBusGain {
                bus_id: 1,
                gain_db: f32::NAN,
            },
            AudioCommand::RemoveBus { bus_id: NOBODY },
            AudioCommand::RenameBus {
                bus_id: 1,
                name: " ".into(),
            },
            AudioCommand::SetSend {
                track_id: 1,
                bus_id: 1,
                level_db: 0.0,
                enabled: true,
            },
            AudioCommand::RemoveSend {
                track_id: 1,
                bus_id: 1,
            },
            AudioCommand::SetMasterGain(f32::NAN),
            AudioCommand::SetPluginParam {
                place: StripId::Track(1).into(),
                param_id: 1,
                value: f64::NAN,
            },
            AudioCommand::OpenPluginEditor {
                place: StripId::Bus(NOBODY).into(),
            },
            AudioCommand::ClosePluginEditor {
                place: StripId::Bus(1).into(),
            },
            AudioCommand::RemoveEffect {
                place: StripId::Track(NOBODY).into(),
            },
            AudioCommand::BypassEffect {
                place: PluginPlace::new(StripId::Track(1), 7),
                bypass: true,
            },
            AudioCommand::MoveEffect {
                place: PluginPlace::new(StripId::Bus(1), 7),
                index: usize::MAX,
            },
            AudioCommand::SelectPlugin {
                place: StripId::Track(NOBODY).into(),
            },
            AudioCommand::Seek(u64::MAX),
            AudioCommand::StopRecord,
        ];
        for command in ignored {
            let name = format!("{command:?}");
            control.handle(command);
            control.update();
            assert_eq!(errors(&events), Vec::<String>::new(), "{name}");
            assert_eq!(*control.player.arrangement(), before, "{name}");
        }
        control.handle(AudioCommand::Edit(EditCommand::SetBpm { bpm: 90.0 }));
        assert_eq!(control.player.arrangement().bpm, 90.0);
        fs::remove_dir_all(&folder).unwrap();
    }

    /// A scan that finds one file and cannot look into it.
    fn scan_of_one_file() -> Result<PluginScan, PluginError> {
        let files = vec!["a.vst3".into()];
        let program = "no-such-program".into();
        Ok(PluginScan::with_program(program, files, Duration::ZERO))
    }

    /// The events about plugins since the last call: how many can be used, how many cannot, and
    /// how many are missing.
    fn scanned(events: &EventReceiver) -> Vec<(usize, usize, usize)> {
        let counts = events.try_iter().filter_map(|event| match event {
            AudioEvent::PluginsScanned {
                plugins,
                skipped,
                missing,
            } => Some((plugins.len(), skipped.len(), missing)),
            _ => None,
        });
        counts.collect()
    }

    #[test]
    fn plugins_are_only_scanned_the_first_time() {
        let folder = folder("plugins");
        let file = folder.join("plugins.ron");
        let options = StartOptions {
            plugin_cache: Some(file.clone()),
            ..StartOptions::default()
        };
        let (mut first, first_events) = control();
        first.start_scan = Box::new(scan_of_one_file);
        first.open(&options);
        assert_eq!(scanned(&first_events), [(0, 1, 0)]);

        // From now on, a scan by itself would be a panic, see `control`.
        let (mut second, events) = control();
        second.open(&options);
        assert_eq!(scanned(&events), [(0, 0, 0)]);

        // One plugin is still there, and another one is not.
        let plugin = |path: PathBuf| PluginDescriptor {
            path,
            ..rustystudio_core::plugin::test_plugin::descriptor::<2>()
        };
        let report = ScanReport {
            plugins: vec![plugin(file.clone()), plugin(folder.join("gone.clap"))],
            skipped: Vec::new(),
        };
        save_plugin_cache(&file, &report).unwrap();
        let (mut third, events) = control();
        third.open(&options);
        assert_eq!(scanned(&events), [(1, 0, 1)]);

        // The user can always ask for another scan, which replaces what was known.
        first.handle(AudioCommand::ScanPlugins);
        assert_eq!(scanned(&first_events), [(0, 1, 0)]);
        let cached = load_plugin_cache(&file).unwrap().unwrap();
        assert!(cached.report.plugins.is_empty());
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_damaged_list_of_plugins_leads_to_a_scan() {
        let folder = folder("plugins-damaged");
        let file = folder.join("plugins.ron");
        fs::write(&file, "(cache_version: 1, plug").unwrap();
        let (mut control, events) = control();
        control.start_scan = Box::new(scan_of_one_file);
        control.open(&StartOptions {
            plugin_cache: Some(file.clone()),
            ..StartOptions::default()
        });
        let events: Vec<AudioEvent> = events.try_iter().collect();
        let warned = events.iter().position(
            |event| matches!(event, AudioEvent::Error(error) if error.contains("plugins.ron")),
        );
        let scanned = events
            .iter()
            .position(|event| matches!(event, AudioEvent::PluginsScanned { .. }));
        assert!(warned.is_some() && warned < scanned, "{events:?}");
        assert!(load_plugin_cache(&file).unwrap().is_some());
        fs::remove_dir_all(&folder).unwrap();
    }

    /// The UI shows the parameters in this case, which is no error.
    #[test]
    fn a_plugin_without_a_window_is_only_reported_as_such() {
        let (mut control, events) = control();
        let (slot, processor) = rustystudio_core::plugin::test_plugin::slot::<2>(48_000, 512);
        let strip = StripId::Track(1);
        let place = control.player.install_effect(strip, slot, processor);
        let place = place.unwrap();
        events.try_iter().for_each(drop);
        control.handle(AudioCommand::OpenPluginEditor { place });
        let events: Vec<AudioEvent> = events.try_iter().collect();
        assert!(events.iter().any(|event| matches!(
            event,
            AudioEvent::PluginLoaded {
                editor: EditorState::Unavailable,
                latency: Some(0),
                ..
            }
        )));
        let is_error = |event: &AudioEvent| matches!(event, AudioEvent::Error(_));
        assert!(!events.iter().any(is_error), "{events:?}");
    }

    /// The whole way of the commands that the UI sends, with everything that it gets to know.
    #[test]
    fn undoing_tells_the_ui_about_plugins_and_their_values() {
        let (mut control, events) = control();
        let (slot, processor) = rustystudio_core::plugin::test_plugin::slot::<2>(48_000, 512);
        let strip = StripId::Track(1);
        let place = control.player.install_effect(strip, slot, processor);
        let place = place.unwrap();
        let param_id = rustystudio_core::plugin::test_plugin::GAIN_ID;
        let target = AutomationTarget::param(place, param_id);
        let set = |value| AudioCommand::SetPluginParam {
            place,
            param_id,
            value,
        };
        control.player.clear_history();
        control.update();
        events.try_iter().for_each(drop);

        control.handle(AudioCommand::TouchControl {
            target,
            again: false,
        });
        for value in [0.75, 0.5, 0.25] {
            control.handle(set(value));
        }
        control.handle(AudioCommand::ReleaseControl);
        let changed = |value| AudioEvent::PluginParamChanged {
            place,
            param_id,
            value,
        };
        let history = |can_undo, can_redo| AudioEvent::HistoryChanged { can_undo, can_redo };
        let sent: Vec<AudioEvent> = events.try_iter().collect();
        assert!(sent.contains(&history(true, false)), "{sent:?}");
        // The UI shows what it has sent already, and would only be set back.
        let is_value = |event: &AudioEvent| matches!(event, AudioEvent::PluginParamChanged { .. });
        assert!(!sent.iter().any(is_value), "{sent:?}");
        control.handle(AudioCommand::RemoveEffect { place });
        assert!(
            events
                .try_iter()
                .any(|event| event == AudioEvent::PluginUnloaded { place })
        );
        control.handle(AudioCommand::Undo);
        control.update();
        let is_loaded = |event: AudioEvent| match event {
            AudioEvent::PluginLoaded { place: loaded, .. } => loaded == place,
            _ => false,
        };
        assert!(events.try_iter().any(is_loaded));
        // The first value, and not the last one of the drag.
        control.handle(AudioCommand::Undo);
        let sent: Vec<AudioEvent> = events.try_iter().collect();
        for event in [changed(1.0), history(false, true)] {
            assert!(sent.contains(&event), "{event:?} is not in {sent:?}");
        }
        control.handle(AudioCommand::Redo);
        assert!(events.try_iter().any(|event| event == changed(0.25)));
    }

    /// Lets nobody create files in a folder while it exists.
    struct ReadOnly(PathBuf);

    impl ReadOnly {
        fn new(folder: &Path) -> Self {
            #[cfg(windows)]
            Self::set(folder, &["/deny", "*S-1-1-0:(WD,AD)"]);
            #[cfg(unix)]
            Self::set(folder, 0o555);
            Self(folder.to_owned())
        }

        /// `S-1-1-0` is everyone. The attribute of a folder does not do anything on Windows.
        #[cfg(windows)]
        fn set(folder: &Path, change: &[&str]) {
            let mut icacls = std::process::Command::new("icacls");
            let output = icacls.arg(folder).args(change).output().unwrap();
            assert!(output.status.success(), "{output:?}");
        }

        #[cfg(unix)]
        fn set(folder: &Path, mode: u32) {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
        }
    }

    impl Drop for ReadOnly {
        fn drop(&mut self) {
            #[cfg(windows)]
            Self::set(&self.0, &["/remove:d", "*S-1-1-0"]);
            #[cfg(unix)]
            Self::set(&self.0, 0o755);
        }
    }

    /// The project stays open and unsaved, there is a message, and an existing file is not harmed.
    #[test]
    fn a_folder_that_cannot_be_written_to_is_reported() {
        let folder = folder("read-only");
        let existing = folder.join("old.rustudio");
        let (mut control, events) = control();
        control.open(&StartOptions {
            recovery: Some(folder.join("recovery")),
            preferences: Preferences {
                autosave_seconds: 0,
                ..Preferences::default()
            },
            ..StartOptions::default()
        });
        control.handle(AudioCommand::SaveProject {
            path: existing.clone(),
        });
        let saved = fs::read_to_string(&existing).unwrap();
        about_project(&events);
        let read_only = ReadOnly::new(&folder);

        control.handle(AudioCommand::Edit(EditCommand::SetBpm { bpm: 99.0 }));
        for path in [existing.clone(), folder.join("new.rustudio")] {
            about_project(&events);
            control.handle(AudioCommand::SaveProject { path });
            let events = about_project(&events);
            assert!(
                matches!(&events[..], [AudioEvent::ProjectFailed(text)] if text.contains(".rustudio")),
                "{events:?}"
            );
        }
        // Neither can the copy be saved. That is reported once, and not again right away.
        control.player.autosave_if_due().unwrap_err();
        assert!(control.player.project_status().dirty);
        assert_eq!(fs::read_to_string(&existing).unwrap(), saved);
        drop(read_only);
        let left = fs::read_dir(&folder).unwrap().count();
        assert_eq!(left, 1, "nothing half finished");
        control.handle(AudioCommand::SaveProject { path: existing });
        assert!(!control.player.project_status().dirty);
        fs::remove_dir_all(&folder).unwrap();
    }
}
