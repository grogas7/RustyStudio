//! The application window.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{CentralPanel, Color32, Context, Frame, Margin, Panel, Ui, ViewportCommand, Window};
use rustystudio_core::arrangement::{Arrangement, Track, samples_to_beats};
use rustystudio_core::edit::EditCommand;
use rustystudio_core::files::AppFolders;
use rustystudio_core::input::{InputDeviceInfo, InputStatus, estimated_latency_ms};
use rustystudio_core::instrument::InstrumentKind;
use rustystudio_core::message::{
    AudioCommand, AudioEvent, BackendKind, CommandSender, DeviceInfo, EventReceiver, Preferences,
    ProjectStatus, Telemetry, TelemetryReader,
};
use rustystudio_core::mixer::{PluginPlace, StripId};
use rustystudio_core::plugin::{
    EditorState, ParamInfo, PluginDescriptor, SkippedPlugin, plugin_folders,
};
use rustystudio_core::project::PROJECT_EXTENSION;
use rustystudio_core::updater::UpdateService;

use crate::action::{Action, has_question, pressed_keys};
use crate::browser::{self, Browser};
use crate::instrument_panel::InstrumentPanels;
use crate::left_panel::{self, LeftPanel};
use crate::mixer::{self, Mixer};
use crate::piano_roll::{self, PianoRoll};
use crate::plugin_rack::{self, PluginRack};
use crate::projects::{self, Dialog, Next, Projects, Step, name_of, with_extension};
use crate::recent::RecentFiles;
use crate::settings::{Settings, TrackColors};
use crate::settings_page::{self, Category};
use crate::shell::{self, Shell, Tab};
use crate::theme::{self, SCHEME_EXTENSION, Scheme, colors};
use crate::timeline::{self, Timeline};
use crate::updates::{self, Updates};
use crate::{device_panel, open_plugins, scheme_editor, toolbar, transport, welcome};

/// How often to look for telemetry and events while nothing is moving.
const IDLE_REFRESH: Duration = Duration::from_millis(100);

/// How long to look for the result of a command all the time, so that it shows at once.
const RESPONSE_TIME: Duration = Duration::from_millis(250);

const TOOLBAR_HEIGHT: f32 = 32.0;

/// What the panels on the right leave for the timeline, which includes the names and controls of
/// the tracks.
const MIN_TIMELINE_WIDTH: f32 = 400.0;

/// How long a new clip for notes is.
const NEW_CLIP_BARS: f64 = 4.0;

pub struct RustyStudioApp {
    commands: CommandSender,
    events: EventReceiver,
    telemetry: TelemetryReader,
    view: ViewState,
    shell: Shell,
    left_panel: LeftPanel,
    browser: Browser,
    settings_category: Category,
    /// The settings that the look of egui has been adjusted to.
    applied_settings: Settings,
    /// The settings as they are in the file.
    saved_settings: Settings,
    /// What the control thread knows about the settings.
    sent_preferences: Preferences,
    /// What the control thread knows of [`AudioCommand::KeepEditorsInFront`].
    editors_in_front: bool,
    /// Whether the user has just chosen a device or buffer size, which are remembered if they work.
    device_chosen: bool,
    /// The sample rate that the user has just chosen, which is remembered if the device runs at it.
    rate_chosen: Option<u32>,
    /// The same as `device_chosen` for the backend or its output.
    output_chosen: bool,
    /// The same for the audio input.
    input_chosen: bool,
    /// Where the program keeps its own files. `None` if it has to do without.
    folders: Option<AppFolders>,
    projects: Projects,
    recent: RecentFiles,
    updates: Updates,
    /// What to do about the project, as soon as the current frame has been shown.
    steps: Vec<Step>,
    /// The title of the window.
    title: String,
    /// The next arrangement belongs to another project.
    project_opened: bool,
    /// Keeps its place and goes on working while another tab is open.
    timeline: Timeline,
    mixer: Mixer,
    /// In the place of the mixer, so only one of them is open at a time.
    piano_roll: PianoRoll,
    record_hint: transport::RecordHint,
    /// Imported files go to this track.
    selected_track: Option<u64>,
    /// The bus that is selected instead, as far as plugins are concerned.
    selected_bus: Option<u64>,
    plugin_rack: PluginRack,
    /// The effect whose parameters are shown while its track or bus is selected. Otherwise, it is the first
    /// one.
    selected_effect: Option<PluginPlace>,
    /// The track or bus that gets another effect, which is selected as soon as it is there.
    adding_effect: Option<StripId>,
    /// The plugin that was asked to open its window. Some only find out then that they have none.
    opening_editor: Option<PluginPlace>,
    instrument_panels: InstrumentPanels,
    /// The plugin whose parameters the audio thread reports.
    reported_place: Option<PluginPlace>,
    last_command: Option<Instant>,
}

/// Everything the panels display.
#[derive(Default)]
pub(crate) struct ViewState {
    pub telemetry: Telemetry,
    pub device: Option<(BackendKind, DeviceInfo)>,
    /// The name of the output that the user has chosen, or `None` for the default one.
    pub output: Option<String>,
    /// The names of all outputs of the backend.
    pub outputs: Vec<String>,
    /// The audio input that is open.
    pub input: Option<InputStatus>,
    /// All audio inputs.
    pub inputs: Vec<InputDeviceInfo>,
    /// Why there is no audio input although the user has chosen one.
    pub input_problem: Option<String>,
    /// A copy of the control thread's arrangement.
    pub arrangement: Arrangement,
    pub can_undo: bool,
    pub can_redo: bool,
    /// The result of the last scan, which may have been in an earlier session.
    pub plugins: Option<FoundPlugins>,
    /// The files that a running scan has finished, and all files.
    pub scan: Option<(usize, usize)>,
    /// All effects, and the plugins that are instruments.
    pub loaded_plugins: BTreeMap<PluginPlace, LoadedPlugin>,
    /// Where a scan looks for plugins.
    pub plugin_folders: Vec<PathBuf>,
    pub settings: Settings,
    pub track_colors: TrackColors,
    /// The names of all MIDI inputs, and of the one that is open.
    pub midi_ports: Vec<String>,
    pub open_midi_port: Option<String>,
    pub error: Option<String>,
}

/// What a scan has found.
pub(crate) struct FoundPlugins {
    pub plugins: Vec<PluginDescriptor>,
    pub skipped: Vec<SkippedPlugin>,
    /// How many plugins have been removed from the computer since then.
    pub missing: usize,
}

/// A plugin in use.
pub(crate) struct LoadedPlugin {
    pub descriptor: PluginDescriptor,
    pub params: Vec<ParamInfo>,
    pub editor: EditorState,
    /// By how many samples it delays the sound, if it says so.
    pub latency: Option<u32>,
}

impl RustyStudioApp {
    /// The control thread has to be started with the same `settings`. They are saved in `folders`
    /// whenever they change.
    pub fn new(
        commands: CommandSender,
        events: EventReceiver,
        telemetry: TelemetryReader,
        settings: Settings,
        folders: Option<AppFolders>,
    ) -> Self {
        let mut timeline = Timeline::default();
        timeline.follow = settings.follow;
        Self {
            commands,
            events,
            telemetry,
            applied_settings: Settings::default(),
            saved_settings: settings.clone(),
            sent_preferences: settings.preferences(),
            editors_in_front: true,
            device_chosen: false,
            rate_chosen: None,
            output_chosen: false,
            input_chosen: false,
            folders,
            projects: Projects::default(),
            recent: RecentFiles::default(),
            updates: Updates::default(),
            steps: Vec::new(),
            title: String::new(),
            project_opened: false,
            timeline,
            view: ViewState {
                plugin_folders: plugin_folders(),
                settings,
                ..ViewState::default()
            },
            shell: Shell::default(),
            left_panel: LeftPanel::default(),
            browser: Browser::default(),
            settings_category: Category::default(),
            mixer: Mixer::default(),
            piano_roll: PianoRoll::default(),
            record_hint: transport::RecordHint::default(),
            selected_track: None,
            selected_bus: None,
            plugin_rack: PluginRack::default(),
            selected_effect: None,
            adding_effect: None,
            opening_editor: None,
            instrument_panels: InstrumentPanels::default(),
            reported_place: None,
            last_command: None,
        }
    }

    /// Applies the look of the application, which is that of the settings. To be called once, before the first
    /// frame, so that nobody sees another one.
    pub fn set_up(&mut self, ctx: &Context) {
        let settings = &self.view.settings;
        theme::apply(ctx, &settings.scheme());
        ctx.set_zoom_factor(settings.display_scale as f32 / 100.0);
        self.applied_settings = settings.clone();
        ctx.options_mut(|options| {
            // These keys zoom the timeline, not the text.
            options.zoom_with_keyboard = false;
            // Would close the window without asking about unsaved changes.
            options.quit_shortcuts.clear();
        });
    }

    /// Tells the user about a problem from the time before there was a window.
    pub fn report(&mut self, problem: String) {
        self.view.error = Some(problem);
    }

    /// Lets the program look for new versions of itself. `opens_project` is whether the control thread is
    /// about to open a project, which the user should see before any question.
    pub fn enable_updates(&mut self, service: Arc<dyn UpdateService>, opens_project: bool) {
        self.updates = Updates::new(service, opens_project);
    }

    fn receive(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            self.updates.apply(&event);
            self.steps.extend(self.projects.apply(&event));
            match &event {
                AudioEvent::ProjectOpened { .. } => {
                    self.forget_project();
                    // Whoever opens a project on these pages wants to see it.
                    if matches!(self.shell.tab, Tab::Welcome | Tab::Projects) {
                        self.shell.perform(&Action::OpenTab(Tab::Edit));
                    }
                }
                // Not one that was recovered and may not exist, or has unsaved changes.
                AudioEvent::ProjectChanged(ProjectStatus {
                    path: Some(path),
                    dirty: false,
                }) => {
                    self.view.settings.remember_project(path);
                    self.recent.refresh();
                }
                AudioEvent::ProjectFailed(_) => self.recent.refresh(),
                AudioEvent::PluginLoaded { place, .. }
                    if self.adding_effect == Some(place.strip)
                        && !self.view.loaded_plugins.contains_key(place) =>
                {
                    self.adding_effect = None;
                    self.selected_effect = Some(*place);
                }
                AudioEvent::PluginLoaded { place, editor, .. }
                    if self.opening_editor == Some(*place) && *editor != EditorState::Closed =>
                {
                    self.opening_editor = None;
                    if *editor == EditorState::Unavailable {
                        self.show_plugin_params(*place);
                    }
                }
                AudioEvent::DeviceOpened {
                    backend,
                    info,
                    output,
                } if self.device_chosen => {
                    self.device_chosen = false;
                    let settings = &mut self.view.settings;
                    // Otherwise, the preferred one may only be missing today.
                    if std::mem::take(&mut self.output_chosen) {
                        settings.output_device.clone_from(output);
                    }
                    // Without the user, the rate may only be that of the clips in the project.
                    let rate = self.rate_chosen.take();
                    if rate == Some(info.sample_rate) {
                        settings.sample_rate = rate;
                    }
                    settings.audio_backend = Some(backend.label().into());
                    settings.buffer_frames = (info.buffer_size > 0).then_some(info.buffer_size);
                }
                AudioEvent::InputDeviceChanged { input, .. } if self.input_chosen => {
                    self.input_chosen = false;
                    let name = input.as_ref().map(|input| input.name.clone());
                    self.view.settings.input_device = name;
                }
                _ => {}
            }
            if let AudioEvent::ArrangementChanged(new) = &event
                && !std::mem::take(&mut self.project_opened)
            {
                let old = &self.view.arrangement;
                self.timeline.editor.arrangement_changed(old, new);
                let last = new.midi_clips.last();
                if let Some(clip) = last.filter(|clip| old.midi_clip(clip.id).is_none())
                    && self.piano_roll.take_awaited()
                {
                    self.piano_roll.open(clip, &mut self.timeline);
                    self.shell.mixer = false;
                }
                let last = new.clips.last();
                if let Some(clip) = last.filter(|clip| old.clip(clip.id).is_none()) {
                    self.browser.file_imported(&clip.source_path);
                }
            }
            if let AudioEvent::Error(_) = event {
                // It may not have been created.
                self.piano_roll.take_awaited();
            }
            self.view.apply(event);
        }
        self.view.telemetry = *self.telemetry.read();
        self.view.update_params();
        self.view.update_track_colors();

        // There is always a selected track, if there are any.
        let tracks = &self.view.arrangement.tracks;
        if !tracks
            .iter()
            .any(|track| Some(track.id) == self.selected_track)
        {
            self.selected_track = tracks.first().map(|track| track.id);
        }
        let arrangement = &self.view.arrangement;
        self.selected_bus = self
            .selected_bus
            .filter(|id| arrangement.bus(*id).is_some());
        self.select_reported_plugin();
    }

    /// Forgets everything that belongs to the last project, because another one has been opened.
    /// What was copied can still be pasted.
    fn forget_project(&mut self) {
        self.timeline.forget_project();
        self.mixer = Mixer::default();
        self.piano_roll.forget_project();
        self.selected_track = None;
        self.selected_bus = None;
        self.selected_effect = None;
        self.adding_effect = None;
        self.opening_editor = None;
        self.instrument_panels = InstrumentPanels::default();
        self.reported_place = None;
        self.view.loaded_plugins.clear();
        self.view.track_colors = TrackColors::default();
        self.project_opened = true;
    }

    /// The track or bus that gets plugins, and whose parameters are shown.
    fn selected_strip(&self) -> Option<StripId> {
        let track = self.selected_track.map(StripId::Track);
        self.selected_bus.map(StripId::Bus).or(track)
    }

    fn select(&mut self, strip: StripId) {
        match strip {
            StripId::Track(track_id) | StripId::Instrument(track_id) => {
                self.selected_track = Some(track_id);
                self.selected_bus = None;
            }
            StripId::Bus(bus_id) => self.selected_bus = Some(bus_id),
        }
    }

    /// The effect whose parameters are shown. If the selected track or bus has none, the place of the first
    /// one that it will get.
    fn selected_place(&self) -> Option<PluginPlace> {
        let strip = self.selected_strip()?;
        let arrangement = &self.view.arrangement;
        let chosen = self
            .selected_effect
            .filter(|place| place.strip == strip && arrangement.effect(*place).is_some());
        let first = arrangement.effects(strip).first();
        let first = first.map(|effect| PluginPlace::new(strip, effect.slot));
        Some(chosen.or(first).unwrap_or(strip.into()))
    }

    /// Selects the track or bus of a plugin as well.
    fn select_plugin(&mut self, place: PluginPlace) {
        self.select(place.strip);
        if place.instrument_of().is_none() {
            self.selected_effect = Some(place);
        }
    }

    /// Lets the audio thread report the parameters that are shown.
    fn select_reported_plugin(&mut self) {
        if let Some(place) = self.selected_place()
            && self.reported_place != Some(place)
        {
            self.reported_place = Some(place);
            // Not `send`, which would remove an error message.
            let _ = self.commands.send(AudioCommand::SelectPlugin { place });
        }
    }

    /// Opens the window of a plugin, or shows its parameters if it has none.
    fn open_plugin(&mut self, place: PluginPlace) -> Option<AudioCommand> {
        self.select_plugin(place);
        let plugin = self.view.loaded_plugins.get(&place);
        if plugin.is_none_or(|plugin| plugin.editor == EditorState::Unavailable) {
            self.show_plugin_params(place);
            return None;
        }
        self.opening_editor = Some(place);
        Some(AudioCommand::OpenPluginEditor { place })
    }

    fn show_plugin_params(&mut self, place: PluginPlace) {
        self.select_plugin(place);
        self.shell.plugins = true;
        self.plugin_rack.reveal();
    }

    fn send(&mut self, commands: Vec<AudioCommand>) {
        if commands.is_empty() {
            return;
        }
        self.view.error = None;
        self.last_command = Some(Instant::now());
        for command in commands {
            if matches!(command, AudioCommand::Undo | AudioCommand::Redo) {
                self.piano_roll.clear_selection();
            }
            self.projects.status.dirty |= command.changes_project();
            match &command {
                AudioCommand::AddEffect { strip, .. } => self.adding_effect = Some(*strip),
                AudioCommand::SetMidiInputPort { port } => {
                    self.view.settings.midi_input = port.clone();
                }
                AudioCommand::SetBackend(_) | AudioCommand::SetOutputDevice { .. } => {
                    self.device_chosen = true;
                    self.output_chosen = true;
                }
                AudioCommand::SetBufferSize(_) => self.device_chosen = true,
                AudioCommand::SetSampleRate(rate) => {
                    self.device_chosen = true;
                    self.rate_chosen = Some(*rate);
                }
                AudioCommand::SetInputDevice { .. } => self.input_chosen = true,
                _ => {}
            }
            self.view.preview(&command);
            if self.commands.send(command).is_err() {
                self.view.error = Some("the audio control thread has stopped".into());
            }
        }
    }

    /// Puts a WAV file on the selected track at the playhead.
    fn import(&self, path: PathBuf) -> Option<AudioCommand> {
        Some(AudioCommand::ImportClip {
            track_id: self.selected_track?,
            path,
            start_beat: self.view.playhead(),
        })
    }

    /// Adds an empty clip for notes to the selected track at the playhead. The track gets an
    /// instrument if it has none, because the clip could not be heard otherwise. Only the clip
    /// can be undone.
    fn insert_midi_clip(&mut self) -> Vec<AudioCommand> {
        let arrangement = &self.view.arrangement;
        let track = self.selected_track.and_then(|id| arrangement.track(id));
        let Some(track) = track else {
            return Vec::new();
        };
        let track_id = track.id;
        self.piano_roll.await_clip();
        let instrument = match track.instrument {
            Some(_) => None,
            None => Some(AudioCommand::SetTrackInstrument {
                track_id,
                instrument: Some(InstrumentKind::Synth),
            }),
        };
        let insert = AudioCommand::Edit(EditCommand::AddMidiClip {
            track_id,
            start_beat: arrangement.snapped(self.view.playhead()),
            length_beats: NEW_CLIP_BARS * arrangement.beats_per_bar(),
            name: arrangement.new_midi_clip_name(),
        });
        instrument.into_iter().chain([insert]).collect()
    }

    fn edit_notes(&mut self, clip_id: u64) {
        if let Some(clip) = self.view.arrangement.midi_clip(clip_id) {
            self.piano_roll.open(clip, &mut self.timeline);
            self.shell.mixer = false;
        }
    }

    /// Does something else than going on with the current project. That ends a recording, which
    /// has to be a part of the project before the user decides what to do with it.
    fn leave_project(&mut self, next: Next, commands: &mut Vec<AudioCommand>) -> Option<Step> {
        let recording = self.view.telemetry.recording;
        if recording {
            commands.push(AudioCommand::StopRecord);
        }
        self.projects.request(next, recording)
    }

    /// Carries out an action. If it takes a dialog, that is returned.
    fn perform(
        &mut self,
        ctx: &Context,
        action: Action,
        commands: &mut Vec<AudioCommand>,
    ) -> Option<Dialog> {
        self.shell.perform(&action);
        if self.shell.mixer {
            self.piano_roll.close();
        }
        let editor = &mut self.timeline.editor;
        match action {
            Action::Quit => {
                let step = self.leave_project(Next::Quit, commands);
                self.steps.extend(step);
            }
            Action::NewProject => {
                let step = self.leave_project(Next::New, commands);
                self.steps.extend(step);
            }
            Action::OpenProject => {
                let step = self.leave_project(Next::Choose, commands);
                self.steps.extend(step);
            }
            Action::OpenRecent(path) if self.recent.is_missing(&path) => {
                // Without asking about unsaved changes, because this project stays.
                self.view.error = Some(format!(
                    "{} is missing, there is no file {}. Bring it back, or remove it from the list \
                     of recent projects",
                    name_of(&path),
                    path.display()
                ));
                self.recent.refresh();
            }
            Action::ForgetProject(path) => self.view.settings.forget_project(&path),
            Action::OpenRecent(path) => {
                let step = self.leave_project(Next::Open(path), commands);
                self.steps.extend(step);
            }
            Action::SaveProject => self.steps.push(self.projects.save()),
            Action::SaveProjectAs => self.steps.push(Step::Show(Dialog::SaveProject)),
            Action::PlayPause => commands.push(if self.view.telemetry.playing {
                AudioCommand::Pause
            } else {
                AudioCommand::Play
            }),
            Action::Undo => commands.push(AudioCommand::Undo),
            Action::Redo => commands.push(AudioCommand::Redo),
            Action::SelectAllClips => editor.select_all(&self.view.arrangement),
            Action::ClearSelection => editor.clear_selection(),
            Action::Zoom(zoom) => {
                let playhead = self.view.playhead();
                self.timeline.zoom(zoom, &self.view.arrangement, playhead);
            }
            Action::JumpToStart => commands.push(self.timeline.jump(&self.view, false)),
            Action::JumpToEnd => commands.push(self.timeline.jump(&self.view, true)),
            Action::AddTrack => commands.push(AudioCommand::AddTrack),
            Action::InsertMidiClip => commands.extend(self.insert_midi_clip()),
            Action::ArmAll => {
                let tracks = &self.view.arrangement.tracks;
                let armed = !tracks.iter().all(|track| track.armed);
                let changed = tracks.iter().filter(|track| track.armed != armed);
                commands.extend(changed.map(|track| AudioCommand::SetTrackArmed {
                    track_id: track.id,
                    armed,
                }));
            }
            Action::Select(strip) => self.select(strip),
            Action::OpenPlugin(place) => commands.extend(self.open_plugin(place)),
            Action::ClosePlugin(place) => {
                commands.push(AudioCommand::ClosePluginEditor { place });
            }
            Action::ShowPluginParams(place) => self.show_plugin_params(place),
            Action::BypassEffect(place, bypass) => {
                commands.push(AudioCommand::BypassEffect { place, bypass });
            }
            Action::MoveEffect(place, index) => {
                commands.push(AudioCommand::MoveEffect { place, index });
            }
            Action::ShowInstrument(track_id) => {
                self.select(StripId::Track(track_id));
                self.instrument_panels.open(ctx, track_id);
            }
            Action::ToggleAutomation(owner) => self.timeline.automation.toggle(owner),
            Action::ShowAutomation(target) => self.timeline.automation.open(target),
            Action::ImportFile(path) => commands.extend(self.import(path)),
            Action::ScanPlugins => commands.push(AudioCommand::ScanPlugins),
            Action::LoadPlugin(plugin) => match self.selected_strip() {
                Some(StripId::Bus(_)) if plugin.is_instrument => {
                    let error = "Only tracks can have an instrument. Select a track first";
                    self.view.error = Some(error.into());
                }
                strip => commands.extend(strip.map(|strip| load_plugin(strip, plugin))),
            },
            Action::LoadPluginOn(strip, plugin) => {
                self.select(strip);
                commands.push(load_plugin(strip, plugin));
            }
            Action::UnloadPlugin(place) => commands.push(match place.instrument_of() {
                Some(track_id) => AudioCommand::SetTrackInstrument {
                    track_id,
                    instrument: None,
                },
                None => AudioCommand::RemoveEffect { place },
            }),
            Action::ImportWav => return Some(Dialog::ImportWav),
            Action::LoadSample(track_id) => return Some(Dialog::LoadSample(track_id)),
            Action::LoadScheme => return Some(Dialog::OpenScheme),
            Action::SaveScheme => return Some(Dialog::SaveScheme),
            Action::CheckForUpdates => self.updates.check_from_menu(),
            // Only change the window.
            Action::ShowAbout
            | Action::ShowSchemeEditor
            | Action::OpenTab(_)
            | Action::CloseEdit
            | Action::Toggle(_) => {}
        }
        None
    }

    /// Shows the whole window and carries out what the user does. Returns the dialog that this
    /// takes, if any. The answer goes to [`file_chosen`](Self::file_chosen).
    fn show(&mut self, ui: &mut Ui) -> Option<Dialog> {
        self.receive();
        self.apply_settings(ui.ctx());
        let lists_projects = matches!(self.shell.tab, Tab::Welcome | Tab::Projects);
        let recent = &self.view.settings.recent_projects;
        self.recent.update(recent, lists_projects);
        let mut commands = Vec::new();
        let mut actions = pressed_keys(ui, &self.shell);
        if ui.input(|input| input.viewport().close_requested()) && !self.projects.quitting {
            // The same as quitting in any other way, which may lead to a question.
            ui.send_viewport_cmd(ViewportCommand::CancelClose);
            actions.push(Action::Quit);
        }
        self.timeline.editor.keys_are_for_notes &= self.piano_roll.is_open();
        if self.timeline.editor.keys_are_for_notes {
            // The piano roll selects all notes with the same keys.
            actions.retain(|action| *action != Action::SelectAllClips);
        }

        let has_selection = self.timeline.editor.has_selection(&self.view.arrangement);
        let bar = Frame::new()
            .fill(colors().shell)
            .inner_margin(Margin::symmetric(4, 0));
        Panel::top("menus")
            .exact_size(shell::MENU_HEIGHT)
            .show_separator_line(false)
            .frame(bar)
            .show(ui, |ui| {
                let (shell, view, recent) = (&self.shell, &self.view, &self.recent);
                shell::show_menus(ui, shell, view, recent, has_selection, &mut actions);
            });
        Panel::top("tabs")
            .exact_size(shell::TABS_HEIGHT)
            .frame(bar.inner_margin(Margin::symmetric(2, 0)))
            .show(ui, |ui| {
                shell::show_tabs(ui, &self.shell, &self.view, &mut actions);
            });
        if self.shell.tab == Tab::Edit {
            Panel::bottom("transport")
                .exact_size(transport::HEIGHT)
                .frame(bar.fill(colors().panel))
                .show(ui, |ui| {
                    let selection = self.timeline.editor.time_selection;
                    let hint = &mut self.record_hint;
                    transport::show(ui, &self.view, selection, hint, &mut commands);
                });
            open_plugins::show(ui, &self.view, &mut commands);
            if self.shell.mixer {
                Panel::bottom("mixer")
                    .exact_size(mixer::height(ui.available_height(), &self.view.arrangement))
                    .frame(Frame::new().fill(colors().timeline))
                    .show(ui, |ui| {
                        let selected = self.selected_bus.map(StripId::Bus);
                        self.mixer.show(
                            ui,
                            &self.view,
                            selected.or(self.selected_track.map(StripId::Track)),
                            &self.timeline.automation,
                            &mut actions,
                            &mut commands,
                        );
                    });
            }
        }
        self.show_error(ui);
        match self.shell.tab {
            Tab::Edit => self.show_edit(ui, has_selection, &mut actions, &mut commands),
            Tab::Settings => {
                let folders = settings_page::Folders {
                    audio: self.browser.audio_folder(),
                    project: self.projects.status.path.as_deref(),
                    program: self.folders.as_ref(),
                };
                settings_page::show(
                    ui,
                    &mut self.settings_category,
                    &mut self.view,
                    &mut self.updates,
                    folders,
                    &mut actions,
                    &mut commands,
                );
            }
            Tab::Welcome => {
                let frame = Frame::new().fill(colors().panel);
                CentralPanel::default().frame(frame).show(ui, |ui| {
                    let (status, files) = (&self.projects.status, &self.recent);
                    let view = &mut self.view;
                    welcome::show(ui, status, files, view, &mut actions, &mut commands);
                });
            }
            Tab::Projects => {
                CentralPanel::default().show(ui, |ui| {
                    let (status, files) = (&self.projects.status, &self.recent);
                    let recent = &self.view.settings.recent_projects;
                    projects::show_page(ui, status, recent, files, &mut actions);
                });
            }
        }
        self.show_windows(ui, &mut actions, &mut commands);

        let mut dialog = None;
        for action in actions {
            dialog = self.perform(ui.ctx(), action, &mut commands).or(dialog);
        }
        self.show_updates(ui);
        // Not many times while a slider is moved.
        if !ui.input(|input| input.pointer.any_down()) {
            self.save_settings();
        }
        self.steps.extend(self.projects.show(ui));
        self.make_way_for_questions(ui);
        self.send(commands);
        for step in std::mem::take(&mut self.steps) {
            match step {
                Step::Send(command) => self.send(vec![command]),
                Step::Show(wanted) => dialog = Some(wanted),
                Step::Quit { decided } => {
                    self.projects.quitting = true;
                    self.save_settings();
                    if decided {
                        self.send(vec![AudioCommand::CloseProject]);
                    }
                    ui.send_viewport_cmd(ViewportCommand::Close);
                }
                Step::Install => self.updates.install(),
            }
        }
        let title = self.projects.title();
        if self.title != title {
            ui.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }
        let waiting = self
            .last_command
            .is_some_and(|sent| sent.elapsed() < RESPONSE_TIME);
        if self.view.telemetry.playing || waiting {
            ui.ctx().request_repaint();
        } else {
            ui.ctx().request_repaint_after(IDLE_REFRESH);
        }
        dialog
    }

    /// Shows what there is to know about updates, unless something else is more important.
    fn show_updates(&mut self, ui: &Ui) {
        let is_free = !self.view.telemetry.recording && !self.projects.is_busy();
        let settings = &mut self.view.settings.updates;
        let wish = self
            .updates
            .show(ui, settings, &self.projects.status, is_free);
        self.steps.extend(wish.map(|wish| match wish {
            updates::Wish::Install => Step::Install,
            updates::Wish::SaveAndInstall => self.projects.save_first(Next::Install),
            // The user has decided about the changes before.
            updates::Wish::Quit => Step::Quit { decided: true },
        }));
    }

    /// Sends the windows of plugins behind this one while there is a question, which they may cover.
    fn make_way_for_questions(&mut self, ui: &Ui) {
        let is_open = open_plugins::open_editors(&self.view).next().is_some();
        let in_front = !(is_open && has_question(ui));
        if self.editors_in_front != in_front {
            self.editors_in_front = in_front;
            // Not `send`, which would remove an error message.
            let command = AudioCommand::KeepEditorsInFront(in_front);
            let _ = self.commands.send(command);
        }
    }

    /// Goes on after a dialog. `path` is what the user has chosen, if anything.
    fn file_chosen(&mut self, dialog: Dialog, path: Option<PathBuf>) {
        let command = match dialog {
            Dialog::ImportWav => path.and_then(|path| self.import(path)),
            Dialog::LoadSample(track_id) => {
                path.map(|path| AudioCommand::LoadSample { track_id, path })
            }
            Dialog::OpenScheme | Dialog::SaveScheme => {
                let result = match path {
                    Some(path) if dialog == Dialog::OpenScheme => {
                        Scheme::load(&path).map(|scheme| self.view.settings.customize(scheme))
                    }
                    Some(path) => with_extension(path, SCHEME_EXTENSION)
                        .and_then(|path| self.view.settings.scheme().save(&path)),
                    None => Ok(()),
                };
                if let Err(error) = result {
                    self.view.error = Some(error);
                }
                return;
            }
            Dialog::OpenProject | Dialog::SaveProject => {
                match self.projects.file_chosen(dialog, path) {
                    // Carried out with the next frame.
                    Ok(step) => self.steps.extend(step),
                    Err(error) => self.view.error = Some(error),
                }
                return;
            }
        };
        self.send(command.into_iter().collect());
    }

    /// Saves the settings if they have changed, and tells the control thread what it needs to know.
    fn save_settings(&mut self) {
        let settings = &self.view.settings;
        let preferences = settings.preferences();
        if self.sent_preferences != preferences {
            self.sent_preferences = preferences;
            // Not `send`, which would remove an error message.
            let _ = self
                .commands
                .send(AudioCommand::SetPreferences(preferences));
        }
        if self.saved_settings != *settings {
            // Also if that fails. Trying it again with every frame would not help.
            self.saved_settings = settings.clone();
            if let Some(folders) = &self.folders
                && let Err(error) = settings.save(&folders.settings_file())
            {
                self.view.error = Some(format!("Could not save the settings: {error}"));
            }
        }
    }

    /// Adjusts the look of egui to the settings if they have changed. Everything else reads
    /// them when it is drawn.
    fn apply_settings(&mut self, ctx: &Context) {
        let settings = &self.view.settings;
        let scheme = settings.scheme();
        if self.applied_settings.scheme() != scheme {
            theme::apply(ctx, &scheme);
        }
        if self.applied_settings.display_scale != settings.display_scale {
            ctx.set_zoom_factor(settings.display_scale as f32 / 100.0);
        }
        self.applied_settings = settings.clone();
    }

    fn show_error(&mut self, ui: &mut Ui) {
        let mut dismissed = false;
        if let Some(error) = &self.view.error {
            let frame = Frame::new()
                .fill(colors().error_fill)
                .inner_margin(Margin::symmetric(8, 4));
            Panel::bottom("error").frame(frame).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    dismissed = ui.small_button("Dismiss").clicked();
                    ui.colored_label(colors().error_text, error);
                });
            });
        }
        if dismissed {
            self.view.error = None;
        }
    }

    /// The tab of the edit: the timeline with the panels next to it.
    fn show_edit(
        &mut self,
        ui: &mut Ui,
        has_selection: bool,
        actions: &mut Vec<Action>,
        commands: &mut Vec<AudioCommand>,
    ) {
        let side = Frame::new().fill(colors().shell);
        if self.shell.left {
            Panel::left("left panel")
                .exact_size(left_panel::WIDTH)
                .resizable(false)
                .frame(side)
                .show(ui, |ui| {
                    self.left_panel.show(
                        ui,
                        &self.shell,
                        &self.view,
                        self.browser.audio_folder(),
                        has_selection,
                        actions,
                    );
                });
        }
        // In a small window, there is only room for one of the panels on the right.
        let room = ui.available_width() - browser::WIDTH - plugin_rack::WIDTH;
        if self.shell.browser && (!self.shell.plugins || room >= MIN_TIMELINE_WIDTH) {
            Panel::right("browser")
                .exact_size(browser::WIDTH)
                .resizable(false)
                .frame(side.fill(colors().panel))
                .show(ui, |ui| {
                    let track = self.selected_track;
                    self.browser
                        .show(ui, &self.shell, &self.view, track, actions);
                });
        }
        if self.shell.plugins {
            let selected = self.selected_place();
            Panel::right("plugins")
                .exact_size(plugin_rack::WIDTH)
                .resizable(false)
                .frame(side.fill(colors().panel))
                .show(ui, |ui| {
                    let view = &mut self.view;
                    self.plugin_rack.show(ui, view, selected, actions, commands);
                });
        }
        if self.piano_roll.is_open() {
            Panel::bottom("piano roll panel")
                .exact_size(piano_roll::height(ui.available_height()))
                .show_separator_line(false)
                .frame(Frame::new())
                .show(ui, |ui| {
                    let timeline = &mut self.timeline;
                    self.piano_roll.show(ui, &self.view, timeline, commands);
                });
        }
        Panel::top("toolbar")
            .exact_size(TOOLBAR_HEIGHT)
            .frame(
                side.fill(colors().panel)
                    .inner_margin(Margin::symmetric(8, 0)),
            )
            .show(ui, |ui| {
                toolbar::show(ui, &self.view, &mut self.timeline.follow, actions, commands);
            });
        let request = CentralPanel::default()
            .frame(Frame::new())
            .show(ui, |ui| {
                self.timeline
                    .show(ui, &self.view, self.selected_track, commands)
            })
            .inner;
        match request {
            Some(timeline::Request::SelectTrack(track_id)) => {
                self.select(StripId::Track(track_id));
            }
            Some(timeline::Request::Do(action)) => actions.push(action),
            Some(timeline::Request::ShowInstrument(track_id)) => {
                actions.push(Action::ShowInstrument(track_id));
            }
            Some(timeline::Request::EditNotes { track_id, clip_id }) => {
                self.select(StripId::Track(track_id));
                self.edit_notes(clip_id);
            }
            None => {}
        }
    }

    /// What floats above everything else.
    fn show_windows(
        &mut self,
        ui: &mut Ui,
        actions: &mut Vec<Action>,
        commands: &mut Vec<AudioCommand>,
    ) {
        if self.shell.tab == Tab::Edit {
            let panels = &mut self.instrument_panels;
            panels.show(ui, &self.view, actions, commands);
        }
        Window::new("Audio device")
            .open(&mut self.shell.device)
            .collapsible(false)
            .resizable(false)
            .show(ui.ctx(), |ui| {
                device_panel::show(ui, &mut self.view, commands);
            });
        let is_open = &mut self.shell.scheme_editor;
        scheme_editor::show(ui, is_open, &mut self.view.settings, actions);
        if self.shell.about {
            self.shell.about = shell::show_about(ui);
        }
    }
}

/// Instruments go to their own place on the track.
fn load_plugin(strip: StripId, plugin: PluginDescriptor) -> AudioCommand {
    match strip {
        StripId::Track(track_id) | StripId::Instrument(track_id) if plugin.is_instrument => {
            AudioCommand::SetInstrumentPlugin { track_id, plugin }
        }
        StripId::Instrument(track_id) => AudioCommand::SetInstrumentPlugin { track_id, plugin },
        StripId::Track(_) | StripId::Bus(_) => AudioCommand::AddEffect { strip, plugin },
    }
}

impl ViewState {
    /// The position in beats.
    pub fn playhead(&self) -> f64 {
        let Telemetry {
            position,
            sample_rate,
            ..
        } = self.telemetry;
        samples_to_beats(position, self.arrangement.bpm, sample_rate)
    }

    /// The plugins that the last scan has found: either the instruments or the effects.
    pub fn plugins_of_kind(&self, is_instrument: bool) -> Vec<&PluginDescriptor> {
        let found = self.plugins.iter().flat_map(|found| &found.plugins);
        found
            .filter(|plugin| plugin.is_instrument == is_instrument)
            .collect()
    }

    /// Whether something is being recorded to a track right now.
    pub fn is_recorded(&self, track: &Track) -> bool {
        let midi = track.takes_midi() && self.open_midi_port.is_some();
        let audio = track.takes_audio() && self.input.is_some();
        self.telemetry.recording && (midi || audio)
    }

    /// How many input channels the driver of the output has, if the audio input has to come from it. Then
    /// there is no input to choose.
    pub fn driver_inputs(&self) -> Option<u16> {
        self.device
            .as_ref()
            .and_then(|(_, info)| info.driver_inputs)
    }

    /// How long it takes from the audio input to the output, in milliseconds.
    pub fn estimated_input_latency_ms(&self) -> f32 {
        let input = self.input.as_ref().map_or(0, |input| input.buffer_frames);
        let telemetry = &self.telemetry;
        estimated_latency_ms(input, telemetry.buffer_frames, telemetry.sample_rate)
    }

    /// The colour of the clips on a track.
    pub fn clip_color(&self, track_id: u64) -> Color32 {
        if self.settings.link_clip_colors {
            self.track_colors.get(track_id)
        } else {
            colors().highlight
        }
    }

    /// What is behind the clips on a track.
    pub fn lane_color(&self, track_id: u64) -> Color32 {
        let lane = colors().lane;
        if self.settings.colored_lanes {
            lane.lerp_to_gamma(self.track_colors.get(track_id), 0.12)
        } else {
            lane
        }
    }

    fn update_track_colors(&mut self) {
        let automatic = self.settings.auto_track_colors;
        self.track_colors
            .update(&self.arrangement.tracks, automatic);
    }

    /// Shows the parameter values that the audio thread reports. It only does so for the
    /// first ones of one plugin. The others keep the value that the user last set.
    fn update_params(&mut self) {
        let place = self.telemetry.plugin_place;
        if let Some(plugin) = place.and_then(|place| self.loaded_plugins.get_mut(&place)) {
            for (param, value) in plugin.params.iter_mut().zip(self.telemetry.params.values()) {
                param.current = *value;
            }
        }
    }

    /// Shows the effect of a command at once, so that sliders and clips follow the pointer
    /// without a delay. The control thread confirms it with an event.
    fn preview(&mut self, command: &AudioCommand) {
        let arrangement = &mut self.arrangement;
        match *command {
            // New clips and buses have to wait for the control thread, which decides on their
            // IDs. If a command fails here, it will fail there as well, and be reported.
            AudioCommand::Edit(ref command) if !command.creates_clips() => {
                let _ = command.apply(arrangement);
            }
            AudioCommand::SetTrackGain { track_id, gain } => {
                if let Some(track) = arrangement.track_mut(track_id) {
                    track.set_gain(gain);
                }
            }
            AudioCommand::SetTrackPan { track_id, pan } => {
                if let Some(track) = arrangement.track_mut(track_id) {
                    track.set_pan(pan);
                }
            }
            AudioCommand::SetTrackMute { track_id, mute } => {
                if let Some(track) = arrangement.track_mut(track_id) {
                    track.mute = mute;
                }
            }
            AudioCommand::SetTrackSolo { track_id, solo } => {
                if let Some(track) = arrangement.track_mut(track_id) {
                    track.solo = solo;
                }
            }
            AudioCommand::SetTrackArmed { track_id, armed } => {
                if let Some(track) = arrangement.track_mut(track_id) {
                    track.set_armed(armed);
                }
            }
            AudioCommand::SetTrackInputSource { track_id, source } => {
                if let Some(track) = arrangement.track_mut(track_id) {
                    track.set_input_source(source);
                }
            }
            AudioCommand::SetTrackMonitor { track_id, monitor } => {
                if let Some(track) = arrangement.track_mut(track_id) {
                    track.monitor = monitor;
                }
            }
            AudioCommand::SetTrackHeight { track_id, height } => {
                if let Some(track) = arrangement.track_mut(track_id) {
                    track.set_height(height);
                }
            }
            AudioCommand::SetTrackInstrument {
                track_id,
                instrument,
            } => {
                arrangement.set_instrument(track_id, instrument);
            }
            AudioCommand::SetInstrumentParam {
                track_id,
                param_id,
                value,
            } => {
                if let Some(track) = arrangement.track_mut(track_id) {
                    track.set_instrument_param(param_id, value);
                }
            }
            AudioCommand::RemoveEffect { place } => {
                arrangement.remove_effect(place);
                self.loaded_plugins.remove(&place);
            }
            AudioCommand::BypassEffect { place, bypass } => {
                arrangement.set_bypass(place, bypass);
            }
            AudioCommand::MoveEffect { place, index } => {
                arrangement.move_effect(place, index);
            }
            AudioCommand::SetPluginParam {
                place,
                param_id,
                value,
            } => {
                let plugin = self.loaded_plugins.get_mut(&place);
                let mut params = plugin.into_iter().flat_map(|plugin| &mut plugin.params);
                if let Some(param) = params.find(|param| param.id == param_id) {
                    param.current = value;
                }
            }
            AudioCommand::ClosePluginEditor { place } => {
                if let Some(plugin) = self.loaded_plugins.get_mut(&place)
                    && plugin.editor == EditorState::Open
                {
                    plugin.editor = EditorState::Closed;
                }
            }
            AudioCommand::SetMasterGain(gain) => arrangement.master.set_gain(gain),
            AudioCommand::SetLimiter(on) => arrangement.master.limiter = on,
            AudioCommand::RemoveBus { bus_id } => {
                arrangement.remove_bus(bus_id);
            }
            AudioCommand::RenameBus { bus_id, ref name } => {
                if let Some(bus) = arrangement.bus_mut(bus_id) {
                    bus.set_name(name);
                }
            }
            AudioCommand::SetBusGain { bus_id, gain_db } => {
                if let Some(bus) = arrangement.bus_mut(bus_id) {
                    bus.set_gain_db(gain_db);
                }
            }
            AudioCommand::SetBusPan { bus_id, pan } => {
                if let Some(bus) = arrangement.bus_mut(bus_id) {
                    bus.set_pan(pan);
                }
            }
            AudioCommand::SetBusMute { bus_id, mute } => {
                if let Some(bus) = arrangement.bus_mut(bus_id) {
                    bus.mute = mute;
                }
            }
            AudioCommand::SetBusSolo { bus_id, solo } => {
                if let Some(bus) = arrangement.bus_mut(bus_id) {
                    bus.solo = solo;
                }
            }
            AudioCommand::AddSend { track_id, bus_id } => {
                let _ = arrangement.add_send(track_id, bus_id);
            }
            AudioCommand::SetSend {
                track_id,
                bus_id,
                level_db,
                enabled,
            } => arrangement.set_send(track_id, bus_id, level_db, enabled),
            AudioCommand::RemoveSend { track_id, bus_id } => {
                arrangement.remove_send(track_id, bus_id);
            }
            _ => {}
        }
    }

    fn apply(&mut self, event: AudioEvent) {
        match event {
            AudioEvent::DeviceOpened {
                backend,
                info,
                output,
            } => {
                if self.device.as_ref().is_some_and(|(old, _)| *old != backend) {
                    // The new ones follow, and until then nobody should choose one of these.
                    self.outputs.clear();
                }
                self.device = Some((backend, info));
                self.output = output;
            }
            AudioEvent::OutputDevicesListed(outputs) => self.outputs = outputs,
            AudioEvent::InputDeviceChanged { input, problem } => {
                (self.input, self.input_problem) = (input, problem);
            }
            AudioEvent::InputDevicesListed(inputs) => self.inputs = inputs,
            AudioEvent::ArrangementChanged(arrangement) => self.arrangement = arrangement,
            AudioEvent::HistoryChanged { can_undo, can_redo } => {
                (self.can_undo, self.can_redo) = (can_undo, can_redo);
            }
            AudioEvent::MidiInputsChanged { ports, open } => {
                (self.midi_ports, self.open_midi_port) = (ports, open);
            }
            AudioEvent::PluginScanProgress { done, total } => self.scan = Some((done, total)),
            AudioEvent::PluginsScanned {
                plugins,
                skipped,
                missing,
            } => {
                self.scan = None;
                self.plugins = Some(FoundPlugins {
                    plugins,
                    skipped,
                    missing,
                });
            }
            AudioEvent::PluginLoaded {
                place,
                descriptor,
                params,
                editor,
                latency,
            } => {
                let plugin = LoadedPlugin {
                    descriptor,
                    params,
                    editor,
                    latency,
                };
                self.loaded_plugins.insert(place, plugin);
            }
            AudioEvent::PluginUnloaded { place } => {
                self.loaded_plugins.remove(&place);
            }
            AudioEvent::ProjectFailed(error) | AudioEvent::Error(error) => self.error = Some(error),
            // See `Projects`.
            AudioEvent::ProjectOpened { .. }
            | AudioEvent::ProjectSaved
            | AudioEvent::ProjectChanged(_)
            | AudioEvent::RecoveryFound(_) => {}
        }
    }
}

impl eframe::App for RustyStudioApp {
    /// What is behind the panels, which can be seen for a moment while the window gets larger.
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        visuals.panel_fill.to_normalized_gamma_f32()
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let Some(wanted) = self.show(ui) else {
            return;
        };
        // The window waits for the dialog, but audio plays on.
        let dialog = rfd::FileDialog::new().set_parent(frame);
        let projects = |dialog: rfd::FileDialog| {
            let dialog = dialog.add_filter("RustyStudio project", &[PROJECT_EXTENSION]);
            // Begins where the current project is.
            let path = self.projects.status.path.as_deref();
            match path.and_then(|path| path.parent()) {
                Some(folder) => dialog.set_directory(folder),
                None => dialog,
            }
        };
        let schemes = |dialog: rfd::FileDialog| {
            dialog.add_filter("RustyStudio colour scheme", &[SCHEME_EXTENSION])
        };
        let path = match wanted {
            Dialog::ImportWav | Dialog::LoadSample(_) => {
                dialog.add_filter("WAV audio", &["wav"]).pick_file()
            }
            Dialog::OpenProject => projects(dialog).pick_file(),
            Dialog::SaveProject => {
                let name = format!("{}.{PROJECT_EXTENSION}", self.projects.status.name());
                projects(dialog).set_file_name(name).save_file()
            }
            Dialog::OpenScheme => schemes(dialog).pick_file(),
            Dialog::SaveScheme => {
                let name = self.view.settings.color_scheme.label();
                let name = format!("{name}.{SCHEME_EXTENSION}");
                schemes(dialog).set_file_name(name).save_file()
            }
        };
        self.file_chosen(wanted, path);
        ui.request_repaint();
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod window_tests;
