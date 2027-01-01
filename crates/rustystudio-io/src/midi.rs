//! MIDI input: which devices there are, and the one that is open.
//!
//! The control thread owns the [`MidiInputs`]. While a port is open, its device calls back on a
//! thread that belongs to the driver. That thread translates the messages and puts them into
//! the queue to the audio callback, see [`midi_input_channel`]. It never waits for anything: if
//! the queue is full, the message is lost, and counted.
//!
//! [`midi_input_channel`]: rustystudio_core::message::midi_input_channel

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use midir::{Ignore, MidiInput, MidiInputConnection, MidiInputPort};
use rustystudio_core::message::MidiInputSender;
use rustystudio_core::midi::{MidiEvent, MidiEventKind};
use wmidi::MidiMessage;

use crate::audio::AudioError;

/// What MIDI programs see us as.
const CLIENT_NAME: &str = "RustyStudio";

/// How often to look for devices that have been plugged in or out. Systems do not tell.
const CHECK_INTERVAL: Duration = Duration::from_secs(2);

/// The MIDI inputs of this computer. At most one of them is open.
pub struct MidiInputs {
    /// Only the thread of the open port uses it, so nobody ever has to wait for the lock. It is
    /// here because a port that fails to open does not give back what it was given.
    sender: Arc<Mutex<MidiInputSender>>,
    open: Option<OpenPort>,
    /// The names of all ports.
    ports: Vec<String>,
    /// For listing the ports. `None` if this system has no MIDI.
    list: Option<MidiInput>,
    next_check: Instant,
}

struct OpenPort {
    name: String,
    /// Closes the port when it is dropped.
    _connection: MidiInputConnection<()>,
}

impl MidiInputs {
    /// Does not open any port. `sender` is where the events go.
    pub fn new(sender: MidiInputSender) -> Self {
        Self {
            sender: Arc::new(Mutex::new(sender)),
            open: None,
            ports: Vec::new(),
            list: None,
            next_check: Instant::now(),
        }
    }

    /// The names of all ports. Different ones have different names.
    pub fn ports(&self) -> &[String] {
        &self.ports
    }

    /// The name of the port that is open.
    pub fn open_port(&self) -> Option<&str> {
        self.open.as_ref().map(|port| &*port.name)
    }

    /// Looks for devices from time to time. Returns whether anything has changed, and the name of
    /// the open port if its device is gone, which closes it. To be called regularly.
    pub fn update(&mut self) -> (bool, Option<String>) {
        if Instant::now() < self.next_check {
            return (false, None);
        }
        self.next_check = Instant::now() + CHECK_INTERVAL;
        let ports = self.find_ports();
        let names: Vec<String> = ports.into_iter().map(|(name, _)| name).collect();
        self.set_ports(names)
    }

    fn set_ports(&mut self, ports: Vec<String>) -> (bool, Option<String>) {
        let changed = self.ports != ports;
        self.ports = ports;
        let is_gone = |port: &mut OpenPort| !self.ports.contains(&port.name);
        let lost = self.open.take_if(is_gone).map(|port| port.name);
        (changed || lost.is_some(), lost)
    }

    fn find_ports(&mut self) -> Vec<(String, MidiInputPort)> {
        if self.list.is_none() {
            self.list = MidiInput::new(CLIENT_NAME).ok();
        }
        let Some(list) = &self.list else {
            return Vec::new();
        };
        let ports = list.ports().into_iter();
        let ports: Vec<(String, MidiInputPort)> = ports
            .filter_map(|port| Some((list.port_name(&port).ok()?, port)))
            .collect();
        let (names, ports): (Vec<String>, Vec<MidiInputPort>) = ports.into_iter().unzip();
        distinct(names).into_iter().zip(ports).collect()
    }

    /// Opens a port by its name and closes the one that is open. That one stays closed if this
    /// fails. `None` only closes it.
    pub fn select(&mut self, port: Option<&str>) -> Result<(), AudioError> {
        if self.open_port() == port {
            return Ok(());
        }
        self.open = None;
        let Some(name) = port else {
            return Ok(());
        };
        let failed =
            |reason: String| AudioError::MidiError(format!("could not open {name}: {reason}"));
        let ports = self.find_ports();
        let found = ports.into_iter().find(|(found, _)| found == name);
        let (name_found, port) = found.ok_or_else(|| failed("it does not exist".into()))?;

        let mut input = MidiInput::new(CLIENT_NAME).map_err(|error| failed(error.to_string()))?;
        input.ignore(Ignore::All);
        let sender = Arc::clone(&self.sender);
        let callback = move |_time, bytes: &[u8], (): &mut ()| {
            if let Some(event) = translate(bytes)
                && let Ok(mut sender) = sender.try_lock()
            {
                sender.send(event);
            }
        };
        let connection = input
            .connect(&port, CLIENT_NAME, callback, ())
            .map_err(|error| failed(error.to_string()))?;
        self.open = Some(OpenPort {
            name: name_found,
            _connection: connection,
        });
        Ok(())
    }

    /// Stands in for a device.
    #[cfg(test)]
    pub fn inject(&self, events: &[MidiEvent]) {
        self.sender.lock().unwrap().inject(events);
    }
}

/// Numbers names that appear several times, such as those of two equal keyboards.
fn distinct(names: Vec<String>) -> Vec<String> {
    let mut result: Vec<String> = Vec::with_capacity(names.len());
    for name in names {
        let numbered = (2..).map(|number| format!("{name} ({number})"));
        let mut options = std::iter::once(name.clone()).chain(numbered);
        result.extend(options.find(|option| !result.contains(option)));
    }
    result
}

/// The event for a message of a MIDI device. `None` for everything that is ignored: only notes
/// matter.
fn translate(bytes: &[u8]) -> Option<MidiEvent> {
    let message = MidiMessage::try_from(bytes).ok()?;
    let event = match message {
        MidiMessage::NoteOn(channel, note, velocity) => {
            MidiEvent::note_on(channel.index(), note.into(), velocity.into())
        }
        MidiMessage::NoteOff(channel, note, _) => MidiEvent::note_off(channel.index(), note.into()),
        _ => MidiEvent {
            channel: 0,
            kind: MidiEventKind::Other,
            pitch: 0,
        },
    };
    (event.kind != MidiEventKind::Other).then_some(event)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustystudio_core::message::midi_input_channel;

    #[test]
    fn translates_notes_and_ignores_the_rest() {
        assert_eq!(
            translate(&[0x92, 60, 100]),
            Some(MidiEvent::note_on(2, 60, 100))
        );
        assert_eq!(translate(&[0x8f, 0, 64]), Some(MidiEvent::note_off(15, 0)));
        // Many keyboards end notes like this.
        assert_eq!(
            translate(&[0x90, 127, 0]),
            Some(MidiEvent::note_off(0, 127))
        );
        for ignored in [
            &[0xb0, 64, 127][..],
            &[0xe0, 0, 64],
            &[0xa0, 60, 5],
            &[0xd0, 5],
            &[0xf0, 1, 2, 0xf7],
            &[0xf8],
            // Incomplete or broken.
            &[0x90, 60],
            &[0x90, 200, 1],
            &[60, 100],
            &[],
        ] {
            assert_eq!(translate(ignored), None, "{ignored:?}");
        }
    }

    #[test]
    fn equal_devices_can_be_told_apart() {
        let names = |names: &[&str]| -> Vec<String> {
            distinct(names.iter().map(|name| (*name).to_owned()).collect())
        };
        assert_eq!(names(&["Keys", "Pads"]), ["Keys", "Pads"]);
        assert_eq!(
            names(&["Keys", "Keys (2)", "Keys", "Keys"]),
            ["Keys", "Keys (2)", "Keys (3)", "Keys (4)"]
        );
    }

    /// Works on every computer, with or without MIDI devices.
    #[test]
    fn ports_that_do_not_exist_cannot_be_opened() {
        let (sender, _receiver) = midi_input_channel();
        let mut inputs = MidiInputs::new(sender);
        let error = inputs.select(Some("No such keyboard")).unwrap_err();
        assert_eq!(
            error.to_string(),
            "could not open No such keyboard: it does not exist"
        );
        assert_eq!(inputs.open_port(), None);
        assert_eq!(inputs.select(None), Ok(()));
        // The next look for devices is only due after a while.
        inputs.update();
        assert_eq!(inputs.update(), (false, None));
        let ports = inputs.ports().to_vec();
        assert_eq!(inputs.set_ports(ports), (false, None));
        assert_eq!(inputs.set_ports(vec!["New".into()]), (true, None));
    }
}
