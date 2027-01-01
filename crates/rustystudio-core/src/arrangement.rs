//! The arrangement: tracks, the clips on them, and conversions between musical time and
//! samples.
//!
//! Musical time is counted in beats from the start, and a beat is always a quarter note. The
//! control thread owns the arrangement. The UI has a copy to display, and the audio thread
//! gets a prepared version, see [`ArrangementSnapshot`](crate::mixer::ArrangementSnapshot).

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::Arc;

use serde_derive::{Deserialize, Serialize};

use crate::automation::AutomationLane;
use crate::input::InputSource;
use crate::instrument::{InstrumentKind, InstrumentSettings, SamplerSettings, SynthParams};
use crate::master::Master;
use crate::midi::MidiClip;
use crate::mixer::{Bus, Effect, Send, StripId};
use crate::plugin::PluginDescriptor;

pub const DEFAULT_BPM: f64 = 120.0;
pub const MIN_BPM: f64 = 20.0;
pub const MAX_BPM: f64 = 400.0;

/// The loudest that anything can be set to: about +6 dB.
pub const MAX_GAIN: f32 = 2.0;

/// The limits for [`Track::height`], in points.
pub const MIN_TRACK_HEIGHT: f32 = 30.0;
pub const MAX_TRACK_HEIGHT: f32 = 300.0;

/// The samples that each entry of [`Clip::peak`] covers.
pub const PEAK_FRAMES: usize = 256;

/// A shorter loop would only be a buzzing noise.
const MIN_LOOP_BEATS: f64 = 1.0 / 16.0;

/// Trimming and splitting do not make a clip shorter than this.
pub const MIN_CLIP_BEATS: f64 = 1.0 / 32.0;

/// The plugin of an effect or an instrument.
pub type PluginRef = PluginDescriptor;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track {
    /// Unique, and not used again after the track is removed.
    pub id: u64,
    pub name: String,
    /// A factor: 1 leaves the level unchanged. From 0 to [`MAX_GAIN`].
    pub gain: f32,
    /// From -1 (left) to 1 (right).
    pub pan: f32,
    pub mute: bool,
    pub solo: bool,
    /// Whether it gets what arrives from its `input_source`, for playing and for recording.
    pub armed: bool,
    /// What `armed` is about, see [`input`](crate::input). In project files that do not have it yet,
    /// arming was always about MIDI.
    #[serde(default)]
    pub input_source: InputSource,
    /// Whether the audio input can be heard through the track while it is armed for that. Arming the
    /// track turns it on, see [`set_armed`](Self::set_armed).
    #[serde(default)]
    pub monitor: bool,
    /// What plays the MIDI clips of the track. Its sound goes through the effects.
    pub instrument: Option<InstrumentKind>,
    /// What the user has set for the synthesizer. A new instrument begins with the defaults. These
    /// are left out of project files. The name of this field is older than all other instruments.
    #[serde(default, skip_serializing_if = "SynthParams::is_default")]
    pub instrument_params: SynthParams,
    /// The same for the sampler, including its sample.
    #[serde(default, skip_serializing_if = "SamplerSettings::is_default")]
    pub sampler: SamplerSettings,
    /// Which plugin the instrument is, if it is one. There always is one with
    /// [`InstrumentKind::Plugin`], and never otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument_plugin: Option<PluginRef>,
    /// Tells this plugin apart from others that were the instrument of the track before, while undoing can
    /// bring them back. Like an [`Effect::slot`], except that nothing outside of the program knows it.
    #[serde(skip)]
    pub instrument_slot: u32,
    /// What the sound goes through, in this order. At most
    /// [`MAX_EFFECTS_PER_STRIP`](crate::mixer::MAX_EFFECTS_PER_STRIP).
    #[serde(default)]
    pub effects: Vec<Effect>,
    /// To different buses, and at most
    /// [`MAX_SENDS_PER_TRACK`](crate::mixer::MAX_SENDS_PER_TRACK).
    pub sends: Vec<Send>,
    /// How high the track is in the timeline, in points, or `None` for the usual height. Only the UI
    /// cares about this. It is saved with the project, but cannot be undone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<f32>,
}

impl Track {
    pub fn new(id: u64, name: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            gain: 1.0,
            pan: 0.0,
            mute: false,
            solo: false,
            armed: false,
            input_source: InputSource::default(),
            monitor: false,
            instrument: None,
            instrument_params: SynthParams::default(),
            sampler: SamplerSettings::default(),
            instrument_plugin: None,
            instrument_slot: 0,
            effects: Vec::new(),
            sends: Vec::new(),
            height: None,
        }
    }

    /// Limits `gain` to the valid range.
    pub fn set_gain(&mut self, gain: f32) {
        if gain.is_finite() {
            self.gain = gain.clamp(0.0, MAX_GAIN);
        }
    }

    /// Limits `pan` to the valid range.
    pub fn set_pan(&mut self, pan: f32) {
        if pan.is_finite() {
            self.pan = pan.clamp(-1.0, 1.0);
        }
    }

    /// Limits `height` to the valid range, in whole points.
    pub fn set_height(&mut self, height: Option<f32>) {
        let height = height.filter(|height| height.is_finite());
        self.height = height.map(|height| height.round().clamp(MIN_TRACK_HEIGHT, MAX_TRACK_HEIGHT));
    }

    /// The name of its instrument, for display.
    pub fn instrument_name(&self) -> Option<&str> {
        let kind = self.instrument?;
        let plugin = self.instrument_plugin.as_ref();
        Some(plugin.map_or(kind.name(), |plugin| &plugin.name))
    }

    /// Everything that the user has set for its instrument. `None` if it has none, or if it is a
    /// plugin.
    pub fn instrument_settings(&self) -> Option<InstrumentSettings> {
        Some(match self.instrument? {
            InstrumentKind::Synth => self.instrument_params.into(),
            InstrumentKind::Sampler => self.sampler.clone().into(),
            InstrumentKind::Plugin => return None,
        })
    }

    /// The value of a parameter of its instrument, or `None` if that has no such parameter. For plugins,
    /// ask the plugin.
    pub fn instrument_param(&self, param_id: u32) -> Option<f64> {
        match self.instrument? {
            InstrumentKind::Synth => self.instrument_params.get(param_id),
            InstrumentKind::Sampler => self.sampler.get(param_id),
            InstrumentKind::Plugin => None,
        }
    }

    /// Sets a parameter of its instrument to the nearest valid value. Returns `false` and changes
    /// nothing if there is none, or if this is not a number.
    pub fn set_instrument_param(&mut self, param_id: u32, value: f64) -> bool {
        match self.instrument {
            Some(InstrumentKind::Synth) => self.instrument_params.set(param_id, value),
            Some(InstrumentKind::Sampler) => self.sampler.set(param_id, value),
            Some(InstrumentKind::Plugin) | None => false,
        }
    }

    /// Arms the track for its source, or disarms it. While it is armed for audio, the input can be heard
    /// through it.
    pub fn set_armed(&mut self, armed: bool) {
        self.armed = armed;
        self.monitor = self.takes_audio();
    }

    /// Changes what arming the track means. The same goes for what can be heard.
    pub fn set_input_source(&mut self, source: InputSource) {
        self.input_source = source;
        self.monitor = self.takes_audio();
    }

    /// Whether it gets what MIDI devices send.
    pub fn takes_midi(&self) -> bool {
        self.armed && self.input_source == InputSource::Midi
    }

    /// Whether it is armed for the audio input.
    pub fn takes_audio(&self) -> bool {
        self.armed && self.input_source == InputSource::Audio
    }

    /// Whether the audio input can be heard through it.
    pub fn monitors_input(&self) -> bool {
        self.takes_audio() && self.monitor
    }
}

/// A piece of an audio file on a track. It always plays at its original speed.
///
/// Editing a clip never touches the file: trimming only changes which part of it is played,
/// and several clips can play parts of the same one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    /// Unique, and not used again after the clip is deleted.
    pub id: u64,
    pub track_id: u64,
    pub start_beat: f64,
    /// Follows the tempo, so that the clip keeps its duration.
    pub length_beats: f64,
    pub source_path: PathBuf,
    /// The imported audio that the clip plays. Clips that were split off or copied from each
    /// other have the same.
    pub source_id: u64,
    /// The length of the whole file.
    pub source_samples: usize,
    /// Where in the file the clip begins.
    pub offset_samples: usize,
    /// The file's sample rate, which everything that is counted in samples refers to.
    pub sample_rate: u32,
    /// The lowest and highest value in every [`PEAK_FRAMES`] samples of the whole file. Not
    /// saved, because it can be calculated from the file.
    #[serde(skip)]
    pub peak: Arc<Vec<(f32, f32)>>,
    /// Whether the project has been opened without the audio of this clip, because the file is
    /// gone, or because the device has another sample rate. The clip is silent, and otherwise
    /// like any other. Only opening the project again changes this, so it is not saved.
    #[serde(skip)]
    pub missing: bool,
}

impl Clip {
    pub fn end_beat(&self) -> f64 {
        self.start_beat + self.length_beats
    }

    /// The file name, for display.
    pub fn name(&self) -> String {
        let name = self.source_path.file_name();
        name.unwrap_or(self.source_path.as_os_str())
            .to_string_lossy()
            .into_owned()
    }

    /// Moves the beginning of the clip and leaves the rest where it is. It cannot begin
    /// before the file does.
    pub fn trim_left(&mut self, start_beat: f64, bpm: f64) {
        let to_samples = |beats| beats_to_samples(beats, bpm, self.sample_rate);
        let start = to_samples(self.start_beat);
        let earliest = start.saturating_sub(self.offset_samples);
        let earliest = samples_to_beats(earliest, bpm, self.sample_rate).min(self.start_beat);
        let end_beat = self.end_beat();
        let latest = end_beat - MIN_CLIP_BEATS.min(self.length_beats);
        let new_beat = start_beat.min(latest).max(earliest);

        // Whole samples, as the mixer places them. So everything that stays audible stays
        // exactly where it was.
        let new_start = to_samples(new_beat);
        self.offset_samples = (self.offset_samples + new_start).saturating_sub(start);
        self.start_beat = new_beat;
        self.length_beats = end_beat - new_beat;
    }

    /// Changes the length of the clip. It cannot go on after the end of the file.
    pub fn trim_right(&mut self, length_beats: f64, bpm: f64) {
        let rest = self.source_samples.saturating_sub(self.offset_samples);
        let longest = samples_to_beats(rest, bpm, self.sample_rate);
        let shortest = MIN_CLIP_BEATS.min(self.length_beats);
        self.length_beats = length_beats.min(longest).max(shortest);
    }

    /// Ends the clip at a beat and returns the part after it as a clip with the ID `new_id`.
    /// Both play on from one to the other without a gap. `None` if the beat is not inside the
    /// clip or too close to its ends.
    pub fn split_off(&mut self, at_beat: f64, bpm: f64, new_id: u64) -> Option<Self> {
        if !self.can_split_at(at_beat) {
            return None;
        }
        let to_samples = |beats| beats_to_samples(beats, bpm, self.sample_rate);
        let played = to_samples(at_beat).saturating_sub(to_samples(self.start_beat));
        let right = Self {
            id: new_id,
            start_beat: at_beat,
            length_beats: self.end_beat() - at_beat,
            offset_samples: self.offset_samples + played,
            ..self.clone()
        };
        self.length_beats = at_beat - self.start_beat;
        Some(right)
    }

    fn can_split_at(&self, beat: f64) -> bool {
        ClipRef::from(self).can_split_at(beat)
    }
}

/// A clip of either kind, for everything that works on both. They share their IDs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AnyClip {
    Audio(Clip),
    Midi(MidiClip),
}

/// Like [`AnyClip`], but only a reference to it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ClipRef<'a> {
    Audio(&'a Clip),
    Midi(&'a MidiClip),
}

impl From<Clip> for AnyClip {
    fn from(clip: Clip) -> Self {
        Self::Audio(clip)
    }
}

impl From<MidiClip> for AnyClip {
    fn from(clip: MidiClip) -> Self {
        Self::Midi(clip)
    }
}

impl<'a> From<&'a Clip> for ClipRef<'a> {
    fn from(clip: &'a Clip) -> Self {
        Self::Audio(clip)
    }
}

impl<'a> From<&'a MidiClip> for ClipRef<'a> {
    fn from(clip: &'a MidiClip) -> Self {
        Self::Midi(clip)
    }
}

impl<'a> From<&'a AnyClip> for ClipRef<'a> {
    fn from(clip: &'a AnyClip) -> Self {
        clip.as_ref()
    }
}

impl<'a> ClipRef<'a> {
    pub fn id(self) -> u64 {
        match self {
            Self::Audio(clip) => clip.id,
            Self::Midi(clip) => clip.id,
        }
    }

    pub fn track_id(self) -> u64 {
        match self {
            Self::Audio(clip) => clip.track_id,
            Self::Midi(clip) => clip.track_id,
        }
    }

    pub fn start_beat(self) -> f64 {
        match self {
            Self::Audio(clip) => clip.start_beat,
            Self::Midi(clip) => clip.start_beat,
        }
    }

    pub fn length_beats(self) -> f64 {
        match self {
            Self::Audio(clip) => clip.length_beats,
            Self::Midi(clip) => clip.length_beats,
        }
    }

    pub fn end_beat(self) -> f64 {
        self.start_beat() + self.length_beats()
    }

    /// For display.
    pub fn name(self) -> Cow<'a, str> {
        match self {
            Self::Audio(clip) => clip.name().into(),
            Self::Midi(clip) => (&*clip.name).into(),
        }
    }

    pub fn to_owned(self) -> AnyClip {
        match self {
            Self::Audio(clip) => clip.clone().into(),
            Self::Midi(clip) => clip.clone().into(),
        }
    }

    /// Whether a beat is inside the clip and not too close to its ends.
    fn can_split_at(self, beat: f64) -> bool {
        beat - self.start_beat() >= MIN_CLIP_BEATS && self.end_beat() - beat >= MIN_CLIP_BEATS
    }
}

impl AnyClip {
    pub fn as_ref(&self) -> ClipRef<'_> {
        match self {
            Self::Audio(clip) => clip.into(),
            Self::Midi(clip) => clip.into(),
        }
    }

    pub(crate) fn set_id(&mut self, id: u64) {
        match self {
            Self::Audio(clip) => clip.id = id,
            Self::Midi(clip) => clip.id = id,
        }
    }

    /// Moves the clip, but not to before the start.
    pub fn move_to(&mut self, track_id: u64, start_beat: f64) {
        let (track, start) = match self {
            Self::Audio(clip) => (&mut clip.track_id, &mut clip.start_beat),
            Self::Midi(clip) => (&mut clip.track_id, &mut clip.start_beat),
        };
        *track = track_id;
        *start = start_beat.max(0.0);
    }

    /// See [`Clip::trim_left`] and [`MidiClip::trim_left`].
    pub fn trim_left(&mut self, start_beat: f64, bpm: f64) {
        match self {
            Self::Audio(clip) => clip.trim_left(start_beat, bpm),
            Self::Midi(clip) => clip.trim_left(start_beat),
        }
    }

    /// See [`Clip::trim_right`] and [`MidiClip::trim_right`].
    pub fn trim_right(&mut self, length_beats: f64, bpm: f64) {
        match self {
            Self::Audio(clip) => clip.trim_right(length_beats, bpm),
            Self::Midi(clip) => clip.trim_right(length_beats),
        }
    }

    /// Ends the clip at a beat and returns the part after it as a clip with the ID `new_id`.
    /// `None` if the beat is not inside the clip or too close to its ends.
    pub(crate) fn split_off(&mut self, at_beat: f64, bpm: f64, new_id: u64) -> Option<Self> {
        match self {
            Self::Audio(clip) => clip.split_off(at_beat, bpm, new_id).map(Self::Audio),
            Self::Midi(clip) => ClipRef::from(&*clip)
                .can_split_at(at_beat)
                .then(|| clip.split_off(at_beat, new_id).into()),
        }
    }

    /// Adapts a clip from another tempo. Audio keeps its duration, and notes keep their beats.
    pub(crate) fn change_tempo(&mut self, from: f64, to: f64) {
        if let Self::Audio(clip) = self {
            clip.length_beats *= to / from;
        }
    }
}

/// A range of time in beats.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TimeSelection {
    pub start: f64,
    pub end: f64,
}

/// The lines that edits snap to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SnapGrid {
    Bar,
    /// A beat.
    #[default]
    Quarter,
    Eighth,
}

impl SnapGrid {
    pub const ALL: [Self; 3] = [Self::Bar, Self::Quarter, Self::Eighth];

    pub fn label(self) -> &'static str {
        match self {
            Self::Bar => "Bar",
            Self::Quarter => "1/4",
            Self::Eighth => "1/8",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snap {
    pub enabled: bool,
    pub grid: SnapGrid,
}

impl Default for Snap {
    fn default() -> Self {
        Self {
            enabled: true,
            grid: SnapGrid::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Arrangement {
    pub bpm: f64,
    /// Beats per bar and the note value that counts as one, such as 4 and 4.
    pub time_sig: (u8, u8),
    pub tracks: Vec<Track>,
    /// The clips with audio, in the order of their IDs. Where clips overlap, all of them are
    /// heard.
    pub clips: Vec<Clip>,
    /// The clips with notes, in the order of their IDs. Those are different from the IDs of
    /// `clips`.
    pub midi_clips: Vec<MidiClip>,
    /// What the sends of tracks lead to. See the [`mixer`](crate::mixer) for how to change them.
    pub buses: Vec<Bus>,
    /// At most one for each parameter, in the order of their targets.
    pub automation: Vec<AutomationLane>,
    /// What to repeat while looping, or `None` for the whole arrangement.
    pub loop_range: Option<TimeSelection>,
    pub master: Master,
    pub snap: Snap,
    /// See [`next_clip_id`](Self::next_clip_id). Not saved, because an arrangement that is
    /// opened has no history that could mention the clips of the past.
    #[serde(skip)]
    pub unused_clip_id: u64,
}

impl Default for Arrangement {
    fn default() -> Self {
        Self {
            bpm: DEFAULT_BPM,
            time_sig: (4, 4),
            tracks: Vec::new(),
            clips: Vec::new(),
            midi_clips: Vec::new(),
            buses: Vec::new(),
            automation: Vec::new(),
            loop_range: None,
            master: Master::default(),
            snap: Snap::default(),
            unused_clip_id: 1,
        }
    }
}

impl Arrangement {
    pub fn track(&self, id: u64) -> Option<&Track> {
        self.tracks.iter().find(|track| track.id == id)
    }

    pub fn track_mut(&mut self, id: u64) -> Option<&mut Track> {
        self.tracks.iter_mut().find(|track| track.id == id)
    }

    pub fn clip(&self, id: u64) -> Option<&Clip> {
        self.clips.iter().find(|clip| clip.id == id)
    }

    /// A clip of either kind.
    pub fn any_clip(&self, id: u64) -> Option<ClipRef<'_>> {
        let audio = self.clip(id).map(ClipRef::Audio);
        audio.or_else(|| self.midi_clip(id).map(ClipRef::Midi))
    }

    /// The clips of both kinds, in the order of their IDs.
    pub fn all_clips(&self) -> impl Iterator<Item = ClipRef<'_>> {
        let mut audio = self.clips.iter().peekable();
        let mut midi = self.midi_clips.iter().peekable();
        std::iter::from_fn(move || {
            let audio_is_next = match (audio.peek(), midi.peek()) {
                (Some(audio), Some(midi)) => audio.id < midi.id,
                (next, _) => next.is_some(),
            };
            if audio_is_next {
                audio.next().map(ClipRef::Audio)
            } else {
                midi.next().map(ClipRef::Midi)
            }
        })
    }

    /// Adds a clip in the order of IDs, or replaces the one with the same ID.
    pub(crate) fn put_clip(&mut self, clip: AnyClip) {
        match clip {
            AnyClip::Audio(clip) => put(&mut self.clips, clip, |clip| clip.id),
            AnyClip::Midi(clip) => put(&mut self.midi_clips, clip, |clip| clip.id),
        }
    }

    pub(crate) fn remove_clips(&mut self, gone: impl Fn(ClipRef) -> bool) {
        self.clips.retain(|clip| !gone(clip.into()));
        self.midi_clips.retain(|clip| !gone(clip.into()));
    }

    /// Where a track is among the others, counted from the top.
    pub fn track_index(&self, id: u64) -> Option<usize> {
        self.tracks.iter().position(|track| track.id == id)
    }

    /// The ID that the next new clip gets. No clip has ever had it, not even one that was
    /// deleted, so that nothing can be mistaken for it.
    pub fn next_clip_id(&self) -> u64 {
        let highest = self.all_clips().map(|clip| clip.id() + 1).max();
        self.unused_clip_id.max(highest.unwrap_or(0))
    }

    /// Returns [`next_clip_id`](Self::next_clip_id) and makes sure that it is not used again.
    pub fn new_clip_id(&mut self) -> u64 {
        let id = self.next_clip_id();
        self.unused_clip_id = id + 1;
        id
    }

    /// Adds an empty track at the end. It gets the first free number as its name.
    pub fn add_track(&mut self, id: u64) {
        self.tracks.push(self.new_track(id));
    }

    /// The track that [`add_track`](Self::add_track) adds.
    pub fn new_track(&self, id: u64) -> Track {
        let name = (self.tracks.len() + 1..)
            .map(|number| format!("Track {number}"))
            .find(|name| self.tracks.iter().all(|track| track.name != *name))
            .unwrap_or_default();
        Track::new(id, name)
    }

    /// Removes a track with its clips and its automation.
    pub fn remove_track(&mut self, id: u64) {
        self.tracks.retain(|track| track.id != id);
        self.remove_clips(|clip| clip.track_id() == id);
        self.remove_automation(|target| target.strip() == Some(StripId::Track(id)));
    }

    /// Gives a track another instrument of the program, or takes the one that it has away. Returns
    /// whether that changes anything. If so, everything about the previous one is gone: what the user has set,
    /// and the automation of its parameters.
    ///
    /// An instrument is there to be played, so the source of a track becomes MIDI together with its first
    /// one. When the instrument is taken away, there is nothing left that could play MIDI, so the track
    /// gets audio again. If it already has an instrument, audio was chosen by the user, and stays. The
    /// input cannot be heard just because of that, even if the track is armed.
    pub fn set_instrument(&mut self, track_id: u64, instrument: Option<InstrumentKind>) -> bool {
        let is_new = |track: &Track| track.instrument != instrument;
        // A plugin takes more than that.
        instrument != Some(InstrumentKind::Plugin)
            && self.track(track_id).is_some_and(is_new)
            && self.replace_instrument(track_id, instrument, None)
    }

    /// Gives a track a plugin as its instrument, in the same way, even if it is the same as before.
    pub fn set_instrument_plugin(&mut self, track_id: u64, plugin: PluginRef) -> bool {
        self.replace_instrument(track_id, Some(InstrumentKind::Plugin), Some(plugin))
    }

    fn replace_instrument(
        &mut self,
        track_id: u64,
        instrument: Option<InstrumentKind>,
        plugin: Option<PluginRef>,
    ) -> bool {
        let Some(track) = self.track_mut(track_id) else {
            return false;
        };
        let is_first = track.instrument.is_none();
        track.instrument = instrument;
        track.instrument_plugin = plugin;
        track.instrument_params = SynthParams::default();
        track.sampler = SamplerSettings::default();
        let source = match (instrument, track.input_source) {
            (Some(_), InputSource::None) => InputSource::Midi,
            (Some(_), InputSource::Audio) if is_first => InputSource::Midi,
            (None, InputSource::Midi) => InputSource::Audio,
            (_, source) => source,
        };
        if source != track.input_source {
            track.input_source = source;
            track.monitor = false;
        }
        self.remove_automation(|target| target.is_of_instrument(track_id));
        true
    }

    /// Changes the tempo. Clips stay at their beat. Those with audio keep their duration in
    /// seconds, and those with notes their length in beats.
    pub fn set_bpm(&mut self, bpm: f64) {
        if !bpm.is_finite() {
            return;
        }
        let bpm = bpm.clamp(MIN_BPM, MAX_BPM);
        for clip in &mut self.clips {
            clip.length_beats *= bpm / self.bpm;
        }
        self.bpm = bpm;
    }

    /// Sets the range to loop, in either direction. `None`, or a range that is no range,
    /// stands for the whole arrangement.
    pub fn set_loop_range(&mut self, range: Option<TimeSelection>) {
        self.loop_range = range
            .filter(|range| range.start.is_finite() && range.end.is_finite())
            .map(|TimeSelection { start, end }| TimeSelection {
                start: start.min(end).max(0.0),
                end: start.max(end),
            })
            .filter(|range| range.end - range.start >= MIN_LOOP_BEATS);
    }

    /// What is repeated while looping. `None` if there is nothing to repeat.
    pub fn effective_loop(&self) -> Option<TimeSelection> {
        let everything = TimeSelection {
            start: 0.0,
            end: self.end_beat(),
        };
        self.loop_range
            .or_else(|| (everything.end > 0.0).then_some(everything))
    }

    /// Where the last clip ends.
    pub fn end_beat(&self) -> f64 {
        self.all_clips().map(ClipRef::end_beat).fold(0.0, f64::max)
    }

    /// The length of a bar in quarter notes.
    pub fn beats_per_bar(&self) -> f64 {
        let (count, note_value) = self.time_sig;
        f64::from(count.max(1)) * 4.0 / f64::from(note_value.max(1))
    }

    /// The distance of the lines of the grid, whether edits snap to them or not.
    pub fn grid_step(&self) -> f64 {
        match self.snap.grid {
            SnapGrid::Bar => self.beats_per_bar(),
            SnapGrid::Quarter => 1.0,
            SnapGrid::Eighth => 0.5,
        }
    }

    /// The distance of the lines that edits snap to, or `None` if they do not.
    pub fn snap_step(&self) -> Option<f64> {
        self.snap.enabled.then(|| self.grid_step())
    }

    /// The nearest line of the grid, or `beat` itself if snapping is off.
    pub fn snapped(&self, beat: f64) -> f64 {
        match self.snap_step() {
            Some(step) => (beat / step).round() * step,
            None => beat,
        }
    }

    /// Like [`snapped`](Self::snapped), for something that is moved away from `origin`. That
    /// attracts it just like a line does, so that something that is not on the grid can stay
    /// where it is.
    pub fn snapped_from(&self, origin: f64, beat: f64) -> f64 {
        let snapped = self.snapped(beat);
        if self.snap.enabled && (beat - origin).abs() <= (beat - snapped).abs() {
            origin
        } else {
            snapped
        }
    }

    /// Where to split a clip when the user points at `beat`: at the nearest line of the grid
    /// that is inside the clip, or exactly there if there is none or snapping is off. `None`
    /// if the beat is not inside the clip.
    pub fn split_beat<'a>(&self, clip: impl Into<ClipRef<'a>>, beat: f64) -> Option<f64> {
        let clip = clip.into();
        if !(clip.start_beat()..clip.end_beat()).contains(&beat) {
            return None;
        }
        let distance = |line: &f64| (line - beat).abs();
        self.snap_step()
            .and_then(|step| {
                let nearest = self.snapped(beat);
                [nearest - step, nearest, nearest + step]
                    .into_iter()
                    .filter(|line| clip.can_split_at(*line))
                    .min_by(|a, b| distance(a).total_cmp(&distance(b)))
            })
            .or_else(|| clip.can_split_at(beat).then_some(beat))
    }

    /// Whether a track can be heard: it is not muted, and is soloed if any track is.
    pub fn is_audible(&self, track: &Track) -> bool {
        let any_solo = self.tracks.iter().any(|track| track.solo);
        !track.mute && (track.solo || !any_solo)
    }
}

/// See [`Arrangement::put_clip`].
fn put<T>(clips: &mut Vec<T>, clip: T, id: impl Fn(&T) -> u64) {
    let index = clips.partition_point(|other| id(other) < id(&clip));
    match clips.get_mut(index).filter(|other| id(other) == id(&clip)) {
        Some(same) => *same = clip,
        None => clips.insert(index, clip),
    }
}

pub fn beats_to_seconds(beats: f64, bpm: f64) -> f64 {
    beats * 60.0 / bpm
}

pub fn seconds_to_beats(seconds: f64, bpm: f64) -> f64 {
    seconds * bpm / 60.0
}

/// Rounds to the nearest sample. Times before the start become zero.
pub fn seconds_to_samples(seconds: f64, sample_rate: u32) -> usize {
    // The conversion limits what is out of range.
    (seconds * f64::from(sample_rate)).round() as usize
}

/// Returns zero if the sample rate is not known yet.
pub fn samples_to_seconds(samples: usize, sample_rate: u32) -> f64 {
    match sample_rate {
        0 => 0.0,
        rate => samples as f64 / f64::from(rate),
    }
}

/// See [`seconds_to_samples`].
pub fn beats_to_samples(beats: f64, bpm: f64, sample_rate: u32) -> usize {
    seconds_to_samples(beats_to_seconds(beats, bpm), sample_rate)
}

/// See [`samples_to_seconds`].
pub fn samples_to_beats(samples: usize, bpm: f64, sample_rate: u32) -> f64 {
    seconds_to_beats(samples_to_seconds(samples, sample_rate), bpm)
}

/// The overview of a file for [`Clip::peak`].
pub fn peaks(samples: &[f32]) -> Vec<(f32, f32)> {
    samples
        .chunks(PEAK_FRAMES)
        .map(|chunk| {
            chunk
                .iter()
                .fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), sample| {
                    (low.min(*sample), high.max(*sample))
                })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(track_id: u64, start_beat: f64, length_beats: f64) -> Clip {
        Clip {
            id: 1,
            track_id,
            start_beat,
            length_beats,
            source_path: "samples/kick.wav".into(),
            source_id: 1,
            source_samples: beats_to_samples(length_beats, 120.0, 48_000),
            offset_samples: 0,
            sample_rate: 48_000,
            peak: Arc::default(),
            missing: false,
        }
    }

    #[test]
    fn time_converts_both_ways() {
        // At 120 bpm, a beat is half a second.
        assert_eq!(beats_to_seconds(3.0, 120.0), 1.5);
        assert_eq!(seconds_to_beats(1.5, 120.0), 3.0);
        assert_eq!(beats_to_samples(1.0, 120.0, 48_000), 24_000);
        assert_eq!(samples_to_beats(24_000, 120.0, 48_000), 1.0);
        assert_eq!(samples_to_seconds(22_050, 44_100), 0.5);
        assert_eq!(seconds_to_samples(0.5, 44_100), 22_050);
    }

    /// A clip that is imported at the playhead has to start at exactly that sample.
    #[test]
    fn samples_survive_the_way_through_beats() {
        for bpm in [120.0, 93.7, 174.0] {
            for sample_rate in [44_100, 48_000, 96_000] {
                for samples in [0, 1, 12_345, 48_000 * 60 * 90 + 7] {
                    let beats = samples_to_beats(samples, bpm, sample_rate);
                    assert_eq!(beats_to_samples(beats, bpm, sample_rate), samples);
                }
            }
        }
    }

    #[test]
    fn odd_times_are_harmless() {
        assert_eq!(beats_to_samples(-1.0, 120.0, 48_000), 0);
        assert_eq!(beats_to_samples(f64::NAN, 120.0, 48_000), 0);
        assert_eq!(samples_to_beats(100, 120.0, 0), 0.0);
    }

    #[test]
    fn tempo_changes_keep_the_duration_of_clips() {
        let mut arrangement = Arrangement {
            clips: vec![clip(1, 4.0, 8.0)],
            ..Arrangement::default()
        };
        let duration = |arrangement: &Arrangement| {
            beats_to_seconds(arrangement.clips[0].length_beats, arrangement.bpm)
        };
        assert_eq!(duration(&arrangement), 4.0);
        arrangement.set_bpm(60.0);
        assert_eq!(arrangement.clips[0].start_beat, 4.0);
        assert_eq!(arrangement.clips[0].length_beats, 4.0);
        assert_eq!(duration(&arrangement), 4.0);

        arrangement.set_bpm(1.0);
        assert_eq!(arrangement.bpm, MIN_BPM);
        arrangement.set_bpm(f64::NAN);
        assert_eq!(arrangement.bpm, MIN_BPM);
    }

    #[test]
    fn solo_silences_the_other_tracks_and_mute_always_counts() {
        let mut arrangement = Arrangement::default();
        for id in 1..=3 {
            arrangement.add_track(id);
        }
        let audible = |arrangement: &Arrangement| -> Vec<u64> {
            let tracks = arrangement.tracks.iter();
            tracks
                .filter(|track| arrangement.is_audible(track))
                .map(|track| track.id)
                .collect()
        };
        assert_eq!(audible(&arrangement), [1, 2, 3]);
        arrangement.tracks[0].mute = true;
        assert_eq!(audible(&arrangement), [2, 3]);
        arrangement.tracks[1].solo = true;
        assert_eq!(audible(&arrangement), [2]);
        arrangement.tracks[0].solo = true;
        assert_eq!(audible(&arrangement), [2]);
        arrangement.tracks[0].mute = false;
        assert_eq!(audible(&arrangement), [1, 2]);
    }

    #[test]
    fn tracks_get_free_names_and_take_their_clips_along() {
        let mut arrangement = Arrangement::default();
        for id in 1..=3 {
            arrangement.add_track(id);
        }
        arrangement.clips = vec![clip(1, 0.0, 1.0), clip(2, 0.0, 9.0)];
        arrangement.remove_track(2);
        assert_eq!(arrangement.end_beat(), 1.0);
        arrangement.add_track(4);
        let names: Vec<&str> = arrangement.tracks.iter().map(|t| &*t.name).collect();
        assert_eq!(names, ["Track 1", "Track 3", "Track 4"]);
    }

    #[test]
    fn loops_the_range_or_everything() {
        let mut arrangement = Arrangement::default();
        assert_eq!(arrangement.effective_loop(), None);
        arrangement.clips = vec![clip(1, 2.0, 4.0), clip(1, 1.0, 1.0)];
        let range = |start, end| Some(TimeSelection { start, end });
        assert_eq!(arrangement.effective_loop(), range(0.0, 6.0));
        arrangement.set_loop_range(range(4.0, 1.0));
        assert_eq!(arrangement.effective_loop(), range(1.0, 4.0));
        for invalid in [range(3.0, 3.0), range(f64::NAN, 1.0), None] {
            arrangement.set_loop_range(invalid);
            assert_eq!(arrangement.loop_range, None);
        }
    }

    #[test]
    fn bars_depend_on_the_time_signature() {
        let bar = |time_sig| {
            Arrangement {
                time_sig,
                ..Arrangement::default()
            }
            .beats_per_bar()
        };
        assert_eq!((bar((4, 4)), bar((3, 4)), bar((6, 8))), (4.0, 3.0, 3.0));
    }

    #[test]
    fn track_values_are_limited() {
        let mut track = Track::new(1, "a");
        track.set_gain(9.0);
        track.set_pan(-9.0);
        assert_eq!((track.gain, track.pan), (MAX_GAIN, -1.0));
        track.set_gain(f32::NAN);
        track.set_pan(f32::NAN);
        assert_eq!((track.gain, track.pan), (MAX_GAIN, -1.0));
        for (height, expected) in [
            (Some(100.4), Some(100.0)),
            (Some(1.0), Some(MIN_TRACK_HEIGHT)),
            (Some(1e9), Some(MAX_TRACK_HEIGHT)),
            (Some(f32::NAN), None),
            (None, None),
        ] {
            track.set_height(height);
            assert_eq!(track.height, expected);
        }
    }

    /// The start, the length and the offset in beats. At 120 bpm, a beat is 24000 samples.
    fn shape(clip: &Clip) -> (f64, f64, f64) {
        let offset = clip.offset_samples as f64 / 24_000.0;
        (clip.start_beat, clip.length_beats, offset)
    }

    #[test]
    fn the_source_of_a_track_follows_its_instrument() {
        let synth = Some(InstrumentKind::Synth);
        let mut arrangement = Arrangement::default();
        arrangement.add_track(1);
        let track = &arrangement.tracks[0];
        assert_eq!(
            (track.input_source, track.monitor),
            (InputSource::Audio, false)
        );
        let sampler = Some(InstrumentKind::Sampler);
        for chosen in InputSource::ALL {
            arrangement.tracks[0].input_source = chosen;
            arrangement.set_instrument(1, synth);
            assert_eq!(arrangement.tracks[0].input_source, InputSource::Midi);
            // The same one again does not change what the user has chosen since then.
            arrangement.tracks[0].input_source = InputSource::None;
            arrangement.set_instrument(1, synth);
            assert_eq!(arrangement.tracks[0].input_source, InputSource::None);
            // Another one only does if there was nothing.
            arrangement.set_instrument(1, sampler);
            assert_eq!(arrangement.tracks[0].input_source, InputSource::Midi);
            arrangement.tracks[0].input_source = InputSource::Audio;
            arrangement.set_instrument(1, synth);
            assert_eq!(arrangement.tracks[0].input_source, InputSource::Audio);
            arrangement.tracks[0].input_source = chosen;
            arrangement.set_instrument(1, None);
            let expected = match chosen {
                InputSource::None => InputSource::None,
                InputSource::Audio | InputSource::Midi => InputSource::Audio,
            };
            assert_eq!(arrangement.tracks[0].input_source, expected);
        }
        assert!(!arrangement.tracks[0].armed);

        // An armed track does not open the microphone just because it has lost its instrument.
        arrangement.set_instrument(1, synth);
        arrangement.tracks[0].set_input_source(InputSource::Midi);
        arrangement.tracks[0].set_armed(true);
        arrangement.set_instrument(1, None);
        let track = &arrangement.tracks[0];
        assert!(track.takes_audio() && !track.monitors_input());
        // The other way round, it is closed.
        arrangement.tracks[0].set_armed(true);
        assert!(arrangement.tracks[0].monitors_input());
        arrangement.set_instrument(1, synth);
        let track = &arrangement.tracks[0];
        assert!(track.takes_midi() && !track.monitor);
    }

    #[test]
    fn a_track_that_is_armed_for_audio_can_be_heard() {
        use InputSource::{Audio, Midi, None};
        let mut track = Track::new(1, "");
        for (source, armed, heard) in [
            (Audio, false, false),
            (Audio, true, true),
            (Midi, true, false),
            (Audio, true, true),
            (None, true, false),
            (None, false, false),
            (Audio, false, false),
        ] {
            track.set_input_source(source);
            track.set_armed(armed);
            assert_eq!((track.monitor, track.monitors_input()), (heard, heard));
        }
        // In the other order as well.
        track.set_input_source(Midi);
        track.set_armed(true);
        track.set_input_source(Audio);
        assert!(track.monitors_input());
        track.set_armed(false);
        assert!(!track.monitor);
    }

    #[test]
    fn the_source_decides_what_arming_means() {
        let mut track = Track::new(1, "");
        for source in InputSource::ALL {
            track.input_source = source;
            for (armed, monitor) in [(false, false), (false, true), (true, false), (true, true)] {
                (track.armed, track.monitor) = (armed, monitor);
                let is_audio = source == InputSource::Audio;
                assert_eq!(track.takes_midi(), armed && source == InputSource::Midi);
                assert_eq!(track.takes_audio(), armed && is_audio);
                assert_eq!(track.monitors_input(), armed && monitor && is_audio);
            }
        }
    }

    #[test]
    fn trimming_left_keeps_the_audio_in_place() {
        let mut clip = clip(1, 4.0, 8.0);
        clip.trim_left(6.0, 120.0);
        assert_eq!(shape(&clip), (6.0, 6.0, 2.0));
        clip.trim_left(5.0, 120.0);
        assert_eq!(shape(&clip), (5.0, 7.0, 1.0));
        // The file begins at beat 4, no matter how often it is trimmed.
        clip.trim_left(1.0, 120.0);
        assert_eq!(shape(&clip), (4.0, 8.0, 0.0));
        // Something is always left.
        clip.trim_left(100.0, 120.0);
        assert_eq!(clip.length_beats, MIN_CLIP_BEATS);
        assert_eq!(clip.end_beat(), 12.0);

        // The arrangement begins at zero, even if the file has more in front.
        let mut early = self::clip(1, 0.5, 4.0);
        early.offset_samples = 48_000;
        early.trim_left(-3.0, 120.0);
        assert_eq!(shape(&early), (0.0, 4.5, 1.5));
    }

    #[test]
    fn trimming_right_ends_with_the_file() {
        let mut clip = clip(1, 4.0, 8.0);
        clip.trim_right(3.0, 120.0);
        assert_eq!(shape(&clip), (4.0, 3.0, 0.0));
        clip.trim_left(5.0, 120.0);
        clip.trim_right(100.0, 120.0);
        assert_eq!(shape(&clip), (5.0, 7.0, 1.0));
        clip.trim_right(-1.0, 120.0);
        assert_eq!(clip.length_beats, MIN_CLIP_BEATS);

        // Shorter than the minimum to begin with.
        let mut short = self::clip(1, 0.0, 0.01);
        short.trim_right(9.0, 120.0);
        assert_eq!(short.length_beats, 0.01);
        short.trim_left(9.0, 120.0);
        assert_eq!(shape(&short), (0.0, 0.01, 0.0));
    }

    #[test]
    fn both_halves_of_a_split_clip_share_the_file() {
        let mut left = clip(1, 4.0, 8.0);
        left.trim_left(5.0, 120.0);
        let right = left.split_off(7.5, 120.0, 9).unwrap();
        assert_eq!(shape(&left), (5.0, 2.5, 1.0));
        assert_eq!(shape(&right), (7.5, 4.5, 3.5));
        assert_eq!((left.id, right.id), (1, 9));
        assert_eq!(left.source_id, right.source_id);
        assert_eq!(left.source_path, right.source_path);
        for outside in [4.0, 5.0, 5.001, 7.5, 20.0, f64::NAN] {
            assert_eq!(left.split_off(outside, 120.0, 10), None);
        }
        assert_eq!(shape(&left), (5.0, 2.5, 1.0));
    }

    /// Beats do not fall on whole samples in general. Nothing may be lost or doubled anyway.
    #[test]
    fn edits_are_exact_to_the_sample() {
        for bpm in [93.7, 120.0, 131.1] {
            let sample = |beat| beats_to_samples(beat, bpm, 48_000);
            let mut left = clip(1, 1.3, 9.0);
            left.source_samples = usize::MAX / 2;
            // The sample of the file that is played at the start of the arrangement.
            let origin = |clip: &Clip| sample(clip.start_beat) - clip.offset_samples;
            let before = origin(&left);
            for beat in [2.0, 3.7, 1.4, 2.9] {
                left.trim_left(beat, bpm);
                assert_eq!(origin(&left), before);
            }
            let right = left.split_off(4.123, bpm, 2).unwrap();
            assert_eq!(origin(&right), before);
            assert_eq!(sample(left.end_beat()), sample(right.start_beat));
            left.trim_left(0.0, bpm);
            assert_eq!((origin(&left), left.offset_samples), (before, 0));
        }
    }

    #[test]
    fn snaps_to_the_nearest_line() {
        let mut arrangement = Arrangement::default();
        // Beats are the default.
        let snap = |arrangement: &Arrangement| {
            [0.2, 0.6, 1.3, 5.9, 6.1].map(|beat| arrangement.snapped(beat))
        };
        assert_eq!(snap(&arrangement), [0.0, 1.0, 1.0, 6.0, 6.0]);
        arrangement.snap.grid = SnapGrid::Eighth;
        assert_eq!(snap(&arrangement), [0.0, 0.5, 1.5, 6.0, 6.0]);
        arrangement.snap.grid = SnapGrid::Bar;
        assert_eq!(snap(&arrangement), [0.0, 0.0, 0.0, 4.0, 8.0]);
        arrangement.time_sig = (3, 4);
        assert_eq!(snap(&arrangement), [0.0, 0.0, 0.0, 6.0, 6.0]);
        arrangement.snap.enabled = false;
        assert_eq!(snap(&arrangement), [0.2, 0.6, 1.3, 5.9, 6.1]);
    }

    #[test]
    fn something_off_the_grid_can_stay_there() {
        let mut arrangement = Arrangement::default();
        assert_eq!(arrangement.snapped_from(1.3, 1.3), 1.3);
        assert_eq!(arrangement.snapped_from(1.3, 1.4), 1.3);
        assert_eq!(arrangement.snapped_from(1.3, 1.1), 1.0);
        assert_eq!(arrangement.snapped_from(1.3, 1.7), 2.0);
        assert_eq!(arrangement.snapped_from(1.3, 5.3), 5.0);
        arrangement.snap.enabled = false;
        assert_eq!(arrangement.snapped_from(1.3, 1.4), 1.4);
    }

    #[test]
    fn splits_on_the_grid_if_there_is_a_line_inside() {
        let mut arrangement = Arrangement::default();
        let long = clip(1, 0.5, 4.0);
        assert_eq!(arrangement.split_beat(&long, 2.4), Some(2.0));
        // The nearest lines are outside, so the next one is used.
        assert_eq!(arrangement.split_beat(&long, 0.6), Some(1.0));
        assert_eq!(arrangement.split_beat(&long, 4.4), Some(4.0));
        assert_eq!(arrangement.split_beat(&long, 4.6), None);
        assert_eq!(arrangement.split_beat(&long, 0.4), None);
        // No line at all.
        let short = clip(1, 1.2, 0.5);
        assert_eq!(arrangement.split_beat(&short, 1.4), Some(1.4));
        assert_eq!(arrangement.split_beat(&short, 1.201), None);
        arrangement.snap.enabled = false;
        assert_eq!(arrangement.split_beat(&long, 2.4), Some(2.4));
    }

    #[test]
    fn clip_ids_are_not_used_again() {
        let mut arrangement = Arrangement::default();
        assert_eq!(
            (arrangement.new_clip_id(), arrangement.new_clip_id()),
            (1, 2)
        );
        arrangement.clips = vec![Clip {
            id: 7,
            ..clip(1, 0.0, 1.0)
        }];
        assert_eq!(arrangement.next_clip_id(), 8);
        assert_eq!(arrangement.new_clip_id(), 8);
        arrangement.clips.clear();
        assert_eq!(arrangement.new_clip_id(), 9);
    }

    fn midi_clip(id: u64, track_id: u64, start_beat: f64) -> MidiClip {
        MidiClip {
            id,
            track_id,
            start_beat,
            length_beats: 4.0,
            name: "Notes".into(),
            notes: Vec::new(),
        }
    }

    #[test]
    fn both_kinds_of_clips_share_their_ids() {
        let mut arrangement = Arrangement::default();
        arrangement.add_track(1);
        arrangement.add_track(2);
        for (id, is_midi) in [(4, false), (1, true), (3, false), (2, true), (5, true)] {
            arrangement.put_clip(if is_midi {
                midi_clip(id, 1, 20.0).into()
            } else {
                AnyClip::Audio(Clip {
                    id,
                    ..clip(2, 0.0, 1.0)
                })
            });
        }
        let ids = |arrangement: &Arrangement| -> Vec<u64> {
            arrangement.all_clips().map(ClipRef::id).collect()
        };
        assert_eq!(ids(&arrangement), [1, 2, 3, 4, 5]);
        assert_eq!(
            (arrangement.next_clip_id(), arrangement.end_beat()),
            (6, 24.0)
        );
        assert!(matches!(arrangement.any_clip(2), Some(ClipRef::Midi(_))));
        assert!(matches!(arrangement.any_clip(3), Some(ClipRef::Audio(_))));
        assert_eq!(arrangement.any_clip(9), None);
        // The tempo is no business of notes.
        arrangement.set_bpm(60.0);
        assert_eq!(arrangement.midi_clips[0].length_beats, 4.0);
        assert_eq!(arrangement.clips[0].length_beats, 0.5);

        arrangement.remove_track(1);
        assert_eq!(ids(&arrangement), [3, 4]);
        assert_eq!(arrangement.new_clip_id(), 5);
    }

    #[test]
    fn peaks_cover_every_sample() {
        let mut samples = vec![0.0; PEAK_FRAMES + 1];
        samples[3] = 0.9;
        samples[PEAK_FRAMES - 1] = -0.4;
        samples[PEAK_FRAMES] = 0.2;
        assert_eq!(peaks(&samples), [(-0.4, 0.9), (0.2, 0.2)]);
        assert!(peaks(&[]).is_empty());
    }

    #[test]
    fn clips_are_named_after_their_file() {
        assert_eq!(clip(1, 0.0, 1.0).name(), "kick.wav");
    }
}
