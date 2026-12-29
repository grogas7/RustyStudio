//! The arrangement: tracks, the clips on them, and conversions between musical time and
//! samples.
//!
//! Musical time is counted in beats from the start, and a beat is always a quarter note. The
//! control thread owns the arrangement. The UI has a copy to display, and the audio thread
//! gets a prepared version, see [`ArrangementSnapshot`](crate::mixer::ArrangementSnapshot).

use std::path::PathBuf;
use std::sync::Arc;

use crate::plugin::PluginDescriptor;

pub const DEFAULT_BPM: f64 = 120.0;
pub const MIN_BPM: f64 = 20.0;
pub const MAX_BPM: f64 = 400.0;

/// The loudest a track can be set to: about +6 dB.
pub const MAX_GAIN: f32 = 2.0;

/// The samples that each entry of [`Clip::peak`] covers.
pub const PEAK_FRAMES: usize = 256;

/// A shorter loop would only be a buzzing noise.
const MIN_LOOP_BEATS: f64 = 1.0 / 16.0;

/// The plugin on a track.
pub type PluginRef = PluginDescriptor;

#[derive(Debug, Clone, PartialEq)]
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
    pub plugin: Option<PluginRef>,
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
            plugin: None,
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
}

/// A piece of an audio file on a track. It always plays at its original speed.
#[derive(Debug, Clone, PartialEq)]
pub struct Clip {
    /// Unique among clips.
    pub id: u64,
    pub track_id: u64,
    pub start_beat: f64,
    /// Follows the tempo, so that the clip keeps its duration.
    pub length_beats: f64,
    pub source_path: PathBuf,
    /// Where in the file the clip begins.
    pub offset_samples: usize,
    /// The file's sample rate, which `offset_samples` and `peak` refer to.
    pub sample_rate: u32,
    /// The lowest and highest value in every [`PEAK_FRAMES`] samples of the whole file.
    pub peak: Arc<Vec<(f32, f32)>>,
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
}

/// A range of time in beats.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimeSelection {
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Arrangement {
    pub bpm: f64,
    /// Beats per bar and the note value that counts as one, such as 4 and 4.
    pub time_sig: (u8, u8),
    pub tracks: Vec<Track>,
    pub clips: Vec<Clip>,
    /// What to repeat while looping, or `None` for the whole arrangement.
    pub loop_range: Option<TimeSelection>,
}

impl Default for Arrangement {
    fn default() -> Self {
        Self {
            bpm: DEFAULT_BPM,
            time_sig: (4, 4),
            tracks: Vec::new(),
            clips: Vec::new(),
            loop_range: None,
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

    /// Adds an empty track at the end. It gets the first free number as its name.
    pub fn add_track(&mut self, id: u64) {
        let name = (self.tracks.len() + 1..)
            .map(|number| format!("Track {number}"))
            .find(|name| self.tracks.iter().all(|track| track.name != *name))
            .unwrap_or_default();
        self.tracks.push(Track::new(id, name));
    }

    /// Removes a track and its clips.
    pub fn remove_track(&mut self, id: u64) {
        self.tracks.retain(|track| track.id != id);
        self.clips.retain(|clip| clip.track_id != id);
    }

    /// Changes the tempo. Clips stay at their beat and keep their duration in seconds.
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
        self.clips.iter().map(Clip::end_beat).fold(0.0, f64::max)
    }

    /// The length of a bar in quarter notes.
    pub fn beats_per_bar(&self) -> f64 {
        let (count, note_value) = self.time_sig;
        f64::from(count.max(1)) * 4.0 / f64::from(note_value.max(1))
    }

    /// Whether a track can be heard: it is not muted, and is soloed if any track is.
    pub fn is_audible(&self, track: &Track) -> bool {
        let any_solo = self.tracks.iter().any(|track| track.solo);
        !track.mute && (track.solo || !any_solo)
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
            offset_samples: 0,
            sample_rate: 48_000,
            peak: Arc::default(),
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
