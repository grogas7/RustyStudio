//! The control thread: owns the engine and carries out the UI's commands.

use std::io;
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use trackrust_core::message::{
    AudioCommand, AudioEvent, BackendKind, CommandReceiver, EventSender, TelemetryWriter,
};

use trackrust_core::plugin;

use super::{AudioError, Player, Source};

/// How often to let plugins and drivers do their work on the control thread. Commands do
/// not wait for this.
const UPDATE_INTERVAL: Duration = Duration::from_millis(10);

/// Starts the control thread. It opens `initial`, or a test tone if there is none or it
/// cannot be played, and then handles commands until every sender is gone.
///
/// The thread opens the audio device and loads plugins itself because those are tied to
/// the thread that created them. For plugins, this is the "main thread" of CLAP.
pub fn spawn_control_thread(
    initial: Option<PathBuf>,
    commands: CommandReceiver,
    events: EventSender,
    telemetry: TelemetryWriter,
) -> io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("audio-control".into())
        .spawn(move || {
            let mut control = Control {
                player: Player::new(telemetry),
                events,
            };
            control.open(initial.as_deref());
            loop {
                match commands.recv_timeout(UPDATE_INTERVAL) {
                    Ok(command) => control.handle(command),
                    Err(error) if error.is_timeout() => {}
                    Err(_) => break,
                }
                control.update();
            }
        })
}

/// Handles all pending messages for windows that ASIO drivers or plugins created on this
/// thread, such as ASIO4ALL's control panel. Those freeze unless the thread does so, and
/// many plugins rely on it for timers as well.
#[cfg(windows)]
fn handle_window_messages() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
    };

    // SAFETY: `message` is valid for writes, and the other functions only read a
    // message that `PeekMessageW` has filled in.
    unsafe {
        let mut message: MSG = std::mem::zeroed();
        while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

struct Control {
    player: Player,
    events: EventSender,
}

impl Control {
    fn open(&mut self, initial: Option<&Path>) {
        if let Some(path) = initial {
            match Source::load(path).and_then(|source| self.open_source(source)) {
                Ok(()) => return,
                Err(error) => self.report(&error),
            }
        }
        if let Err(error) = self.open_source(Source::TestTone) {
            self.report(&error);
        }
    }

    fn open_source(&mut self, source: Source) -> Result<(), AudioError> {
        let events = self.events.clone();
        self.player.open(source, fallback_reporter(events))?;
        self.announce_device();
        self.announce_source();
        Ok(())
    }

    /// Regular work that no command asks for.
    fn update(&mut self) {
        #[cfg(windows)]
        handle_window_messages();
        if self.player.update_plugin() {
            self.announce_plugin();
        }
    }

    fn handle(&mut self, command: AudioCommand) {
        let result = match command {
            AudioCommand::SetBufferSize(frames) => {
                let result = self.player.engine_mut().set_buffer_size(frames);
                self.announce_device();
                result
            }
            AudioCommand::SetBackend(backend) => {
                let result = self.player.set_backend(backend);
                self.announce_device();
                // The test tone's length depends on the sample rate.
                self.announce_source();
                // A plugin that does not support the new sample rate is removed.
                self.announce_plugin();
                result
            }
            AudioCommand::LoadSource(path) => {
                let report = fallback_reporter(self.events.clone());
                let result = self.player.load(&path, report);
                self.announce_device();
                self.announce_source();
                self.announce_plugin();
                result
            }
            AudioCommand::ScanPlugins => {
                let report = plugin::scan();
                self.emit(AudioEvent::PluginsScanned {
                    plugins: report.plugins,
                    skipped: report.skipped,
                });
                Ok(())
            }
            AudioCommand::LoadPlugin(descriptor) => {
                let result = self.player.load_plugin(&descriptor);
                self.announce_plugin();
                result
            }
            AudioCommand::UnloadPlugin => {
                let result = self.player.unload_plugin();
                self.announce_plugin();
                result
            }
            AudioCommand::SetPluginParam { param_id, value } => {
                self.player.set_plugin_param(param_id, value)
            }
            other => match other.real_time() {
                Some(command) => self.player.engine_mut().send(command),
                None => Ok(()),
            },
        };
        if let Err(error) = result {
            self.report(&error);
        }
    }

    fn announce_device(&self) {
        if let Some(backend) = self.player.backend() {
            self.emit(AudioEvent::DeviceOpened {
                backend,
                info: self.player.engine().device_info(),
            });
        }
    }

    fn announce_source(&self) {
        if self.player.backend().is_some() {
            self.emit(AudioEvent::SourceLoaded(self.player.source_info()));
        }
    }

    fn announce_plugin(&mut self) {
        let event = match self.player.plugin_info() {
            Some((descriptor, params)) => AudioEvent::PluginLoaded { descriptor, params },
            None => AudioEvent::PluginUnloaded,
        };
        self.emit(event);
    }

    fn report(&self, error: &AudioError) {
        self.emit(AudioEvent::Error(error.to_string()));
    }

    fn emit(&self, event: AudioEvent) {
        // Fails while the UI is shutting down, when nobody needs the event.
        let _ = self.events.send(event);
    }
}

fn fallback_reporter(events: EventSender) -> impl FnMut(BackendKind, &AudioError) {
    move |backend, error| {
        let message = format!("Switched away from {}: {error}", backend.label());
        let _ = events.send(AudioEvent::Error(message));
    }
}
