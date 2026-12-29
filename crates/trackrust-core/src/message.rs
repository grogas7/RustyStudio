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

use std::fmt;
use std::path::PathBuf;

use crate::plugin::{EditorState, ParamInfo, PluginDescriptor, SkippedPlugin};

/// A request from the UI to the control thread.
#[derive(Debug, Clone, PartialEq)]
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
    ScanPlugins,
    /// Replaces the plugin that the source plays through.
    LoadPlugin(PluginDescriptor),
    UnloadPlugin,
    SetPluginParam {
        param_id: u32,
        value: f64,
    },
    /// Opens the loaded plugin's own window, or brings it to the front.
    OpenPluginEditor,
    ClosePluginEditor,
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
            Self::SetBufferSize(_)
            | Self::SetBackend(_)
            | Self::LoadSource(_)
            | Self::ScanPlugins
            | Self::LoadPlugin(_)
            | Self::UnloadPlugin
            | Self::OpenPluginEditor
            | Self::ClosePluginEditor => None,
            // Goes to the audio thread too, but through the plugin slot's own queue.
            Self::SetPluginParam { .. } => None,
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
    pub loaded_plugin: Option<PluginName>,
    /// Current values of the loaded plugin's parameters.
    pub params: ParamSnapshot,
}

/// A plugin's name, cut off if it is very long. Stored inline because telemetry is
/// written on the audio thread, where a `String` would have to be allocated.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PluginName {
    bytes: [u8; Self::CAPACITY],
    len: usize,
}

impl PluginName {
    const CAPACITY: usize = 64;

    pub fn new(name: &str) -> Self {
        let len = name.floor_char_boundary(Self::CAPACITY);
        let mut bytes = [0; Self::CAPACITY];
        bytes[..len].copy_from_slice(&name.as_bytes()[..len]);
        Self { bytes, len }
    }

    pub fn as_str(&self) -> &str {
        str::from_utf8(&self.bytes[..self.len]).unwrap_or_default()
    }
}

impl fmt::Debug for PluginName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_str().fmt(f)
    }
}

/// The values of a plugin's first [`CAPACITY`](Self::CAPACITY) parameters, in the order
/// of [`AudioEvent::PluginLoaded`]. Fixed in size so that the audio thread can write it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParamSnapshot {
    values: [f64; Self::CAPACITY],
    len: usize,
}

impl ParamSnapshot {
    pub const CAPACITY: usize = 64;

    /// Takes as many of `values` as fit.
    pub fn new(values: impl IntoIterator<Item = f64>) -> Self {
        let mut snapshot = Self::default();
        for (slot, value) in snapshot.values.iter_mut().zip(values) {
            *slot = value;
            snapshot.len += 1;
        }
        snapshot
    }

    pub fn values(&self) -> &[f64] {
        self.values.get(..self.len).unwrap_or_default()
    }

    /// Updates one value. Ignores an index that is out of range.
    pub fn set(&mut self, index: usize, value: f64) {
        if index < self.len
            && let Some(slot) = self.values.get_mut(index)
        {
            *slot = value;
        }
    }
}

impl Default for ParamSnapshot {
    fn default() -> Self {
        Self {
            values: [0.0; Self::CAPACITY],
            len: 0,
        }
    }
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
    /// A plugin scan is running and has finished `done` of `total` files.
    PluginScanProgress {
        done: usize,
        total: usize,
    },
    /// The result of a plugin scan.
    PluginsScanned {
        plugins: Vec<PluginDescriptor>,
        skipped: Vec<SkippedPlugin>,
    },
    /// A plugin is in use. Sent again if its parameters or its editor change.
    PluginLoaded {
        descriptor: PluginDescriptor,
        params: Vec<ParamInfo>,
        editor: EditorState,
    },
    PluginUnloaded,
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
            AudioCommand::ScanPlugins,
            AudioCommand::UnloadPlugin,
            AudioCommand::SetPluginParam {
                param_id: 3,
                value: 0.5,
            },
            AudioCommand::OpenPluginEditor,
            AudioCommand::ClosePluginEditor,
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
            AudioCommand::ScanPlugins,
            AudioCommand::UnloadPlugin,
            AudioCommand::OpenPluginEditor,
            AudioCommand::ClosePluginEditor,
        ] {
            assert_eq!(command.real_time(), None);
        }
    }

    #[test]
    fn plugin_names_are_cut_at_a_character() {
        assert_eq!(PluginName::new("Gain").as_str(), "Gain");
        let long = "\u{e9}".repeat(40) + "x";
        assert_eq!(PluginName::new(&long).as_str(), "\u{e9}".repeat(32));
        let odd = format!("x{}", "\u{e9}".repeat(40));
        assert_eq!(PluginName::new(&odd).as_str().len(), 63);
    }

    #[test]
    fn param_snapshots_hold_a_limited_number_of_values() {
        let mut snapshot = ParamSnapshot::new([1.0, 2.0]);
        snapshot.set(1, 3.0);
        snapshot.set(2, 9.0);
        assert_eq!(snapshot.values(), [1.0, 3.0]);
        let full = ParamSnapshot::new((0..100).map(f64::from));
        assert_eq!(full.values().len(), ParamSnapshot::CAPACITY);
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
