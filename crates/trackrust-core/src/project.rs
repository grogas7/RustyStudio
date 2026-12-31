//! Project files.
//!
//! A [`Project`] is everything that is saved: the whole [`Arrangement`], including which plugins
//! are on which tracks, and the states of those plugins. It is written as
//! [RON](https://docs.rs/ron), which people can read:
//!
//! ```text
//! (
//!     format_version: 1,
//!     app_version: "0.1.0",
//!     saved_at: 1767000000,
//!     midi_input: None,
//!     arrangement: (bpm: 120.0, time_sig: (4, 4), tracks: [...], clips: [...], ...),
//!     plugin_states: [(strip: Track(1), state_method: NativeState, state: "...", params: [])],
//! )
//! ```
//!
//! # What is not in there
//!
//! Everything that only matters while the program runs: audio and its peaks, what is selected or
//! open, the history, and the settings of the program. Audio files are only referred to. If they
//! are in the folder of the project or below it, their paths are relative to it, so that the
//! folder can be moved or copied as a whole. That includes the samples of instruments. All other
//! paths are absolute, also those of plugins.
//!
//! A project does not say which sample rate the device should have. As there is no resampling
//! yet, a clip can only be played if the device has the sample rate of its file, just like when
//! a file is imported. Other clips stay silent until the project is opened again with a device
//! that fits, see [`Clip::missing`].
//!
//! # Versions
//!
//! `format_version` goes up whenever the meaning of a file changes. Older versions of the program
//! refuse to open it then. Newer versions convert older files, see `migrate`.
//!
//! Something new does not need another version as long as a file without it still means the same.
//! That is why the settings of instruments, which version 1 did not have at first, are only
//! written if they are different from their defaults: without them, an instrument sounds as it
//! always has. The same goes for another kind of instrument, such as the sampler, which older versions
//! of the program do not know: they cannot misunderstand such a file, because they refuse to read it.
//! The sources of tracks for their input are always written, because a file without them
//! is from a time when armed tracks and those with an instrument listened to MIDI.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::hash::Hash;
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use serde_derive::{Deserialize, Serialize};

use crate::arrangement::{Arrangement, Clip, ClipRef, MAX_BPM, MIN_BPM};
use crate::automation::{MAX_AUTOMATION_LANES, MAX_POINTS_PER_LANE};
use crate::files::{path_inside, to_ron, unix_time, without_mark, write_atomically};
use crate::input::InputSource;
use crate::instrument::{SamplerSettings, SynthParams};
use crate::midi::{MAX_NOTES_PER_CLIP, MidiNote};
use crate::mixer::{MAX_BUSES, MAX_SENDS_PER_TRACK, MAX_SENDS_TOTAL, MAX_TRACKS, StripId};
use crate::plugin::{PluginState, PluginStateData};

/// The version of the format that this program writes.
pub const FORMAT_VERSION: u32 = 1;

/// How the names of project files end, without the dot.
pub const PROJECT_EXTENSION: &str = "trackrust";

/// Nothing can be any later, so that no calculation with it ever overflows. This is centuries.
const MAX_BEAT: f64 = 1e10;

/// Everything that is saved in a project file. See the [module](self).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub format_version: u32,
    /// The version of the program that has written the file. Only for people who want to know.
    pub app_version: String,
    /// In seconds since 1970.
    pub saved_at: u64,
    /// The name of the MIDI input that was open.
    pub midi_input: Option<String>,
    pub arrangement: Arrangement,
    /// The states of the plugins that are mentioned in the arrangement.
    pub plugin_states: Vec<SavedPluginState>,
}

/// The state of the plugin on a track or bus.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedPluginState {
    pub strip: StripId,
    pub state_method: StateMethod,
    /// What the plugin itself has saved, as Base64. Empty for [`StateMethod::ParameterSnapshot`].
    pub state: String,
    /// The IDs of parameters and their values, which are set after `state` is restored. With
    /// [`StateMethod::NativeState`], these are only those that followed automation while the
    /// project was saved: the user has set another value than `state` contains.
    pub params: Vec<(u32, f64)>,
}

/// How the state of a plugin was saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StateMethod {
    /// By the plugin itself.
    NativeState,
    /// The values of all parameters that the user can change, because the plugin cannot save
    /// its state or did not get around to it.
    ParameterSnapshot,
}

/// Why a project cannot be opened or saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectError {
    NotAProject,
    /// The file has been written by a newer version of the program.
    TooNew {
        version: u32,
    },
    /// The file is a project, but makes no sense.
    Damaged(String),
    /// The file could not be read or written.
    Io(String),
}

impl fmt::Display for ProjectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAProject => write!(f, "this is not a TrackRust project"),
            Self::TooNew { version } => write!(
                f,
                "the project has format version {version}, but this version of TrackRust only \
                 knows versions up to {FORMAT_VERSION}. Please use a newer one"
            ),
            Self::Damaged(reason) => write!(f, "the project is damaged: {reason}"),
            Self::Io(reason) => reason.fmt(f),
        }
    }
}

impl std::error::Error for ProjectError {}

impl Project {
    /// A project that is saved right now.
    pub fn new(arrangement: Arrangement) -> Self {
        Self {
            format_version: FORMAT_VERSION,
            app_version: env!("CARGO_PKG_VERSION").into(),
            saved_at: unix_time(),
            midi_input: None,
            arrangement,
            plugin_states: Vec::new(),
        }
    }

    /// Writes the project to a file in one step, see [`write_atomically`].
    pub fn save(&self, path: &Path) -> Result<(), ProjectError> {
        let mut project = self.clone();
        // The IDs of audio go on counting while the program runs. Beginning with 1 keeps the file
        // the same if nothing has changed.
        let mut sources = BTreeMap::new();
        for clip in &mut project.arrangement.clips {
            let next = sources.len() as u64 + 1;
            clip.source_id = *sources.entry(clip.source_id).or_insert(next);
        }
        if let Some(folder) = path.parent() {
            for path in audio_paths(&mut project.arrangement) {
                if let Some(inside) = path_inside(path, folder) {
                    // Slashes work everywhere.
                    let parts = inside.iter().map(|part| part.to_string_lossy());
                    *path = parts.collect::<Vec<_>>().join("/").into();
                }
            }
        }
        let text = to_ron(&project).map_err(|error| ProjectError::Io(error.to_string()))?;
        write_atomically(path, text.as_bytes()).map_err(|error| io_error(path, &error))
    }

    /// Reads a project file. Nothing that it refers to is loaded, but all paths are absolute if
    /// `path` is.
    pub fn load(path: &Path) -> Result<Self, ProjectError> {
        let bytes = std::fs::read(path).map_err(|error| io_error(path, &error))?;
        let text = std::str::from_utf8(&bytes).map_err(|_| ProjectError::NotAProject)?;
        let mut project = Self::parse(without_mark(text))?;
        if let Some(folder) = path.parent() {
            for path in audio_paths(&mut project.arrangement) {
                // Leaves absolute paths as they are.
                *path = folder.join(&*path).components().collect();
            }
        }
        Ok(project)
    }

    fn parse(text: &str) -> Result<Self, ProjectError> {
        let mut project = migrate(text, version_of(text)?)?;
        tidy(&mut project.arrangement).map_err(ProjectError::Damaged)?;
        Ok(project)
    }

    pub fn plugin_state(&self, strip: StripId) -> Option<&SavedPluginState> {
        self.plugin_states.iter().find(|saved| saved.strip == strip)
    }
}

/// The paths of all audio files: those of clips, and the samples of instruments.
fn audio_paths(arrangement: &mut Arrangement) -> impl Iterator<Item = &mut PathBuf> {
    let clips = arrangement.clips.iter_mut();
    let clips = clips.map(|clip| &mut clip.source_path);
    let samples = arrangement.tracks.iter_mut();
    let samples = samples.filter_map(|track| Some(&mut track.sampler.sample.as_mut()?.path));
    clips.chain(samples)
}

fn io_error(path: &Path, error: &std::io::Error) -> ProjectError {
    ProjectError::Io(format!("{}: {error}", path.display()))
}

/// Finds out the version of a file without knowing anything else about its format.
fn version_of(text: &str) -> Result<u32, ProjectError> {
    /// All other fields are ignored.
    #[derive(Deserialize)]
    struct Header {
        format_version: u32,
    }
    match ron::from_str::<Header>(text) {
        Ok(header) => Ok(header.format_version),
        // Probably cut off somewhere.
        Err(error) if text.contains("format_version:") => {
            Err(ProjectError::Damaged(error.to_string()))
        }
        Err(_) => Err(ProjectError::NotAProject),
    }
}

/// Reads a file of any known version as if it had the current one.
fn migrate(text: &str, version: u32) -> Result<Project, ProjectError> {
    match version {
        // When the format changes, `FORMAT_VERSION` goes up and the new number takes the place of
        // this one. The old number gets an arm of its own, which reads the file into a copy of the
        // old structs and converts them.
        FORMAT_VERSION => {
            let mut project: Project = from_ron(text)?;
            add_input_sources(&mut project.arrangement, text)?;
            Ok(project)
        }
        0 => Err(ProjectError::Damaged("there is no version 0".into())),
        version => Err(ProjectError::TooNew { version }),
    }
}

fn from_ron<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, ProjectError> {
    ron::from_str(text).map_err(|error| ProjectError::Damaged(error.to_string()))
}

/// Gives a source to the tracks of files that do not have any yet. Until version 0.1.1, there was
/// nothing but MIDI.
fn add_input_sources(arrangement: &mut Arrangement, text: &str) -> Result<(), ProjectError> {
    /// All other fields are ignored.
    #[derive(Deserialize)]
    struct Sources {
        arrangement: Tracks,
    }
    #[derive(Deserialize)]
    struct Tracks {
        tracks: Vec<Source>,
    }
    #[derive(Deserialize)]
    struct Source {
        #[serde(default, deserialize_with = "is_there")]
        input_source: bool,
    }
    fn is_there<'de, D: serde::Deserializer<'de>>(value: D) -> Result<bool, D::Error> {
        use serde::Deserialize;
        InputSource::deserialize(value).map(|_| true)
    }
    let sources: Sources = from_ron(text)?;
    for (track, source) in arrangement
        .tracks
        .iter_mut()
        .zip(sources.arrangement.tracks)
    {
        if !source.input_source && (track.armed || track.instrument.is_some()) {
            track.input_source = InputSource::Midi;
        }
    }
    Ok(())
}

/// Puts everything in the order that the rest of the program relies on, and keeps values within
/// their limits. Refuses what makes no sense: files can be edited, or damaged.
fn tidy(arrangement: &mut Arrangement) -> Result<(), String> {
    let Arrangement { bpm, time_sig, .. } = *arrangement;
    check((MIN_BPM..=MAX_BPM).contains(&bpm), "the tempo")?;
    check(time_sig.0 > 0 && time_sig.1 > 0, "the time signature")?;
    arrangement.clips.sort_by_key(|clip| clip.id);
    arrangement.midi_clips.sort_by_key(|clip| clip.id);
    arrangement.automation.sort_by_key(|lane| lane.target);
    arrangement.set_loop_range(arrangement.loop_range);

    for track in &mut arrangement.tracks {
        track.set_gain(track.gain);
        track.set_pan(track.pan);
        let params = track.instrument_params;
        for info in SynthParams::INFO {
            let value = params.get(info.id).unwrap_or(info.default);
            check(!value.is_nan(), "an instrument")?;
            track.instrument_params.set(info.id, value);
        }
        let sampler = &mut track.sampler;
        for info in SamplerSettings::INFO {
            let value = sampler.get(info.id).unwrap_or(info.default);
            check(!value.is_nan(), "an instrument")?;
            sampler.set(info.id, value);
        }
        check(track.gain.is_finite() && track.pan.is_finite(), "a track")?;
        for send in &mut track.sends {
            send.set_level_db(send.level_db);
            check(!send.level_db.is_nan(), "a send")?;
        }
    }
    for bus in &mut arrangement.buses {
        bus.set_gain_db(bus.gain_db);
        bus.set_pan(bus.pan);
        check(!bus.gain_db.is_nan() && bus.pan.is_finite(), "a bus")?;
    }
    let master = &mut arrangement.master;
    master.set_gain(master.gain);
    check(master.gain.is_finite(), "the master")?;
    for lane in &mut arrangement.automation {
        for point in &mut lane.points {
            check(point.value.is_finite(), "an automation point")?;
            point.value = lane.target.limited(point.value);
        }
    }
    check_mixer(arrangement)?;
    check_clips(arrangement)?;
    check_automation(arrangement)?;
    // Without any clips, there is no highest ID to begin after. Only once it is certain that there
    // is room for more.
    arrangement.unused_clip_id = arrangement.next_clip_id().max(1);
    Ok(())
}

fn check(is_valid: bool, what: &str) -> Result<(), String> {
    match is_valid {
        true => Ok(()),
        false => Err(format!("{what} is not valid")),
    }
}

/// Checks that there are no duplicates, and that there is room for more IDs.
fn check_ids(ids: impl Iterator<Item = u64>, what: &str) -> Result<(), String> {
    let mut known = HashSet::new();
    for id in ids {
        check(id < u64::MAX / 2 && known.insert(id), what)?;
    }
    Ok(())
}

fn all_different<T: Eq + Hash>(items: impl Iterator<Item = T>) -> bool {
    let mut known = HashSet::new();
    items.into_iter().all(|item| known.insert(item))
}

fn check_mixer(arrangement: &Arrangement) -> Result<(), String> {
    let Arrangement { tracks, buses, .. } = arrangement;
    check_ids(tracks.iter().map(|track| track.id), "the ID of a track")?;
    check_ids(buses.iter().map(|bus| bus.id), "the ID of a bus")?;
    let is_too_much = tracks.len() > MAX_TRACKS
        || buses.len() > MAX_BUSES
        || arrangement.send_count() > MAX_SENDS_TOTAL;
    check(!is_too_much, "the number of tracks, buses or sends")?;
    for track in tracks {
        let sends = || track.sends.iter().map(|send| send.bus_id);
        let is_valid = track.sends.len() <= MAX_SENDS_PER_TRACK
            && all_different(sends())
            && sends().all(|bus_id| arrangement.bus(bus_id).is_some());
        check(is_valid, "a send")?;
    }
    Ok(())
}

fn check_clips(arrangement: &Arrangement) -> Result<(), String> {
    check_ids(arrangement.all_clips().map(ClipRef::id), "the ID of a clip")?;
    for clip in arrangement.all_clips() {
        let (start, end) = (clip.start_beat(), clip.end_beat());
        let is_valid = arrangement.track(clip.track_id()).is_some()
            && start >= 0.0
            && clip.length_beats() > 0.0
            && end <= MAX_BEAT;
        check(is_valid, "the place of a clip")?;
    }
    let has_audio = |clip: &Clip| clip.sample_rate > 0 && clip.offset_samples < usize::MAX / 2;
    check(arrangement.clips.iter().all(has_audio), "a clip")?;
    for clip in &arrangement.midi_clips {
        let is_valid = |note: &MidiNote| {
            note.is_valid() && note.start_beat.abs() <= MAX_BEAT && note.length_beats <= MAX_BEAT
        };
        let notes = &clip.notes;
        let is_valid = notes.len() <= MAX_NOTES_PER_CLIP && notes.iter().all(is_valid);
        check(is_valid, "a note")?;
    }
    Ok(())
}

fn check_automation(arrangement: &Arrangement) -> Result<(), String> {
    let lanes = &arrangement.automation;
    let is_valid = lanes.len() <= MAX_AUTOMATION_LANES
        && all_different(lanes.iter().map(|lane| lane.target))
        && lanes.iter().all(|lane| arrangement.has_target(lane.target));
    check(is_valid, "the automation")?;
    for lane in lanes {
        let points = &lane.points;
        let is_valid = points.len() <= MAX_POINTS_PER_LANE
            && points.is_sorted_by(|a, b| a.beat <= b.beat)
            && points
                .iter()
                .all(|point| (0.0..=MAX_BEAT).contains(&point.beat));
        check(is_valid, "an automation point")?;
    }
    Ok(())
}

impl SavedPluginState {
    pub fn new(strip: StripId, state: &PluginState) -> Self {
        let (state_method, text, params) = match &state.data {
            PluginStateData::Native(data) => (
                StateMethod::NativeState,
                BASE64_STANDARD.encode(data),
                state.manual.clone(),
            ),
            PluginStateData::Params(params) => {
                let mut params: BTreeMap<u32, f64> = params.iter().copied().collect();
                params.extend(state.manual.iter().copied());
                (
                    StateMethod::ParameterSnapshot,
                    String::new(),
                    params.into_iter().collect(),
                )
            }
        };
        Self {
            strip,
            state_method,
            state: text,
            params,
        }
    }

    /// `None` if the text is damaged.
    pub fn to_state(&self) -> Option<PluginState> {
        Some(match self.state_method {
            StateMethod::NativeState => PluginState {
                data: PluginStateData::Native(BASE64_STANDARD.decode(&self.state).ok()?),
                manual: self.params.clone(),
            },
            StateMethod::ParameterSnapshot => PluginState {
                data: PluginStateData::Params(self.params.clone()),
                manual: Vec::new(),
            },
        })
    }
}

#[cfg(test)]
mod tests;
