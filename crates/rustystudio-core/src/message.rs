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
//!
//! MIDI has two queues of its own, both with room for [`MAX_MIDI_QUEUE`] entries:
//!
//! ```text
//!    MIDI device ──MidiEvent──▶ audio callback ──Recorded──▶ control thread
//!                    rtrb                         rtrb
//! ```
//!
//! If one of them is full, new entries are dropped and counted. Nobody ever waits.
//!
//! The audio input has a queue for its samples, from the callback of the input device to that of the
//! output. While audio is recorded, another one goes from there to a thread that writes the file. Both
//! are in `rustystudio-io` together with their ends, because nobody else has to do with them.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use crate::arrangement::{Arrangement, Snap};
use crate::automation::{AutomationLane, AutomationMode, AutomationTarget};
use crate::edit::{EditCommand, MixerEdit};
use crate::input::{InputDeviceInfo, InputSource, InputStatus, LatencyCompensation};
use crate::instrument::InstrumentKind;
use crate::midi::{MAX_MIDI_QUEUE, MidiEvent};
use crate::mixer::{MAX_BUSES, MAX_TRACKS, PluginPlace, StripId};
use crate::plugin::{EditorState, ParamInfo, PluginDescriptor, SkippedPlugin};
use crate::recovery::{Recoverable, RecoveryEntry, project_name};

/// A request from the UI to the control thread.
#[derive(Debug, Clone, PartialEq)]
pub enum AudioCommand {
    Play,
    Pause,
    /// Pauses and returns to the start.
    /// Also goes back to the start, see [`RtCommand::Stop`].
    Stop,
    /// Records what arrives from the MIDI and audio inputs to all tracks that are armed for it, from the
    /// playhead on, and plays if nothing does yet. Fails if there is no such track.
    StartRecord,
    /// Ends the recording, which becomes a clip on each armed track that got any notes or audio. Playback
    /// goes on. Pausing, stopping and seeking end a recording as well.
    StopRecord,
    SetLoop(bool),
    /// Moves the playhead to a frame of the source.
    Seek(u64),
    SetBufferSize(u32),
    /// Lets the driver of the output run at another sample rate, one of [`DeviceInfo::sample_rates`]. Its
    /// input follows, if it has one.
    SetSampleRate(u32),
    /// Opens a MIDI input by its name, in place of the one that is open. `None` only closes that.
    SetMidiInputPort {
        port: Option<String>,
    },
    /// Plays through the default output of another backend.
    SetBackend(BackendKind),
    /// Plays through another output of the same backend, by its name. `None` is the default one.
    SetOutputDevice {
        name: Option<String>,
    },
    /// Looks for outputs that have been plugged in or out.
    ListOutputDevices,
    /// Listens to an audio input, by its name, in place of the one that is open. `None` only closes
    /// that.
    SetInputDevice {
        name: Option<String>,
    },
    /// Looks for audio inputs that have been plugged in or out.
    ListInputDevices,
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
    /// Whether a track gets what arrives from its source, see [`input`](crate::input). For audio, that
    /// includes hearing it. Like the next but one, this cannot be undone, because undoing something else
    /// must not open a microphone.
    SetTrackArmed {
        track_id: u64,
        armed: bool,
    },
    /// What arming the track means. Unlike arming itself, this can be undone.
    SetTrackInputSource {
        track_id: u64,
        source: InputSource,
    },
    /// Whether the audio input can be heard through a track that is armed for it, if that is to be
    /// different from what [`SetTrackArmed`](Self::SetTrackArmed) has decided. The UI has no button for
    /// this.
    SetTrackMonitor {
        track_id: u64,
        monitor: bool,
    },
    /// How high a track is in the timeline, or `None` for the usual height. Makes no difference to the
    /// sound, but is saved with the project.
    SetTrackHeight {
        track_id: u64,
        height: Option<f32>,
    },
    SetTrackInstrument {
        track_id: u64,
        instrument: Option<InstrumentKind>,
    },
    /// Loads a plugin as the instrument of a track. [`SetTrackInstrument`](Self::SetTrackInstrument)
    /// removes it again. All others that are about a plugin work with the place that
    /// [`StripId::Instrument`] stands for.
    SetInstrumentPlugin {
        track_id: u64,
        plugin: PluginDescriptor,
    },
    /// Changes a parameter of the instrument of a track.
    SetInstrumentParam {
        track_id: u64,
        param_id: u32,
        value: f64,
    },
    /// Loads a WAV file into the sampler of a track. Any sample rate will do.
    LoadSample {
        track_id: u64,
        path: PathBuf,
    },
    /// Takes the sample out again.
    ClearSample {
        track_id: u64,
    },
    /// How loud the sum of all tracks is.
    SetMasterGain(f32),
    /// Turns the limiter of the master on or off.
    SetLimiter(bool),
    /// Adds a bus at the end. Without a name, it gets a number. The control thread gives out
    /// the ID.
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
    /// The plugin whose parameters are part of the [`Telemetry`]. There does not have to be one yet.
    SelectPlugin {
        place: PluginPlace,
    },
    /// Looks into every installed plugin, and remembers the results for the next start.
    ScanPlugins,
    /// Loads a plugin as one more effect of a track or bus, after those that are there.
    AddEffect {
        strip: StripId,
        plugin: PluginDescriptor,
    },
    /// Unloads an effect. The others stay. As long as that can be undone, the plugin stays ready.
    RemoveEffect {
        place: PluginPlace,
    },
    /// Lets the sound go past an effect, which stays loaded and keeps running.
    BypassEffect {
        place: PluginPlace,
        bypass: bool,
    },
    /// Moves an effect to another index among those of its track or bus.
    MoveEffect {
        place: PluginPlace,
        index: usize,
    },
    SetPluginParam {
        place: PluginPlace,
        param_id: u32,
        value: f64,
    },
    /// The user takes hold of a fader, a slider or the like. Everything that it does to the parameter until
    /// [`ReleaseControl`](Self::ReleaseControl) is one step to undo.
    TouchControl {
        target: AutomationTarget,
        /// Whether this goes on with what was the last step, if that was about the same parameter. A double
        /// click resets a fader, but its first click has moved it already.
        again: bool,
    },
    /// The user lets go of it.
    ReleaseControl,
    /// What happens when the user moves the control of a parameter that has no automation yet. If the mode is one
    /// that writes, a lane with that mode is created while playing. It is no part of the project.
    SetAutomationMode(AutomationMode),
    /// Opens the own window of a plugin, or brings it to the front.
    OpenPluginEditor {
        place: PluginPlace,
    },
    ClosePluginEditor {
        place: PluginPlace,
    },
    /// Restarts a plugin and asks it for its latency again. That is only needed for those that do not tell
    /// when it changes. The plugin is silent for a moment.
    RefreshLatency {
        place: PluginPlace,
    },
    /// Whether the windows of plugins stay in front of the window of the program, as they do at first. They
    /// are in the way of a question there.
    KeepEditorsInFront(bool),
    /// Replaces everything by a few empty tracks. Like the next two, this does not ask what to do
    /// with unsaved changes.
    NewProject,
    OpenProject {
        path: PathBuf,
    },
    /// Opens an autosaved copy, which counts as unsaved changes.
    RecoverProject {
        entry: RecoveryEntry,
    },
    /// Deletes an autosaved copy that was found when the program started.
    DiscardRecovery {
        entry: RecoveryEntry,
    },
    SaveProject {
        path: PathBuf,
    },
    /// The user wants to end the program, and does not need unsaved changes any more. Without this
    /// command, an autosaved copy stays, because the program may have crashed.
    CloseProject,
    SetPreferences(Preferences),
}

impl AudioCommand {
    /// Whether the command changes something that is saved with the project.
    pub fn changes_project(&self) -> bool {
        match self {
            Self::Edit(_)
            | Self::Undo
            | Self::Redo
            | Self::AddTrack
            | Self::ImportClip { .. }
            | Self::SetTrackGain { .. }
            | Self::SetTrackPan { .. }
            | Self::SetTrackMute { .. }
            | Self::SetTrackSolo { .. }
            | Self::SetTrackArmed { .. }
            | Self::SetTrackInputSource { .. }
            | Self::SetTrackMonitor { .. }
            | Self::SetTrackHeight { .. }
            | Self::SetTrackInstrument { .. }
            | Self::SetInstrumentPlugin { .. }
            | Self::SetInstrumentParam { .. }
            | Self::LoadSample { .. }
            | Self::ClearSample { .. }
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
            | Self::AddEffect { .. }
            | Self::RemoveEffect { .. }
            | Self::BypassEffect { .. }
            | Self::MoveEffect { .. }
            | Self::SetPluginParam { .. } => true,
            Self::Play
            | Self::Pause
            | Self::Stop
            | Self::StartRecord
            | Self::StopRecord
            | Self::SetLoop(_)
            | Self::Seek(_)
            | Self::SetBufferSize(_)
            | Self::SetSampleRate(_)
            | Self::SetMidiInputPort { .. }
            | Self::SetBackend(_)
            | Self::SetOutputDevice { .. }
            | Self::ListOutputDevices
            | Self::SetInputDevice { .. }
            | Self::ListInputDevices
            | Self::SelectPlugin { .. }
            | Self::ScanPlugins
            | Self::TouchControl { .. }
            | Self::ReleaseControl
            | Self::SetAutomationMode(_)
            | Self::OpenPluginEditor { .. }
            | Self::ClosePluginEditor { .. }
            | Self::RefreshLatency { .. }
            | Self::KeepEditorsInFront(_)
            | Self::NewProject
            | Self::OpenProject { .. }
            | Self::RecoverProject { .. }
            | Self::DiscardRecovery { .. }
            | Self::SaveProject { .. }
            | Self::CloseProject
            | Self::SetPreferences(_) => false,
        }
    }

    /// The edit that the command stands for, if it is one that anybody can carry out. The UI does so to show
    /// the result at once. Other commands can be undone as well, but take something that only the control
    /// thread has: a new ID, a loaded plugin or file, or the value of a plugin's parameter.
    pub fn as_edit(&self) -> Option<EditCommand> {
        Some(EditCommand::Mixer(match *self {
            Self::Edit(ref command) => return Some(command.clone()),
            Self::SetTrackGain { track_id, gain } => MixerEdit::SetTrackGain { track_id, gain },
            Self::SetTrackPan { track_id, pan } => MixerEdit::SetTrackPan { track_id, pan },
            Self::SetTrackMute { track_id, mute } => MixerEdit::SetTrackMute { track_id, mute },
            Self::SetTrackSolo { track_id, solo } => MixerEdit::SetTrackSolo { track_id, solo },
            Self::SetTrackInputSource { track_id, source } => MixerEdit::SetTrackInputSource {
                track_id,
                source,
                monitor: true,
            },
            Self::SetTrackInstrument {
                track_id,
                instrument,
            } => MixerEdit::SetInstrument {
                track_id,
                instrument,
            },
            Self::SetInstrumentParam {
                track_id,
                param_id,
                value,
            } => MixerEdit::SetInstrumentParam {
                track_id,
                param_id,
                value,
            },
            Self::ClearSample { track_id } => MixerEdit::SetSample {
                track_id,
                sample: None,
            },
            Self::SetMasterGain(gain) => MixerEdit::SetMasterGain { gain },
            Self::SetLimiter(on) => MixerEdit::SetLimiter { on },
            Self::RemoveBus { bus_id } => MixerEdit::RemoveBus { bus_id },
            Self::RenameBus { bus_id, ref name } => MixerEdit::RenameBus {
                bus_id,
                name: name.clone(),
            },
            Self::SetBusGain { bus_id, gain_db } => MixerEdit::SetBusGain { bus_id, gain_db },
            Self::SetBusPan { bus_id, pan } => MixerEdit::SetBusPan { bus_id, pan },
            Self::SetBusMute { bus_id, mute } => MixerEdit::SetBusMute { bus_id, mute },
            Self::SetBusSolo { bus_id, solo } => MixerEdit::SetBusSolo { bus_id, solo },
            Self::AddSend { track_id, bus_id } => MixerEdit::AddSend { track_id, bus_id },
            Self::SetSend {
                track_id,
                bus_id,
                level_db,
                enabled,
            } => MixerEdit::SetSend {
                track_id,
                bus_id,
                level_db,
                enabled,
            },
            Self::RemoveSend { track_id, bus_id } => MixerEdit::RemoveSend { track_id, bus_id },
            Self::RemoveEffect { place } => MixerEdit::RemoveEffect { place },
            Self::BypassEffect { place, bypass } => MixerEdit::BypassEffect { place, bypass },
            Self::MoveEffect { place, index } => MixerEdit::MoveEffect { place, index },
            _ => return None,
        }))
    }

    /// The command to forward to the audio callback, or `None` if the control thread
    /// has to handle it because it allocates, does I/O or rebuilds the stream.
    pub fn real_time(&self) -> Option<RtCommand> {
        match self {
            Self::Play => Some(RtCommand::Play),
            Self::Pause => Some(RtCommand::Pause),
            Self::Stop => Some(RtCommand::Stop),
            Self::StopRecord => Some(RtCommand::StopRecord),
            Self::SetLoop(looping) => Some(RtCommand::SetLoop(*looping)),
            Self::Seek(frame) => Some(RtCommand::Seek(*frame)),
            // No part of a snapshot, because it changes nothing about the sound.
            Self::SelectPlugin { place } => Some(RtCommand::SelectPlugin(*place)),
            // Needs an armed track.
            Self::StartRecord => None,
            Self::SetBufferSize(_)
            | Self::SetSampleRate(_)
            | Self::SetBackend(_)
            | Self::SetOutputDevice { .. }
            | Self::ListOutputDevices
            | Self::SetInputDevice { .. }
            | Self::ListInputDevices
            | Self::SetMidiInputPort { .. }
            | Self::ScanPlugins
            | Self::TouchControl { .. }
            | Self::ReleaseControl
            | Self::SetAutomationMode(_)
            | Self::OpenPluginEditor { .. }
            | Self::ClosePluginEditor { .. }
            | Self::RefreshLatency { .. }
            | Self::KeepEditorsInFront(_)
            | Self::NewProject
            | Self::OpenProject { .. }
            | Self::RecoverProject { .. }
            | Self::DiscardRecovery { .. }
            | Self::SaveProject { .. }
            | Self::CloseProject
            | Self::SetPreferences(_) => None,
            // Go to the audio thread as part of a snapshot, see the `mixer` module, or through a
            // queue of their own.
            Self::Edit(_)
            | Self::Undo
            | Self::Redo
            | Self::AddTrack
            | Self::ImportClip { .. }
            | Self::SetTrackGain { .. }
            | Self::SetTrackPan { .. }
            | Self::SetTrackMute { .. }
            | Self::SetTrackSolo { .. }
            | Self::SetTrackArmed { .. }
            | Self::SetTrackInputSource { .. }
            | Self::SetTrackMonitor { .. }
            | Self::SetTrackHeight { .. }
            | Self::SetTrackInstrument { .. }
            | Self::SetInstrumentPlugin { .. }
            | Self::SetInstrumentParam { .. }
            | Self::LoadSample { .. }
            | Self::ClearSample { .. }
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
            | Self::AddEffect { .. }
            | Self::RemoveEffect { .. }
            | Self::BypassEffect { .. }
            | Self::MoveEffect { .. } => None,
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
    /// Also goes back to the start: that of the loop if it is on, or else that of the arrangement.
    Stop,
    /// Plays and records. `audio` is whether that includes the audio input.
    Record {
        audio: bool,
    },
    StopRecord,
    SetLoop(bool),
    Seek(u64),
    /// Lets go of all notes, because nobody is left who would do it.
    ReleaseNotes,
    /// See [`AudioCommand::SelectPlugin`].
    SelectPlugin(PluginPlace),
}

/// What the user prefers, as far as the control thread needs to know.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Preferences {
    /// How new projects begin.
    pub snap: Snap,
    pub autosave: bool,
    /// How long after a change it is autosaved, in seconds.
    pub autosave_seconds: u32,
    /// For the next recording of audio.
    pub input_latency: LatencyCompensation,
}

/// The interval of [`Preferences::autosave_seconds`] unless the user chooses another one.
pub const DEFAULT_AUTOSAVE_SECONDS: u32 = 120;

impl Default for Preferences {
    fn default() -> Self {
        Self {
            snap: Snap::default(),
            autosave: true,
            autosave_seconds: DEFAULT_AUTOSAVE_SECONDS,
            input_latency: LatencyCompensation::default(),
        }
    }
}

impl Preferences {
    /// `None` if nothing is to be autosaved.
    pub fn autosave_interval(&self) -> Option<Duration> {
        let seconds = u64::from(self.autosave_seconds);
        self.autosave.then(|| Duration::from_secs(seconds))
    }
}

/// Which project is open.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProjectStatus {
    /// `None` if it has never been saved.
    pub path: Option<PathBuf>,
    /// Whether there may be changes that have not been saved.
    pub dirty: bool,
}

impl ProjectStatus {
    pub fn name(&self) -> String {
        project_name(self.path.as_deref())
    }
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

    /// What the default output of the backend is.
    pub fn default_output_label(self) -> &'static str {
        match self {
            Self::Wasapi => "System default",
            // There is no default one.
            #[cfg(all(windows, feature = "asio"))]
            Self::Asio => "First ASIO driver",
        }
    }

    /// The backend with this [`label`](Self::label), if it is part of this build.
    pub fn from_label(label: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|backend| backend.label() == label)
    }
}

/// The state of playback after the latest audio callback.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Telemetry {
    /// The next sample of the arrangement to be rendered.
    pub position: usize,
    /// Buffer latency, see `AudioBackend::reported_latency`.
    pub latency_ms: f32,
    /// By how many samples the whole mix is late in addition, because it waits for plugins. See
    /// [`compensation`](crate::mixer::compensation).
    pub plugin_latency: u32,
    /// What that would be without its limit. If this is more, something is heard too late.
    pub longest_latency: u32,
    pub playing: bool,
    pub looping: bool,
    pub recording: bool,
    /// How long the recording is so far, in samples. Zero without one.
    pub recorded_samples: usize,
    /// Whether a MIDI input is open.
    pub midi_input_active: bool,
    /// How many MIDI events were lost so far because a queue was full.
    pub midi_events_dropped: u32,
    pub buffer_frames: u32,
    pub sample_rate: u32,
    /// Whether an audio input is open.
    pub input_active: bool,
    /// The level of the audio input before it gets to any track, whether one monitors it or not. It
    /// falls slowly, like those of tracks.
    pub input_peak: f32,
    /// How many samples of the audio input were missing so far, and replaced by silence.
    pub input_underruns: u32,
    /// How many samples of the audio input got lost so far, because there was no room for them or
    /// they were too old.
    pub input_dropped: u32,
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
    /// The plugin that `loaded_plugin` and `params` are about. `None` if there is none at the selected
    /// place.
    pub plugin_place: Option<PluginPlace>,
    pub loaded_plugin: Option<PluginName>,
    /// Current values of the plugin's parameters.
    pub params: ParamSnapshot,
}

impl Telemetry {
    /// The latency of the plugins in milliseconds, and together with that of the device.
    pub fn latencies_ms(&self) -> (f32, f32) {
        let plugins = match self.sample_rate {
            0 => 0.0,
            rate => (f64::from(self.plugin_latency) * 1_000.0 / f64::from(rate)) as f32,
        };
        (plugins, self.latency_ms + plugins)
    }

    /// Whether there is more to wait for than the mixer does.
    pub fn exceeds_compensation(&self) -> bool {
        self.longest_latency > self.plugin_latency
    }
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
        for (to, from) in bytes.iter_mut().zip(name.bytes().take(len)) {
            *to = from;
        }
        Self { bytes, len }
    }

    pub fn as_str(&self) -> &str {
        let bytes = self.bytes.get(..self.len).unwrap_or_default();
        str::from_utf8(bytes).unwrap_or_default()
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
        /// The name that was asked for, or `None` for the default output.
        output: Option<String>,
    },
    /// The names of all outputs of the backend in use.
    OutputDevicesListed(Vec<String>),
    /// The audio input that is open now, if any. Sent when that changes.
    InputDeviceChanged {
        input: Option<InputStatus>,
        /// Why it is not the one that was asked for, or not there any more.
        problem: Option<String>,
    },
    /// All audio inputs.
    InputDevicesListed(Vec<InputDeviceInfo>),
    /// The arrangement as it is now. Sent after every change.
    ArrangementChanged(Arrangement),
    /// The lanes that are being written at the moment, as they are so far. They only become a part of the
    /// arrangement when that ends. Sent regularly in the meantime, and without any lanes at the end.
    AutomationWritten(Vec<AutomationLane>),
    /// Whether there is something to undo and to redo. Sent when that changes.
    HistoryChanged { can_undo: bool, can_redo: bool },
    /// The names of all MIDI inputs, and of the one that is open. Sent when either changes.
    MidiInputsChanged {
        ports: Vec<String>,
        open: Option<String>,
    },
    /// A plugin scan is running and has finished `done` of `total` files.
    PluginScanProgress { done: usize, total: usize },
    /// The result of a plugin scan. When the program starts, that of the last one.
    PluginsScanned {
        plugins: Vec<PluginDescriptor>,
        skipped: Vec<SkippedPlugin>,
        /// How many of the plugins that the last scan has found are gone.
        missing: usize,
    },
    /// There is a plugin at this place. Sent again if its parameters, editor or latency change.
    PluginLoaded {
        place: PluginPlace,
        descriptor: PluginDescriptor,
        params: Vec<ParamInfo>,
        editor: EditorState,
        /// By how many samples it delays the sound. `None` if it does not say. This is not a part
        /// of [`Telemetry::latency_ms`].
        latency: Option<u32>,
    },
    /// There is no plugin at this place any more.
    PluginUnloaded { place: PluginPlace },
    /// A parameter of a plugin has a new value, also because of undoing. The plugin itself may only know it
    /// after the next block.
    PluginParamChanged {
        place: PluginPlace,
        param_id: u32,
        value: f64,
    },
    /// Another project is open. The events after this one tell everything about it. The warnings
    /// are about what was not found or could not be restored.
    ProjectOpened { warnings: Vec<String> },
    /// The project is at the path of the last [`ProjectChanged`](Self::ProjectChanged), and has no
    /// unsaved changes.
    ProjectSaved,
    /// A project could not be opened or saved. The current one is as it was.
    ProjectFailed(String),
    /// The project has another path, or there are unsaved changes now, or none any more.
    ProjectChanged(ProjectStatus),
    /// The program did not end properly the last time, and there are copies of unsaved projects.
    RecoveryFound(Vec<Recoverable>),
    /// A command failed. Playback continues as before if it can.
    Error(String),
}

/// A description of the output device and how it is currently configured.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeviceInfo {
    pub name: String,
    pub sample_rate: u32,
    pub channels: u16,
    /// Frames per callback. Zero if the host does not reveal it until a stream
    /// has been started.
    pub buffer_size: u32,
    pub backend_name: String,
    /// The sample rates that can be chosen with [`AudioCommand::SetSampleRate`]. Empty if the rate is a matter
    /// of the system.
    pub sample_rates: Vec<u32>,
    /// How many input channels the driver of the output has, if the audio input has to come from the same
    /// driver. Then there is nothing to choose, and both share one sample rate and buffer size. `None` if
    /// inputs are devices of their own.
    pub driver_inputs: Option<u16>,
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

/// MIDI device → audio callback. The device has a thread of its own, which may not wait either.
pub fn midi_input_channel() -> (MidiInputSender, MidiInputReceiver) {
    let (sender, receiver) = rtrb::RingBuffer::new(MAX_MIDI_QUEUE);
    let dropped = Arc::new(AtomicU32::new(0));
    (
        MidiInputSender {
            events: sender,
            dropped: Arc::clone(&dropped),
        },
        MidiInputReceiver {
            events: receiver,
            dropped,
        },
    )
}

/// See [`midi_input_channel`].
pub struct MidiInputSender {
    events: rtrb::Producer<MidiEvent>,
    dropped: Arc<AtomicU32>,
}

impl MidiInputSender {
    /// Drops the event and counts it if the queue is full.
    pub fn send(&mut self, event: MidiEvent) {
        if self.events.push(event).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Stands in for a MIDI device in tests.
    #[cfg(feature = "test-plugin")]
    pub fn inject(&mut self, events: &[MidiEvent]) {
        for event in events {
            self.send(*event);
        }
    }
}

/// See [`midi_input_channel`]. None of its methods allocate, lock, wait or panic.
pub struct MidiInputReceiver {
    events: rtrb::Consumer<MidiEvent>,
    dropped: Arc<AtomicU32>,
}

impl MidiInputReceiver {
    pub fn receive(&mut self) -> Option<MidiEvent> {
        self.events.pop().ok()
    }

    /// Counts an event that was received but got lost afterwards.
    pub fn count_dropped(&self) {
        self.dropped.fetch_add(1, Ordering::Relaxed);
    }

    pub fn dropped(&self) -> u32 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// What the audio callback tells the control thread about a recording. Beats are those of the
/// playhead at the beginning of the audio block that the event belongs to, so nothing is more
/// exact than that.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Recorded {
    Started { beat: f64 },
    Event { beat: f64, event: MidiEvent },
    Stopped { beat: f64 },
}

pub type RecordingSender = rtrb::Producer<Recorded>;
pub type RecordingReceiver = rtrb::Consumer<Recorded>;

/// Audio callback → control thread.
pub fn recording_channel() -> (RecordingSender, RecordingReceiver) {
    rtrb::RingBuffer::new(MAX_MIDI_QUEUE)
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
            AudioCommand::SetSampleRate(48_000),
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
            AudioCommand::StartRecord,
            AudioCommand::StopRecord,
            AudioCommand::SetMidiInputPort {
                port: Some("Keys".into()),
            },
            AudioCommand::SetTrackArmed {
                track_id: 1,
                armed: true,
            },
            AudioCommand::SetTrackInputSource {
                track_id: 1,
                source: InputSource::Audio,
            },
            AudioCommand::SetTrackMonitor {
                track_id: 1,
                monitor: true,
            },
            AudioCommand::SetTrackHeight {
                track_id: 1,
                height: Some(80.0),
            },
            AudioCommand::SetInputDevice {
                name: Some("Microphone".into()),
            },
            AudioCommand::ListInputDevices,
            AudioCommand::SetTrackInstrument {
                track_id: 1,
                instrument: Some(InstrumentKind::Synth),
            },
            AudioCommand::LoadSample {
                track_id: 1,
                path: "kick.wav".into(),
            },
            AudioCommand::ClearSample { track_id: 1 },
            AudioCommand::OpenPluginEditor {
                place: StripId::Instrument(1).into(),
            },
            AudioCommand::SetMasterGain(0.5),
            AudioCommand::SetLimiter(true),
            AudioCommand::ScanPlugins,
            AudioCommand::RemoveEffect {
                place: PluginPlace::new(StripId::Track(1), 2),
            },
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
            AudioCommand::BypassEffect {
                place: PluginPlace::new(StripId::Bus(1), 1),
                bypass: true,
            },
            AudioCommand::MoveEffect {
                place: PluginPlace::new(StripId::Bus(1), 1),
                index: 0,
            },
            AudioCommand::RemoveBus { bus_id: 1 },
            AudioCommand::SetPluginParam {
                place: StripId::Bus(1).into(),
                param_id: 3,
                value: 0.5,
            },
            AudioCommand::OpenPluginEditor {
                place: StripId::Track(1).into(),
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
            (AudioCommand::StopRecord, RtCommand::StopRecord),
            (AudioCommand::SetLoop(true), RtCommand::SetLoop(true)),
            (AudioCommand::Seek(7), RtCommand::Seek(7)),
            (
                AudioCommand::SelectPlugin {
                    place: StripId::Bus(3).into(),
                },
                RtCommand::SelectPlugin(StripId::Bus(3).into()),
            ),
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
            AudioCommand::SetSampleRate(48_000),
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
            AudioCommand::StartRecord,
            AudioCommand::SetMidiInputPort { port: None },
            AudioCommand::ScanPlugins,
            AudioCommand::OpenPluginEditor {
                place: StripId::Bus(1).into(),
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
        assert_eq!(ParamSnapshot::new([1.0, 2.0]).values(), [1.0, 2.0]);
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
    fn a_full_midi_queue_drops_new_events() {
        let (mut sender, mut receiver) = midi_input_channel();
        let note = |index: usize| MidiEvent::note_on((index % 16) as u8, (index / 16) as u8, 1);
        for index in 0..MAX_MIDI_QUEUE + 3 {
            sender.send(note(index));
        }
        assert_eq!(receiver.dropped(), 3);
        // The first ones are still there.
        for index in 0..MAX_MIDI_QUEUE {
            assert_eq!(receiver.receive(), Some(note(index)));
        }
        assert_eq!(receiver.receive(), None);
        sender.inject(&[note(5)]);
        assert_eq!(receiver.receive(), Some(note(5)));
        receiver.count_dropped();
        assert_eq!(receiver.dropped(), 4);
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
