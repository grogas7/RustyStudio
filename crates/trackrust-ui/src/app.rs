//! The application window.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use egui::{CentralPanel, Color32, Context, Frame, Margin, Panel, Ui, ViewportCommand, Window};
use trackrust_core::arrangement::{Arrangement, samples_to_beats};
use trackrust_core::edit::EditCommand;
use trackrust_core::instrument::InstrumentRef;
use trackrust_core::message::{
    AudioCommand, AudioEvent, BackendKind, CommandSender, DeviceInfo, EventReceiver, Telemetry,
    TelemetryReader,
};
use trackrust_core::mixer::StripId;
use trackrust_core::plugin::{
    EditorState, ParamInfo, PluginDescriptor, SkippedPlugin, plugin_folders,
};

use crate::action::{Action, pressed_keys};
use crate::browser::{self, Browser};
use crate::left_panel::{self, LeftPanel};
use crate::mixer::{self, Mixer};
use crate::piano_roll::{self, PianoRoll};
use crate::settings::{Settings, TrackColors};
use crate::settings_page::{self, Category};
use crate::shell::{self, Shell, Tab};
use crate::theme::{self, colors};
use crate::timeline::{self, Timeline};
use crate::{device_panel, plugin_panel, toolbar, transport};

/// How often to look for telemetry and events while nothing is moving.
const IDLE_REFRESH: Duration = Duration::from_millis(100);

/// How long to look for the result of a command all the time, so that it shows at once.
const RESPONSE_TIME: Duration = Duration::from_millis(250);

const TOOLBAR_HEIGHT: f32 = 32.0;

/// How long a new clip for notes is.
const NEW_CLIP_BARS: f64 = 4.0;

pub struct TrackRustApp {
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
    /// Keeps its place and goes on working while another tab is open.
    timeline: Timeline,
    mixer: Mixer,
    /// In the place of the mixer, so only one of them is open at a time.
    piano_roll: PianoRoll,
    record_hint: transport::RecordHint,
    /// Imported files go to this track.
    selected_track: Option<u64>,
    plugin_window: Option<PluginWindow>,
    /// The track or bus whose plugin parameters the audio thread reports.
    reported_strip: Option<StripId>,
    last_command: Option<Instant>,
}

/// Whose plugin the plugin window shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PluginWindow {
    /// Follows the selection.
    SelectedTrack,
    Bus(u64),
}

/// Everything the panels display.
#[derive(Default)]
pub(crate) struct ViewState {
    pub telemetry: Telemetry,
    pub device: Option<(BackendKind, DeviceInfo)>,
    /// A copy of the control thread's arrangement.
    pub arrangement: Arrangement,
    pub can_undo: bool,
    pub can_redo: bool,
    /// The result of the last scan.
    pub plugins: Option<(Vec<PluginDescriptor>, Vec<SkippedPlugin>)>,
    /// The files that a running scan has finished, and all files.
    pub scan: Option<(usize, usize)>,
    /// The plugin of each track and bus that has one.
    pub loaded_plugins: BTreeMap<StripId, LoadedPlugin>,
    /// Where a scan looks for plugins.
    pub plugin_folders: Vec<PathBuf>,
    pub settings: Settings,
    pub track_colors: TrackColors,
    /// The names of all MIDI inputs, and of the one that is open.
    pub midi_ports: Vec<String>,
    pub open_midi_port: Option<String>,
    pub error: Option<String>,
}

/// A plugin in use.
pub(crate) struct LoadedPlugin {
    pub descriptor: PluginDescriptor,
    pub params: Vec<ParamInfo>,
    pub editor: EditorState,
}

impl TrackRustApp {
    pub fn new(commands: CommandSender, events: EventReceiver, telemetry: TelemetryReader) -> Self {
        Self {
            commands,
            events,
            telemetry,
            view: ViewState {
                plugin_folders: plugin_folders(),
                ..ViewState::default()
            },
            shell: Shell::default(),
            left_panel: LeftPanel::default(),
            browser: Browser::default(),
            settings_category: Category::default(),
            applied_settings: Settings::default(),
            timeline: Timeline::default(),
            mixer: Mixer::default(),
            piano_roll: PianoRoll::default(),
            record_hint: transport::RecordHint::default(),
            selected_track: None,
            plugin_window: None,
            reported_strip: None,
            last_command: None,
        }
    }

    /// Applies the look of the application. To be called once, before the first frame.
    pub fn set_up(ctx: &Context) {
        theme::apply(ctx, Settings::default().color_scheme);
        // These keys zoom the timeline, not the text.
        ctx.options_mut(|options| options.zoom_with_keyboard = false);
    }

    fn receive(&mut self) {
        for event in self.events.try_iter() {
            if let AudioEvent::ArrangementChanged(new) = &event {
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
        self.select_reported_strip();
    }

    /// The track or bus whose plugin the plugin window shows, if it is open.
    fn shown_strip(&self) -> Option<StripId> {
        match self.plugin_window? {
            PluginWindow::SelectedTrack => self.selected_track.map(StripId::Track),
            PluginWindow::Bus(bus_id) => Some(StripId::Bus(bus_id)),
        }
    }

    /// Lets the audio thread report the parameters that are shown.
    fn select_reported_strip(&mut self) {
        let selected = self.selected_track.map(StripId::Track);
        if let Some(strip) = self.shown_strip().or(selected)
            && self.reported_strip != Some(strip)
        {
            self.reported_strip = Some(strip);
            // Not `send`, which would remove an error message.
            let _ = self.commands.send(AudioCommand::SelectStrip { strip });
        }
    }

    fn show_plugins(&mut self, strip: StripId) {
        self.plugin_window = Some(match strip {
            StripId::Track(track_id) => {
                self.selected_track = Some(track_id);
                PluginWindow::SelectedTrack
            }
            StripId::Bus(bus_id) => PluginWindow::Bus(bus_id),
        });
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
                instrument: Some(InstrumentRef::TestSynth),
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

    /// Carries out an action, or returns it if it takes a dialog.
    fn perform(
        &mut self,
        ctx: &Context,
        action: Action,
        commands: &mut Vec<AudioCommand>,
    ) -> Option<Action> {
        self.shell.perform(&action);
        if self.shell.mixer {
            self.piano_roll.close();
        }
        let editor = &mut self.timeline.editor;
        match action {
            Action::Quit => ctx.send_viewport_cmd(ViewportCommand::Close),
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
            Action::SelectTrack(track_id) => self.selected_track = Some(track_id),
            Action::ShowPlugins(strip) => self.show_plugins(strip),
            Action::ToggleAutomation(owner) => self.timeline.automation.toggle(owner),
            Action::ShowAutomation(target) => self.timeline.automation.open(target),
            Action::ImportFile(path) => commands.extend(self.import(path)),
            Action::ScanPlugins => commands.push(AudioCommand::ScanPlugins),
            Action::LoadPlugin(plugin) => commands.extend(
                self.selected_track
                    .map(|track_id| AudioCommand::SetTrackPlugin { track_id, plugin }),
            ),
            Action::ImportWav => return Some(action),
            // Only change the window.
            Action::ShowAbout | Action::OpenTab(_) | Action::CloseEdit | Action::Toggle(_) => {}
        }
        None
    }

    /// Shows the whole window and carries out what the user does. Returns whether the user
    /// wants to choose a WAV file, which takes the actual window.
    fn show(&mut self, ui: &mut Ui) -> bool {
        self.receive();
        self.apply_settings(ui.ctx());
        let mut commands = Vec::new();
        let mut actions = pressed_keys(ui, &self.shell);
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
                let (shell, view) = (&self.shell, &self.view);
                shell::show_menus(ui, shell, view, has_selection, &mut actions);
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
            if self.shell.mixer {
                Panel::bottom("mixer")
                    .exact_size(mixer::height(ui.available_height()))
                    .frame(Frame::new().fill(colors().timeline))
                    .show(ui, |ui| {
                        self.mixer.show(
                            ui,
                            &self.view,
                            self.selected_track,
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
                let category = &mut self.settings_category;
                settings_page::show(ui, category, &mut self.view, &self.browser, &mut commands);
            }
            Tab::Welcome | Tab::Projects => {
                CentralPanel::default().show(ui, |ui| match self.shell.tab {
                    Tab::Welcome => shell::show_welcome(ui, &mut actions),
                    _ => shell::show_projects(ui),
                });
            }
        }
        self.show_windows(ui, &mut actions, &mut commands);

        let mut choose_file = false;
        for action in actions {
            if self.perform(ui.ctx(), action, &mut commands).is_some() {
                choose_file = true;
            }
        }
        self.send(commands);
        let waiting = self
            .last_command
            .is_some_and(|sent| sent.elapsed() < RESPONSE_TIME);
        if self.view.telemetry.playing || waiting {
            ui.ctx().request_repaint();
        } else {
            ui.ctx().request_repaint_after(IDLE_REFRESH);
        }
        choose_file
    }

    /// Adjusts the look of egui to the settings if they have changed. Everything else reads
    /// them when it is drawn.
    fn apply_settings(&mut self, ctx: &Context) {
        let settings = &self.view.settings;
        if self.applied_settings.color_scheme != settings.color_scheme {
            theme::apply(ctx, settings.color_scheme);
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
        if self.shell.browser {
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
            Some(timeline::Request::SelectTrack(track_id)) => self.selected_track = Some(track_id),
            Some(timeline::Request::ShowPlugins(track_id)) => {
                self.show_plugins(StripId::Track(track_id));
            }
            Some(timeline::Request::EditNotes { track_id, clip_id }) => {
                self.selected_track = Some(track_id);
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
        if self.shell.tab == Tab::Edit && self.plugin_window.is_some() {
            let mixer = self.shell.mixer;
            let open = self.shown_strip().is_some_and(|strip| {
                plugin_panel::show(ui, &mut self.view, strip, mixer, actions, commands)
            });
            self.plugin_window = self.plugin_window.filter(|_| open);
        }
        Window::new("Audio device")
            .open(&mut self.shell.device)
            .collapsible(false)
            .resizable(false)
            .show(ui.ctx(), |ui| device_panel::show(ui, &self.view, commands));
        if self.shell.about {
            self.shell.about = shell::show_about(ui);
        }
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
        let strip = self.telemetry.plugin_strip;
        if let Some(plugin) = strip.and_then(|strip| self.loaded_plugins.get_mut(&strip)) {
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
                    track.armed = armed;
                }
            }
            AudioCommand::SetTrackInstrument {
                track_id,
                instrument,
            } => {
                if let Some(track) = arrangement.track_mut(track_id) {
                    track.instrument = instrument;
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
            AudioEvent::DeviceOpened { backend, info } => self.device = Some((backend, info)),
            AudioEvent::ArrangementChanged(arrangement) => self.arrangement = arrangement,
            AudioEvent::HistoryChanged { can_undo, can_redo } => {
                (self.can_undo, self.can_redo) = (can_undo, can_redo);
            }
            AudioEvent::MidiInputsChanged { ports, open } => {
                (self.midi_ports, self.open_midi_port) = (ports, open);
            }
            AudioEvent::PluginScanProgress { done, total } => self.scan = Some((done, total)),
            AudioEvent::PluginsScanned { plugins, skipped } => {
                self.scan = None;
                self.plugins = Some((plugins, skipped));
            }
            AudioEvent::PluginLoaded {
                strip,
                descriptor,
                params,
                editor,
            } => {
                let plugin = LoadedPlugin {
                    descriptor,
                    params,
                    editor,
                };
                self.loaded_plugins.insert(strip, plugin);
            }
            AudioEvent::PluginUnloaded { strip } => {
                self.loaded_plugins.remove(&strip);
            }
            AudioEvent::Error(error) => self.error = Some(error),
        }
    }
}

impl eframe::App for TrackRustApp {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        if self.show(ui) {
            // The window waits for the dialog, but audio plays on.
            let path = rfd::FileDialog::new()
                .set_parent(frame)
                .add_filter("WAV audio", &["wav"])
                .pick_file();
            let command = path.and_then(|path| self.import(path));
            self.send(command.into_iter().collect());
        }
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod window_tests;
