//! The application window.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use egui::{CentralPanel, Color32, Frame, Margin, Panel, Ui, Window};
use trackrust_core::arrangement::{Arrangement, samples_to_beats};
use trackrust_core::message::{
    AudioCommand, AudioEvent, BackendKind, CommandSender, DeviceInfo, EventReceiver, Telemetry,
    TelemetryReader,
};
use trackrust_core::plugin::{EditorState, ParamInfo, PluginDescriptor, SkippedPlugin};

use crate::timeline::{self, Timeline};
use crate::{device_panel, plugin_panel, theme, toolbar, transport};

/// How often to look for telemetry and events while nothing is moving.
const IDLE_REFRESH: Duration = Duration::from_millis(100);

/// How long to look for the result of a command all the time, so that it shows at once.
const RESPONSE_TIME: Duration = Duration::from_millis(250);

const TOOLBAR_HEIGHT: f32 = 36.0;

pub struct TrackRustApp {
    commands: CommandSender,
    events: EventReceiver,
    telemetry: TelemetryReader,
    view: ViewState,
    timeline: Timeline,
    /// Imported files go to this track, and the plugin window belongs to it.
    selected_track: Option<u64>,
    show_plugins: bool,
    show_device: bool,
    last_command: Option<Instant>,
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
    /// The plugin of each track that has one.
    pub track_plugins: BTreeMap<u64, LoadedPlugin>,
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
            view: ViewState::default(),
            timeline: Timeline::default(),
            selected_track: None,
            show_plugins: false,
            show_device: false,
            last_command: None,
        }
    }

    /// Applies the look of the application. To be called once, before the first frame.
    pub fn set_up(ctx: &egui::Context) {
        theme::apply(ctx);
        // These keys zoom the timeline, not the text.
        ctx.options_mut(|options| options.zoom_with_keyboard = false);
    }

    fn receive(&mut self) {
        for event in self.events.try_iter() {
            if let AudioEvent::ArrangementChanged(new) = &event {
                let editor = &mut self.timeline.editor;
                editor.arrangement_changed(&self.view.arrangement, new);
            }
            self.view.apply(event);
        }
        self.view.telemetry = *self.telemetry.read();
        self.view.update_params();

        // There is always a selected track, if there are any.
        let tracks = &self.view.arrangement.tracks;
        if !tracks
            .iter()
            .any(|track| Some(track.id) == self.selected_track)
        {
            match tracks.first().map(|track| track.id) {
                Some(first) => self.select_track(first),
                None => self.selected_track = None,
            }
        }
    }

    fn select_track(&mut self, track_id: u64) {
        if self.selected_track != Some(track_id) {
            self.selected_track = Some(track_id);
            // Not `send`, which would remove an error message.
            let _ = self.commands.send(AudioCommand::SelectTrack { track_id });
        }
    }

    fn send(&mut self, commands: Vec<AudioCommand>) {
        if commands.is_empty() {
            return;
        }
        self.view.error = None;
        self.last_command = Some(Instant::now());
        for command in commands {
            self.view.preview(&command);
            if self.commands.send(command).is_err() {
                self.view.error = Some("the audio control thread has stopped".into());
            }
        }
    }

    /// Asks for a WAV file to put on the selected track at the playhead. The window waits for
    /// the dialog, but audio plays on.
    fn import_wav(&self, frame: &eframe::Frame) -> Option<AudioCommand> {
        let track_id = self.selected_track?;
        let path = rfd::FileDialog::new()
            .set_parent(frame)
            .add_filter("WAV audio", &["wav"])
            .pick_file()?;
        Some(AudioCommand::ImportClip {
            track_id,
            path,
            start_beat: self.view.playhead(),
        })
    }
}

impl ViewState {
    /// The position in beats.
    fn playhead(&self) -> f64 {
        let Telemetry {
            position,
            sample_rate,
            ..
        } = self.telemetry;
        samples_to_beats(position, self.arrangement.bpm, sample_rate)
    }

    /// Shows the parameter values that the audio thread reports. It only does so for the
    /// first ones of the selected track's plugin. The others keep the value that the user
    /// last set.
    fn update_params(&mut self) {
        let track = self.telemetry.plugin_track;
        if let Some(plugin) = track.and_then(|track| self.track_plugins.get_mut(&track)) {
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
            // New clips have to wait for the control thread, which decides on their IDs. If
            // the command fails here, it will fail there as well, and be reported.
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
            AudioEvent::PluginScanProgress { done, total } => self.scan = Some((done, total)),
            AudioEvent::PluginsScanned { plugins, skipped } => {
                self.scan = None;
                self.plugins = Some((plugins, skipped));
            }
            AudioEvent::PluginLoaded {
                track_id,
                descriptor,
                params,
                editor,
            } => {
                let plugin = LoadedPlugin {
                    descriptor,
                    params,
                    editor,
                };
                self.track_plugins.insert(track_id, plugin);
            }
            AudioEvent::PluginUnloaded { track_id } => {
                self.track_plugins.remove(&track_id);
            }
            AudioEvent::Error(error) => self.error = Some(error),
        }
    }
}

impl eframe::App for TrackRustApp {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        self.receive();
        let mut commands = Vec::new();
        let bar = |fill| {
            Frame::new()
                .fill(fill)
                .inner_margin(Margin::symmetric(8, 0))
        };

        let toolbar_request = Panel::top("toolbar")
            .exact_size(TOOLBAR_HEIGHT)
            .frame(bar(theme::PANEL))
            .show(ui, |ui| {
                toolbar::show(ui, &self.view, &mut self.timeline.follow, &mut commands)
            })
            .inner;
        Panel::bottom("transport")
            .exact_size(transport::HEIGHT)
            .frame(bar(theme::PANEL))
            .show(ui, |ui| {
                let selection = self.timeline.editor.time_selection;
                transport::show(ui, &self.view, selection, &mut commands);
            });
        let mut dismissed = false;
        if let Some(error) = &self.view.error {
            let frame =
                bar(Color32::from_rgb(0x4a, 0x1c, 0x22)).inner_margin(Margin::symmetric(8, 4));
            Panel::bottom("error").frame(frame).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    dismissed = ui.small_button("Dismiss").clicked();
                    ui.colored_label(Color32::from_rgb(0xff, 0xb4, 0xb8), error);
                });
            });
        }
        if dismissed {
            self.view.error = None;
        }
        let timeline_request = CentralPanel::default()
            .frame(Frame::new())
            .show(ui, |ui| {
                self.timeline
                    .show(ui, &self.view, self.selected_track, &mut commands)
            })
            .inner;

        match timeline_request {
            Some(timeline::Request::SelectTrack(track_id)) => self.select_track(track_id),
            Some(timeline::Request::ShowPlugins(track_id)) => {
                self.select_track(track_id);
                self.show_plugins = true;
            }
            None => {}
        }
        match toolbar_request {
            Some(toolbar::Request::ImportWav) => commands.extend(self.import_wav(frame)),
            Some(toolbar::Request::Zoom(zoom)) => {
                let playhead = self.view.playhead();
                self.timeline.zoom(zoom, &self.view.arrangement, playhead);
            }
            Some(toolbar::Request::ToggleDeviceWindow) => self.show_device = !self.show_device,
            None => {}
        }
        if self.show_plugins {
            self.show_plugins = self.selected_track.is_some_and(|track_id| {
                plugin_panel::show(ui, &mut self.view, track_id, &mut commands)
            });
        }
        Window::new("Audio device")
            .open(&mut self.show_device)
            .collapsible(false)
            .resizable(false)
            .show(ui.ctx(), |ui| {
                device_panel::show(ui, &self.view, &mut commands)
            });

        self.send(commands);
        let waiting = self
            .last_command
            .is_some_and(|sent| sent.elapsed() < RESPONSE_TIME);
        if self.view.telemetry.playing || waiting {
            ui.ctx().request_repaint();
        } else {
            ui.ctx().request_repaint_after(IDLE_REFRESH);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use trackrust_core::arrangement::Clip;
    use trackrust_core::edit::EditCommand;
    use trackrust_core::message::{
        CommandReceiver, EventSender, ParamSnapshot, TelemetryWriter, command_channel,
        event_channel, telemetry_channel,
    };
    use trackrust_core::plugin::PluginFormat;

    fn app() -> (TrackRustApp, CommandReceiver, EventSender, TelemetryWriter) {
        let (commands, receiver) = command_channel();
        let (events, event_receiver) = event_channel();
        let (writer, reader) = telemetry_channel();
        let app = TrackRustApp::new(commands, event_receiver, reader);
        (app, receiver, events, writer)
    }

    fn arrangement(tracks: &[u64]) -> Arrangement {
        let mut arrangement = Arrangement::default();
        for id in tracks {
            arrangement.add_track(*id);
        }
        arrangement
    }

    #[test]
    fn shows_the_latest_telemetry_and_events() {
        let (mut app, _receiver, events, mut writer) = app();
        writer.write(Telemetry {
            position: 5,
            ..Telemetry::default()
        });
        events.send(AudioEvent::Error("first".into())).unwrap();
        events.send(AudioEvent::Error("second".into())).unwrap();
        app.receive();
        assert_eq!(app.view.telemetry.position, 5);
        assert_eq!(app.view.error.as_deref(), Some("second"));

        // A new command clears the error of an earlier one.
        app.send(vec![AudioCommand::Play]);
        assert_eq!(app.view.error, None);
    }

    #[test]
    fn there_is_always_a_selected_track() {
        let (mut app, receiver, events, _writer) = app();
        app.receive();
        assert_eq!(app.selected_track, None);
        let changed = |tracks: &[u64]| {
            let event = AudioEvent::ArrangementChanged(arrangement(tracks));
            events.send(event).unwrap();
        };
        changed(&[1, 2, 3]);
        app.receive();
        assert_eq!(app.selected_track, Some(1));
        app.select_track(3);
        app.receive();
        assert_eq!(app.selected_track, Some(3));
        // It has been removed.
        changed(&[2]);
        app.receive();
        assert_eq!(app.selected_track, Some(2));
        changed(&[]);
        app.receive();
        assert_eq!(app.selected_track, None);
        let sent: Vec<_> = receiver.try_iter().collect();
        let select = |track_id| AudioCommand::SelectTrack { track_id };
        assert_eq!(sent, [select(1), select(3), select(2)]);
    }

    #[test]
    fn changes_show_at_once_but_the_control_thread_decides() {
        let (mut app, receiver, events, _writer) = app();
        app.view.arrangement = arrangement(&[1]);
        let command = AudioCommand::SetTrackGain {
            track_id: 1,
            gain: 0.5,
        };
        let tempo = AudioCommand::Edit(EditCommand::SetBpm { bpm: 90.0 });
        app.send(vec![command.clone(), tempo]);
        assert_eq!(app.view.arrangement.tracks[0].gain, 0.5);
        assert_eq!(app.view.arrangement.bpm, 90.0);
        assert_eq!(receiver.try_recv(), Ok(command));

        let confirmed = arrangement(&[1]);
        events
            .send(AudioEvent::ArrangementChanged(confirmed.clone()))
            .unwrap();
        app.receive();
        assert_eq!(app.view.arrangement, confirmed);
    }

    #[test]
    fn edits_show_at_once_unless_they_create_clips() {
        let (mut app, _receiver, events, _writer) = app();
        let mut state = arrangement(&[1, 2]);
        state.clips.push(Clip {
            id: 1,
            track_id: 1,
            start_beat: 0.0,
            length_beats: 4.0,
            source_path: "a.wav".into(),
            source_id: 1,
            source_samples: 96_000,
            offset_samples: 0,
            sample_rate: 48_000,
            peak: Arc::default(),
        });
        let changed = |state: &Arrangement| {
            events
                .send(AudioEvent::ArrangementChanged(state.clone()))
                .unwrap();
        };
        changed(&state);
        app.receive();
        assert!(app.timeline.editor.is_selected(1));

        let edit = |command| vec![AudioCommand::Edit(command)];
        app.send(edit(EditCommand::MoveClip {
            clip_id: 1,
            track_id: 2,
            start_beat: 8.0,
        }));
        assert_eq!(app.view.arrangement.clips[0].start_beat, 8.0);
        let split = EditCommand::SplitClip {
            clip_id: 1,
            at_beat: 9.0,
        };
        app.send(edit(split));
        assert_eq!(app.view.arrangement.clips.len(), 1);
        // The control thread does not agree, so nothing has changed.
        changed(&state);
        events
            .send(AudioEvent::HistoryChanged {
                can_undo: true,
                can_redo: false,
            })
            .unwrap();
        app.receive();
        assert_eq!(app.view.arrangement, state);
        assert!(app.view.can_undo && !app.view.can_redo);
    }

    #[test]
    fn parameters_follow_the_audio_thread() {
        let param = |id, current| ParamInfo {
            id,
            name: "p".into(),
            min: 0.0,
            max: 1.0,
            default: 0.0,
            current,
            stepped: false,
        };
        let descriptor = PluginDescriptor {
            format: PluginFormat::Clap,
            id: "p".into(),
            name: "P".into(),
            vendor: String::new(),
            version: String::new(),
            path: "p.clap".into(),
        };
        let mut view = ViewState::default();
        for track_id in [1, 2] {
            view.apply(AudioEvent::PluginLoaded {
                track_id,
                descriptor: descriptor.clone(),
                params: vec![param(1, 0.1), param(2, 0.2)],
                editor: EditorState::Closed,
            });
        }
        view.telemetry.params = ParamSnapshot::new([0.7]);
        view.telemetry.plugin_track = Some(2);
        view.update_params();
        let current = |view: &ViewState, track| {
            let params = &view.track_plugins[&track].params;
            (params[0].current, params[1].current)
        };
        assert_eq!(current(&view, 1), (0.1, 0.2));
        assert_eq!(current(&view, 2), (0.7, 0.2));

        view.apply(AudioEvent::PluginUnloaded { track_id: 2 });
        assert_eq!(view.track_plugins.len(), 1);
    }

    #[test]
    fn scan_progress_ends_with_the_result() {
        let mut view = ViewState::default();
        view.apply(AudioEvent::PluginScanProgress { done: 1, total: 3 });
        assert_eq!(view.scan, Some((1, 3)));
        view.apply(AudioEvent::PluginsScanned {
            plugins: Vec::new(),
            skipped: Vec::new(),
        });
        assert_eq!(view.scan, None);
        assert!(view.plugins.is_some());
    }

    #[test]
    fn reports_a_stopped_control_thread() {
        let (mut app, receiver, _events, _writer) = app();
        drop(receiver);
        app.send(vec![AudioCommand::Play]);
        assert!(app.view.error.is_some());
    }
}
