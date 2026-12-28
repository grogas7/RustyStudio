//! The control thread: owns the engine and carries out the UI's commands.

use std::io;
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};

use trackrust_core::message::{
    AudioCommand, AudioEvent, BackendKind, CommandReceiver, EventSender, TelemetryWriter,
};

use super::{AudioError, Player, Source};

/// How often to handle window messages. Commands do not wait for this.
#[cfg(all(windows, feature = "asio"))]
const MESSAGE_INTERVAL: std::time::Duration = std::time::Duration::from_millis(10);

/// Starts the control thread. It opens `initial`, or a test tone if there is none or it
/// cannot be played, and then handles commands until every sender is gone.
///
/// The thread opens the audio device itself because streams and ASIO drivers are tied
/// to the thread that created them.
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
            while let Some(command) = next_command(&commands) {
                control.handle(command);
            }
        })
}

/// Waits for the next command. Returns `None` once every sender is gone.
#[cfg(not(all(windows, feature = "asio")))]
fn next_command(commands: &CommandReceiver) -> Option<AudioCommand> {
    commands.recv().ok()
}

/// Waits for the next command while handling Windows messages. ASIO drivers may create
/// windows on this thread, such as ASIO4ALL's control panel. Those freeze
/// unless the thread handles their messages.
#[cfg(all(windows, feature = "asio"))]
fn next_command(commands: &CommandReceiver) -> Option<AudioCommand> {
    loop {
        super::asio::handle_window_messages();
        match commands.recv_timeout(MESSAGE_INTERVAL) {
            Ok(command) => return Some(command),
            Err(error) if error.is_timeout() => {}
            Err(_) => return None,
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
                result
            }
            AudioCommand::LoadSource(path) => {
                let report = fallback_reporter(self.events.clone());
                let result = self.player.load(&path, report);
                self.announce_device();
                self.announce_source();
                result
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
