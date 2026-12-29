//! The control thread: owns the engine and carries out the UI's commands.

use std::io;
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use trackrust_core::arrangement::Track;
use trackrust_core::message::{
    AudioCommand, AudioEvent, CommandReceiver, EventSender, TelemetryWriter,
};
use trackrust_core::mixer::StripId;
use trackrust_core::plugin::{self, PluginDescriptor, PluginScan};

use super::{AudioError, Player, PluginStatus};

/// How often to let plugins and drivers do their work on the control thread. Commands do
/// not wait for this.
const UPDATE_INTERVAL: Duration = Duration::from_millis(10);

/// The longest that window messages may keep the thread from its other work at a time. Some
/// plugins repaint their editor without end.
const MAX_MESSAGE_TIME: Duration = Duration::from_millis(50);

/// Starts the control thread. It opens an arrangement with a few empty tracks and puts the
/// WAV file `initial` on the first one, if there is one. Then it handles commands until every
/// sender is gone.
///
/// The thread opens the audio device and loads plugins itself because those are tied to
/// the thread that created them. For plugins, this is the "main thread" of CLAP and the "UI
/// thread" of VST3, so it also owns their editor windows.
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
                scan: None,
                history: (false, false),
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
            // Closes the editor and unloads the plugin, which has to come before the end of
            // all plugins.
            drop(control);
            plugin::shut_down();
        })
}

/// Handles pending messages for windows that belong to this thread: plugin editors, and
/// those that ASIO drivers create, such as ASIO4ALL's control panel. They freeze unless the
/// thread does so, and many plugins rely on it for timers as well.
#[cfg(windows)]
fn handle_window_messages() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
    };

    let start = Instant::now();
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
    /// What the UI knows about [`Player::history`].
    history: (bool, bool),
}

impl Control {
    fn open(&mut self, initial: Option<&Path>) {
        let first_track = self.player.arrangement().tracks.first().map(|t| t.id);
        if let (Some(path), Some(track_id)) = (initial, first_track)
            && let Err(error) = self.player.import_clip(track_id, path, 0.0)
        {
            self.report(&error);
        }
        let mut result = self.open_device();
        if let (Err(error), (true, _)) = (&result, self.player.history()) {
            // Probably no device runs at the file's sample rate. Go on without it.
            self.report(error);
            result = self.player.undo().and_then(|()| self.open_device());
        }
        if let Err(error) = result {
            self.report(&error);
        }
        // The user has not done anything yet.
        self.player.clear_history();
        self.announce_device();
        self.announce_arrangement_changes();
        self.update_midi();
        // Also if there are none.
        self.announce_midi_inputs();
    }

    fn open_device(&mut self) -> Result<(), AudioError> {
        let events = self.events.clone();
        self.player.open(|backend, error| {
            let message = format!("Not using {}: {error}", backend.label());
            let _ = events.send(AudioEvent::Error(message));
        })
    }

    /// Regular work that no command asks for.
    fn update(&mut self) {
        #[cfg(windows)]
        handle_window_messages();
        for strip in self.player.update() {
            self.announce_plugin(strip);
        }
        if self.scan.as_mut().is_some_and(PluginScan::poll) {
            self.announce_scan();
        }
        self.update_midi();
        if let Err(error) = self.player.update_recording() {
            self.report(&error);
        }
        // A recording may have become a clip.
        self.announce_arrangement_changes();
    }

    /// Notices when MIDI devices come and go.
    fn update_midi(&mut self) {
        let (changed, result) = self.player.update_midi_inputs();
        if changed {
            self.announce_midi_inputs();
        }
        if let Err(error) = result {
            self.report(&error);
        }
    }

    fn announce_midi_inputs(&self) {
        let (ports, open) = self.player.midi_inputs();
        self.emit(AudioEvent::MidiInputsChanged {
            ports: ports.to_vec(),
            open: open.map(str::to_owned),
        });
    }

    fn start_scan(&mut self) -> Result<(), AudioError> {
        if self.scan.is_none() {
            self.scan = Some(PluginScan::start()?);
            self.announce_scan();
        }
        Ok(())
    }

    /// Reports the progress of the scan, or its result if it is finished.
    fn announce_scan(&mut self) {
        let event = match self.scan.take_if(|scan| scan.is_finished()) {
            Some(scan) => {
                let report = scan.into_report();
                AudioEvent::PluginsScanned {
                    plugins: report.plugins,
                    skipped: report.skipped,
                }
            }
            None => {
                let Some(scan) = &self.scan else { return };
                let (done, total) = scan.progress();
                AudioEvent::PluginScanProgress { done, total }
            }
        };
        self.emit(event);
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
                // Plugins that do not support the new sample rate are removed.
                self.announce_all_plugins();
                result
            }
            AudioCommand::Edit(command) => self.player.edit(&command),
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
            AudioCommand::SetTrackGain { track_id, gain } => {
                self.player
                    .edit_track(track_id, |track| track.set_gain(gain));
                Ok(())
            }
            AudioCommand::SetTrackPan { track_id, pan } => {
                self.player.edit_track(track_id, |track| track.set_pan(pan));
                Ok(())
            }
            AudioCommand::SetTrackMute { track_id, mute } => {
                self.player.edit_track(track_id, |track| track.mute = mute);
                Ok(())
            }
            AudioCommand::SetTrackSolo { track_id, solo } => {
                self.player.edit_track(track_id, |track| track.solo = solo);
                Ok(())
            }
            AudioCommand::SetTrackArmed { track_id, armed } => {
                self.player.arm_track(track_id, armed)
            }
            AudioCommand::SetTrackInstrument {
                track_id,
                instrument,
            } => {
                let set = |track: &mut Track| track.instrument = instrument;
                self.player.edit_track(track_id, set);
                Ok(())
            }
            AudioCommand::StartRecord => self.player.start_recording(),
            AudioCommand::SetMidiInputPort { port } => {
                let result = self.player.select_midi_input(port.as_deref());
                self.announce_midi_inputs();
                result
            }
            AudioCommand::SetMasterGain(gain) => {
                self.player.edit_master(|master| master.set_gain(gain));
                Ok(())
            }
            AudioCommand::SetLimiter(on) => {
                self.player.edit_master(|master| master.limiter = on);
                Ok(())
            }
            AudioCommand::AddBus { name } => self.player.add_bus(&name).map(|_| ()),
            AudioCommand::RemoveBus { bus_id } => {
                self.player.remove_bus(bus_id);
                self.announce_plugin(StripId::Bus(bus_id));
                Ok(())
            }
            AudioCommand::RenameBus { bus_id, name } => {
                self.player.edit_bus(bus_id, |bus| bus.set_name(&name));
                Ok(())
            }
            AudioCommand::SetBusGain { bus_id, gain_db } => {
                self.player.edit_bus(bus_id, |bus| bus.set_gain_db(gain_db));
                Ok(())
            }
            AudioCommand::SetBusPan { bus_id, pan } => {
                self.player.edit_bus(bus_id, |bus| bus.set_pan(pan));
                Ok(())
            }
            AudioCommand::SetBusMute { bus_id, mute } => {
                self.player.edit_bus(bus_id, |bus| bus.mute = mute);
                Ok(())
            }
            AudioCommand::SetBusSolo { bus_id, solo } => {
                self.player.edit_bus(bus_id, |bus| bus.solo = solo);
                Ok(())
            }
            AudioCommand::AddSend { track_id, bus_id } => self.player.add_send(track_id, bus_id),
            AudioCommand::SetSend {
                track_id,
                bus_id,
                level_db,
                enabled,
            } => {
                self.player.set_send(track_id, bus_id, level_db, enabled);
                Ok(())
            }
            AudioCommand::RemoveSend { track_id, bus_id } => {
                self.player.remove_send(track_id, bus_id);
                Ok(())
            }
            AudioCommand::SelectStrip { strip } => {
                self.player.select(strip);
                Ok(())
            }
            AudioCommand::ScanPlugins => self.start_scan(),
            AudioCommand::SetTrackPlugin { track_id, plugin } => {
                self.load_plugin(StripId::Track(track_id), &plugin)
            }
            AudioCommand::SetBusPlugin { bus_id, plugin } => {
                self.load_plugin(StripId::Bus(bus_id), &plugin)
            }
            AudioCommand::ClearTrackPlugin { track_id } => {
                self.unload_plugin(StripId::Track(track_id));
                Ok(())
            }
            AudioCommand::ClearBusPlugin { bus_id } => {
                self.unload_plugin(StripId::Bus(bus_id));
                Ok(())
            }
            AudioCommand::SetPluginParam {
                strip,
                param_id,
                value,
            } => self.player.set_plugin_param(strip, param_id, value),
            AudioCommand::OpenPluginEditor { strip } => {
                let result = self.player.open_plugin_editor(strip);
                self.announce_plugin(strip);
                result
            }
            AudioCommand::ClosePluginEditor { strip } => {
                self.player.close_plugin_editor(strip);
                self.announce_plugin(strip);
                Ok(())
            }
            other => match other.real_time() {
                Some(command) => self.player.engine_mut().send(command),
                None => Ok(()),
            },
        };
        self.announce_arrangement_changes();
        if let Err(error) = result {
            self.report(&error);
        }
    }

    fn load_plugin(
        &mut self,
        strip: StripId,
        descriptor: &PluginDescriptor,
    ) -> Result<(), AudioError> {
        let result = self.player.load_plugin(strip, descriptor);
        self.announce_plugin(strip);
        result
    }

    fn unload_plugin(&mut self, strip: StripId) {
        self.player.unload_plugin(strip);
        self.announce_plugin(strip);
    }

    fn announce_device(&self) {
        if let Some(backend) = self.player.backend() {
            self.emit(AudioEvent::DeviceOpened {
                backend,
                info: self.player.engine().device_info(),
            });
        }
    }

    /// Tells the UI about the arrangement if it has changed. The UI may have shown a change
    /// already, but this is what counts.
    fn announce_arrangement_changes(&mut self) {
        if self.player.take_arrangement_changed() {
            let arrangement = self.player.arrangement().clone();
            self.emit(AudioEvent::ArrangementChanged(arrangement));
        }
        let history = self.player.history();
        if self.history != history {
            self.history = history;
            let (can_undo, can_redo) = history;
            self.emit(AudioEvent::HistoryChanged { can_undo, can_redo });
        }
    }

    fn announce_plugin(&mut self, strip: StripId) {
        let event = match self.player.plugin_status(strip) {
            Some(PluginStatus {
                descriptor,
                params,
                editor,
            }) => AudioEvent::PluginLoaded {
                strip,
                descriptor,
                params,
                editor,
            },
            None => AudioEvent::PluginUnloaded { strip },
        };
        self.emit(event);
    }

    fn announce_all_plugins(&mut self) {
        let arrangement = self.player.arrangement();
        let tracks = arrangement.tracks.iter().map(|t| StripId::Track(t.id));
        let buses = arrangement.buses.iter().map(|bus| StripId::Bus(bus.id));
        let strips: Vec<StripId> = tracks.chain(buses).collect();
        for strip in strips {
            self.announce_plugin(strip);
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
