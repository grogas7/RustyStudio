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

use crate::arrangement::Arrangement;
use crate::edit::EditCommand;
use crate::mixer::{MAX_BUSES, MAX_TRACKS, StripId};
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
    /// Changes the arrangement in a way that can be undone.
    Edit(EditCommand),
    /// Takes back the last edit.
    Undo,
    /// Repeats the edit that was undone last.
    Redo,
    /// Adds an empty track at the end. An edit as well, but the control thread gives out IDs.
    AddTrack,
    /// Adds a WAV file to a track, which is an edit too. It has to have the device's sample
    /// rate.
    ImportClip {
        track_id: u64,
        path: PathBuf,
        start_beat: f64,
    },
    SetTrackGain {
        track_id: u64,
        gain: f32,
    },
    SetTrackPan {
        track_id: u64,
        pan: f32,
    },
    SetTrackMute {
        track_id: u64,
        mute: bool,
    },
    SetTrackSolo {
        track_id: u64,
        solo: bool,
    },
    /// How loud the sum of all tracks is. Not an edit, like the settings of a track.
    SetMasterGain(f32),
    /// Turns the limiter of the master on or off.
    SetLimiter(bool),
    /// Adds a bus at the end. Without a name, it gets a number. The control thread gives out
    /// the ID. Like everything about buses and sends, this is not an edit.
    AddBus {
        name: String,
    },
    /// Removes a bus with its plugin and all sends to it.
    RemoveBus {
        bus_id: u64,
    },
    RenameBus {
        bus_id: u64,
        name: String,
    },
    SetBusGain {
        bus_id: u64,
        gain_db: f32,
    },
    SetBusPan {
        bus_id: u64,
        pan: f32,
    },
    SetBusMute {
        bus_id: u64,
        mute: bool,
    },
    SetBusSolo {
        bus_id: u64,
        solo: bool,
    },
    /// Lets a track send to a bus, at 0 dB. A track always goes to the master as well.
    AddSend {
        track_id: u64,
        bus_id: u64,
    },
    SetSend {
        track_id: u64,
        bus_id: u64,
        level_db: f32,
        enabled: bool,
    },
    RemoveSend {
        track_id: u64,
        bus_id: u64,
    },
    /// The track or bus whose plugin parameters are part of the [`Telemetry`].
    SelectStrip {
        strip: StripId,
    },
    ScanPlugins,
    /// Loads a plugin onto a track, in place of the one that is there.
    SetTrackPlugin {
        track_id: u64,
        plugin: PluginDescriptor,
    },
    ClearTrackPlugin {
        track_id: u64,
    },
    /// The same for a bus.
    SetBusPlugin {
        bus_id: u64,
        plugin: PluginDescriptor,
    },
    ClearBusPlugin {
        bus_id: u64,
    },
    SetPluginParam {
        strip: StripId,
        param_id: u32,
        value: f64,
    },
    /// Opens the own window of a plugin, or brings it to the front.
    OpenPluginEditor {
        strip: StripId,
    },
    ClosePluginEditor {
        strip: StripId,
    },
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
            | Self::ScanPlugins
            | Self::OpenPluginEditor { .. }
            | Self::ClosePluginEditor { .. } => None,
            // Go to the audio thread as part of a snapshot, see the `mixer` module.
            Self::Edit(_)
            | Self::Undo
            | Self::Redo
            | Self::AddTrack
            | Self::ImportClip { .. }
            | Self::SetTrackGain { .. }
            | Self::SetTrackPan { .. }
            | Self::SetTrackMute { .. }
            | Self::SetTrackSolo { .. }
            | Self::SetMasterGain(_)
            | Self::SetLimiter(_)
            | Self::AddBus { .. }
            | Self::RemoveBus { .. }
            | Self::RenameBus { .. }
            | Self::SetBusGain { .. }
            | Self::SetBusPan { .. }
            | Self::SetBusMute { .. }
            | Self::SetBusSolo { .. }
            | Self::AddSend { .. }
            | Self::SetSend { .. }
            | Self::RemoveSend { .. }
            | Self::SelectStrip { .. }
            | Self::SetTrackPlugin { .. }
            | Self::ClearTrackPlugin { .. }
            | Self::SetBusPlugin { .. }
            | Self::ClearBusPlugin { .. } => None,
            // Goes to the audio thread through the plugin slot's own queue.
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
    /// The next sample of the arrangement to be rendered.
    pub position: usize,
    /// Buffer latency, see `AudioBackend::reported_latency`.
    pub latency_ms: f32,
    pub playing: bool,
    pub looping: bool,
    pub buffer_frames: u32,
    pub sample_rate: u32,
    /// The largest absolute sample value in the latest buffer.
    pub peak: f32,
    pub bpm: f64,
    pub track_count: usize,
    pub bus_count: usize,
    pub levels: TrackLevels,
    pub bus_levels: BusLevels,
    /// The levels of the left and right side of the master, after its limiter.
    pub master_levels: [f32; 2],
    /// By how much the limiter turns down the master at the moment. Zero if it has nothing to
    /// do.
    pub gain_reduction_db: f32,
    /// The track or bus that `loaded_plugin` and `params` are about. `None` if the selected one
    /// has no plugin.
    pub plugin_strip: Option<StripId>,
    pub loaded_plugin: Option<PluginName>,
    /// Current values of the plugin's parameters.
    pub params: ParamSnapshot,
}

/// The levels of up to `N` tracks or buses on the left and right side, from 0 to 1 and beyond
/// if they clip. Fixed in size so that the audio thread can write it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Levels<const N: usize>([[f32; 2]; N]);

pub type TrackLevels = Levels<MAX_TRACKS>;
pub type BusLevels = Levels<MAX_BUSES>;

impl<const N: usize> Levels<N> {
    /// Takes as many of `levels` as fit.
    pub fn new(levels: impl IntoIterator<Item = [f32; 2]>) -> Self {
        let mut all = Self::default();
        for (to, from) in all.0.iter_mut().zip(levels) {
            *to = from;
        }
        all
    }

    /// The levels of a track or bus, given its place in the arrangement.
    pub fn get(&self, index: usize) -> [f32; 2] {
        self.0.get(index).copied().unwrap_or_default()
    }
}

impl<const N: usize> Default for Levels<N> {
    fn default() -> Self {
        Self([[0.0; 2]; N])
    }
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
    /// The arrangement as it is now. Sent after every change.
    ArrangementChanged(Arrangement),
    /// Whether there is something to undo and to redo. Sent when that changes.
    HistoryChanged { can_undo: bool, can_redo: bool },
    /// A plugin scan is running and has finished `done` of `total` files.
    PluginScanProgress { done: usize, total: usize },
    /// The result of a plugin scan.
    PluginsScanned {
        plugins: Vec<PluginDescriptor>,
        skipped: Vec<SkippedPlugin>,
    },
    /// A track or bus has a plugin. Sent again if its parameters or its editor change.
    PluginLoaded {
        strip: StripId,
        descriptor: PluginDescriptor,
        params: Vec<ParamInfo>,
        editor: EditorState,
    },
    /// A track or bus has no plugin any more.
    PluginUnloaded { strip: StripId },
    /// A command failed. Playback continues as before if it can.
    Error(String),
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
            AudioCommand::Edit(EditCommand::RemoveTrack { track_id: 1 }),
            AudioCommand::Undo,
            AudioCommand::Redo,
            AudioCommand::AddTrack,
            AudioCommand::ImportClip {
                track_id: 1,
                path: "a.wav".into(),
                start_beat: 2.5,
            },
            AudioCommand::SetTrackGain {
                track_id: 1,
                gain: 0.5,
            },
            AudioCommand::SetMasterGain(0.5),
            AudioCommand::SetLimiter(true),
            AudioCommand::ScanPlugins,
            AudioCommand::ClearTrackPlugin { track_id: 1 },
            AudioCommand::AddBus {
                name: "Reverb".into(),
            },
            AudioCommand::RenameBus {
                bus_id: 1,
                name: "Hall".into(),
            },
            AudioCommand::SetBusGain {
                bus_id: 1,
                gain_db: -3.0,
            },
            AudioCommand::AddSend {
                track_id: 1,
                bus_id: 1,
            },
            AudioCommand::SetSend {
                track_id: 1,
                bus_id: 1,
                level_db: -6.0,
                enabled: true,
            },
            AudioCommand::ClearBusPlugin { bus_id: 1 },
            AudioCommand::RemoveBus { bus_id: 1 },
            AudioCommand::SetPluginParam {
                strip: StripId::Bus(1),
                param_id: 3,
                value: 0.5,
            },
            AudioCommand::OpenPluginEditor {
                strip: StripId::Track(1),
            },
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
            AudioCommand::Edit(EditCommand::ClearLoopRange),
            AudioCommand::Undo,
            AudioCommand::AddTrack,
            AudioCommand::SetTrackMute {
                track_id: 1,
                mute: true,
            },
            AudioCommand::SetSend {
                track_id: 1,
                bus_id: 1,
                level_db: 0.0,
                enabled: false,
            },
            AudioCommand::RemoveBus { bus_id: 1 },
            AudioCommand::ScanPlugins,
            AudioCommand::OpenPluginEditor {
                strip: StripId::Bus(1),
            },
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
    fn levels_hold_a_limited_number_of_values() {
        let many = || (0..100).map(|n| [n as f32, 0.5]);
        let levels = TrackLevels::new(many());
        assert_eq!((levels.get(3), levels.get(63)), ([3.0, 0.5], [63.0, 0.5]));
        assert_eq!((levels.get(64), levels.get(9_999)), ([0.0; 2], [0.0; 2]));
        let levels = BusLevels::new(many());
        assert_eq!((levels.get(15), levels.get(16)), ([15.0, 0.5], [0.0; 2]));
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
