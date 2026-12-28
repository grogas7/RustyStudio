//! Messages between the UI, the control thread and the audio callback.
//!
//! ```text
//!    UI ──AudioCommand──▶ control thread ──RtCommand──▶ audio callback
//!    ▲ ▲     crossbeam         │             rtrb             │
//!    │ └───────AudioEvent──────┘                              │
//!    │           crossbeam                                    │
//!    └───────────────────────Telemetry────────────────────────┘
//!                          triple_buffer
//! ```

use std::path::PathBuf;

/// A request from the UI to the control thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioCommand {
    Play,
    Pause,
    /// Pauses and returns to the start.
    Stop,
    SetLoop(bool),
    /// Moves the playhead to a frame of the source.
    Seek(u64),
    SetBufferSize(u32),
    SetBackend(BackendKind),
    LoadSource(PathBuf),
}

impl AudioCommand {
    /// The command to forward to the audio callback, or `None` if the control thread
    /// has to handle it because it allocates, does I/O or rebuilds the stream.
    pub fn real_time(&self) -> Option<RtCommand> {
        match self {
            Self::Play => Some(RtCommand::Play),
            Self::Pause => Some(RtCommand::Pause),
            Self::Stop => Some(RtCommand::Stop),
            Self::SetLoop(looping) => Some(RtCommand::SetLoop(*looping)),
            Self::Seek(frame) => Some(RtCommand::Seek(*frame)),
            Self::SetBufferSize(_) | Self::SetBackend(_) | Self::LoadSource(_) => None,
        }
    }
}

/// The commands that the audio callback handles itself. `Copy` guarantees that
/// dropping one never frees memory on the audio thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RtCommand {
    Play,
    Pause,
    Stop,
    SetLoop(bool),
    Seek(u64),
}

/// An audio output API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    /// WASAPI in shared mode, or the system's default audio API outside Windows.
    Wasapi,
    #[cfg(all(windows, feature = "asio"))]
    Asio,
}

impl BackendKind {
    /// Every backend in this build, in the order to offer them.
    pub const ALL: &'static [Self] = &[
        Self::Wasapi,
        #[cfg(all(windows, feature = "asio"))]
        Self::Asio,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Wasapi if cfg!(windows) => "WASAPI",
            Self::Wasapi => "System default",
            #[cfg(all(windows, feature = "asio"))]
            Self::Asio => "ASIO",
        }
    }
}

/// The state of playback after the latest audio callback.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Telemetry {
    /// The next frame of the source to be rendered.
    pub position: usize,
    /// Buffer latency, see `AudioBackend::reported_latency`.
    pub latency_ms: f32,
    pub playing: bool,
    pub looping: bool,
    pub buffer_frames: u32,
    pub sample_rate: u32,
    /// The largest absolute sample value in the latest buffer.
    pub peak: f32,
}

/// Something the control thread tells the UI about.
#[derive(Debug, Clone, PartialEq)]
pub enum AudioEvent {
    /// A device was opened.
    DeviceOpened {
        backend: BackendKind,
        info: DeviceInfo,
    },
    /// A new source is ready to play. Sent once per load.
    SourceLoaded(SourceInfo),
    /// A command failed. Playback continues as before if it can.
    Error(String),
}

/// What the UI needs to know to display a source.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceInfo {
    pub name: String,
    pub frames: usize,
    /// The largest absolute sample value in each of a number of equal sections.
    pub peaks: Vec<f32>,
}

/// A description of the output device and how it is currently configured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub name: String,
    pub sample_rate: u32,
    pub channels: u16,
    /// Frames per callback. Zero if the host does not reveal it until a stream
    /// has been started.
    pub buffer_size: u32,
    pub backend_name: String,
}

pub type CommandSender = crossbeam_channel::Sender<AudioCommand>;
pub type CommandReceiver = crossbeam_channel::Receiver<AudioCommand>;
pub type EventSender = crossbeam_channel::Sender<AudioEvent>;
pub type EventReceiver = crossbeam_channel::Receiver<AudioEvent>;
pub type RtCommandSender = rtrb::Producer<RtCommand>;
pub type RtCommandReceiver = rtrb::Consumer<RtCommand>;
pub type TelemetryWriter = triple_buffer::Input<Telemetry>;
pub type TelemetryReader = triple_buffer::Output<Telemetry>;

/// Far more commands than a user can issue between two audio callbacks.
const RT_COMMAND_CAPACITY: usize = 256;

/// UI → control thread. Neither end is on the audio thread, so this may allocate.
pub fn command_channel() -> (CommandSender, CommandReceiver) {
    crossbeam_channel::unbounded()
}

/// Control thread → UI.
pub fn event_channel() -> (EventSender, EventReceiver) {
    crossbeam_channel::unbounded()
}

/// Control thread → audio callback. A queue, because every command counts.
pub fn rt_command_channel() -> (RtCommandSender, RtCommandReceiver) {
    rtrb::RingBuffer::new(RT_COMMAND_CAPACITY)
}

/// Audio callback → UI.
///
/// A triple buffer rather than an rtrb queue: the UI only ever wants the latest state,
/// and a queue would fill up while the window is minimised and not reading. Writing
/// never blocks, allocates or fails.
pub fn telemetry_channel() -> (TelemetryWriter, TelemetryReader) {
    triple_buffer::triple_buffer(&Telemetry::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_commands_round_trip() {
        let mut commands = vec![
            AudioCommand::Play,
            AudioCommand::Pause,
            AudioCommand::Stop,
            AudioCommand::SetLoop(true),
            AudioCommand::Seek(48_000),
            AudioCommand::SetBufferSize(256),
            AudioCommand::LoadSource("a.wav".into()),
        ];
        commands.extend(
            BackendKind::ALL
                .iter()
                .map(|b| AudioCommand::SetBackend(*b)),
        );

        let (sender, receiver) = command_channel();
        let sent = commands.clone();
        std::thread::spawn(move || {
            for command in sent {
                sender.send(command).unwrap();
            }
        });
        assert_eq!(receiver.iter().collect::<Vec<_>>(), commands);
    }

    #[test]
    fn real_time_commands_round_trip() {
        let commands = [
            (AudioCommand::Play, RtCommand::Play),
            (AudioCommand::Pause, RtCommand::Pause),
            (AudioCommand::Stop, RtCommand::Stop),
            (AudioCommand::SetLoop(true), RtCommand::SetLoop(true)),
            (AudioCommand::Seek(7), RtCommand::Seek(7)),
        ];
        let (mut sender, mut receiver) = rt_command_channel();
        for (command, _) in &commands {
            sender.push(command.real_time().unwrap()).unwrap();
        }
        for (_, expected) in commands {
            assert_eq!(receiver.pop(), Ok(expected));
        }
        assert!(receiver.pop().is_err());
    }

    #[test]
    fn stream_changes_are_not_real_time() {
        for command in [
            AudioCommand::SetBufferSize(256),
            AudioCommand::SetBackend(BackendKind::Wasapi),
            AudioCommand::LoadSource("a.wav".into()),
        ] {
            assert_eq!(command.real_time(), None);
        }
    }

    #[test]
    fn telemetry_reader_sees_the_latest_value() {
        let (mut writer, mut reader) = telemetry_channel();
        for position in 1..=10 {
            writer.write(Telemetry {
                position,
                ..Telemetry::default()
            });
        }
        assert_eq!(reader.read().position, 10);
    }
}
