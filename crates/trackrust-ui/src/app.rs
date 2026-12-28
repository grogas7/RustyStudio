//! The application window.

use std::time::Duration;

use egui::{CentralPanel, Panel, RichText, Ui};
use trackrust_core::message::{
    AudioCommand, AudioEvent, BackendKind, CommandSender, DeviceInfo, EventReceiver, SourceInfo,
    Telemetry, TelemetryReader,
};
use trackrust_core::plugin::{ParamInfo, PluginDescriptor, SkippedPlugin};

use crate::{device_panel, plugin_panel, transport, waveform};

/// How often to look for telemetry and events while nothing is moving.
const IDLE_REFRESH: Duration = Duration::from_millis(100);

pub struct TrackRustApp {
    commands: CommandSender,
    events: EventReceiver,
    telemetry: TelemetryReader,
    view: ViewState,
}

/// Everything the panels display.
#[derive(Default)]
pub(crate) struct ViewState {
    pub telemetry: Telemetry,
    pub device: Option<(BackendKind, DeviceInfo)>,
    pub source: Option<SourceInfo>,
    /// The result of the last scan.
    pub plugins: Option<(Vec<PluginDescriptor>, Vec<SkippedPlugin>)>,
    /// The plugin in use and its parameters.
    pub plugin: Option<(PluginDescriptor, Vec<ParamInfo>)>,
    pub error: Option<String>,
}

impl TrackRustApp {
    pub fn new(commands: CommandSender, events: EventReceiver, telemetry: TelemetryReader) -> Self {
        Self {
            commands,
            events,
            telemetry,
            view: ViewState::default(),
        }
    }

    fn receive(&mut self) {
        for event in self.events.try_iter() {
            self.view.apply(event);
        }
        self.view.telemetry = *self.telemetry.read();
        self.view.update_params();
    }

    fn send(&mut self, commands: Vec<AudioCommand>) {
        if commands.is_empty() {
            return;
        }
        self.view.error = None;
        for command in commands {
            if self.commands.send(command).is_err() {
                self.view.error = Some("the audio control thread has stopped".into());
            }
        }
    }
}

impl ViewState {
    /// Shows the parameter values that the audio thread reports. It only does so for the
    /// first ones, the others keep the value that the user last set.
    fn update_params(&mut self) {
        if let Some((_, params)) = &mut self.plugin {
            for (param, value) in params.iter_mut().zip(self.telemetry.params.values()) {
                param.current = *value;
            }
        }
    }

    fn apply(&mut self, event: AudioEvent) {
        match event {
            AudioEvent::DeviceOpened { backend, info } => self.device = Some((backend, info)),
            AudioEvent::SourceLoaded(source) => self.source = Some(source),
            AudioEvent::PluginsScanned { plugins, skipped } => {
                self.plugins = Some((plugins, skipped));
            }
            AudioEvent::PluginLoaded { descriptor, params } => {
                self.plugin = Some((descriptor, params));
            }
            AudioEvent::PluginUnloaded => self.plugin = None,
            AudioEvent::Error(error) => self.error = Some(error),
        }
    }
}

impl eframe::App for TrackRustApp {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        self.receive();
        let mut commands = Vec::new();

        Panel::top("transport").show(ui, |ui| transport::show(ui, &self.view, &mut commands));
        Panel::right("device").show(ui, |ui| device_panel::show(ui, &self.view, &mut commands));
        Panel::left("plugins").show(ui, |ui| {
            plugin_panel::browser(ui, &self.view, &mut commands)
        });
        if let Some(error) = &self.view.error {
            Panel::bottom("error").show(ui, |ui| {
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color))
            });
        }
        let load = CentralPanel::default()
            .show(ui, |ui| {
                let load = waveform::show(ui, &self.view, &mut commands);
                plugin_panel::parameters(ui, &mut self.view, &mut commands);
                load
            })
            .inner;
        // The window waits for the dialog, but audio plays on.
        if load
            && let Some(path) = rfd::FileDialog::new()
                .set_parent(frame)
                .add_filter("WAV audio", &["wav"])
                .pick_file()
        {
            commands.push(AudioCommand::LoadSource(path));
        }

        self.send(commands);
        if self.view.telemetry.playing {
            ui.ctx().request_repaint();
        } else {
            ui.ctx().request_repaint_after(IDLE_REFRESH);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trackrust_core::message::{
        ParamSnapshot, command_channel, event_channel, telemetry_channel,
    };

    #[test]
    fn shows_the_latest_telemetry_and_events() {
        let (commands, _receiver) = command_channel();
        let (events, event_receiver) = event_channel();
        let (mut writer, reader) = telemetry_channel();
        let mut app = TrackRustApp::new(commands, event_receiver, reader);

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
            id: "p".into(),
            name: "P".into(),
            vendor: String::new(),
            version: String::new(),
            path: "p.clap".into(),
        };
        let mut view = ViewState::default();
        view.apply(AudioEvent::PluginLoaded {
            descriptor,
            params: vec![param(1, 0.1), param(2, 0.2)],
        });
        view.telemetry.params = ParamSnapshot::new([0.7]);
        view.update_params();
        let (_, params) = view.plugin.as_ref().unwrap();
        assert_eq!((params[0].current, params[1].current), (0.7, 0.2));

        view.apply(AudioEvent::PluginUnloaded);
        assert!(view.plugin.is_none());
    }

    #[test]
    fn reports_a_stopped_control_thread() {
        let (commands, receiver) = command_channel();
        let mut app = TrackRustApp::new(commands, event_channel().1, telemetry_channel().1);
        drop(receiver);
        app.send(vec![AudioCommand::Play]);
        assert!(app.view.error.is_some());
    }
}
