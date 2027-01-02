//! The Sampler, which plays a WAV file at the pitches of the notes.
//!
//! ```text
//!  sample, read at the speed of the note ─▶ release × velocity ─▶ gain
//! ```
//!
//! Every voice reads the same sample on its own, and plays one note:
//!
//! ```text
//!  speed = 2^((note - root note) / 12) × rate of the file / rate of the device
//! ```
//!
//! So the root note sounds like the file, an octave above it twice as fast and high, and a file
//! with another sample rate than the device is in tune as well. Between two frames of the file, the
//! value is on a straight line. That is quick and good enough for a few octaves, but not a
//! resampler of high quality: far above the root note, frequencies that are too high for the
//! device come back as wrong ones.
//!
//! # One shot
//!
//! A voice ends with the sample, or once it has faded out after its note was let go of. There is no
//! loop, so a note that is longer than the sample is silent in the end.
//!
//! # Changing parameters while notes sound
//!
//! The gain goes on a straight line to its new value within a block. Another root note changes the
//! speed of the notes that sound already, without a jump. The release is only about how fast the
//! fade goes on from where it is.
//!
//! # The audio
//!
//! The samples are in a [`SampleAudio`], which the control thread loads. The sampler has an `Arc` of
//! it, and so does the [`Track`](crate::arrangement::Track). The audio thread only reads it. It never
//! drops the last reference, because the sampler itself is dropped on the control thread. Another
//! sample takes another sampler, see [`InstrumentSettings::is_same_sound`](super::InstrumentSettings::is_same_sound).

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use serde_derive::{Deserialize, Serialize};

use super::InstrumentParamInfo;
use super::ramp::Ramp;
use crate::midi::{MAX_PITCH, MAX_VELOCITY};

/// The IDs of the parameters. They are different from those of all other
/// [instruments](super::InstrumentKind).
pub const GAIN: u32 = 100;
pub const ROOT_NOTE: u32 = 101;
pub const RELEASE: u32 = 102;

/// The audio of a WAV file, for all samplers that play it.
#[derive(Clone, PartialEq)]
pub struct SampleAudio {
    /// Left and right. They are the same if the file is not in stereo.
    pub frames: Vec<[f32; 2]>,
    pub sample_rate: u32,
    /// How many channels the file has.
    pub channels: u16,
}

impl fmt::Debug for SampleAudio {
    /// Without the audio, which nobody could read.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SampleAudio")
            .field("frames", &self.frames.len())
            .field("sample_rate", &self.sample_rate)
            .field("channels", &self.channels)
            .finish()
    }
}

impl SampleAudio {
    pub fn seconds(&self) -> f64 {
        self.frames.len() as f64 / f64::from(self.sample_rate.max(1))
    }
}

/// The file that a sampler plays.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sample {
    pub path: PathBuf,
    /// `None` if the file could not be loaded with the project. The sampler is silent then. Not saved.
    #[serde(skip)]
    pub audio: Option<Arc<SampleAudio>>,
}

impl Sample {
    pub fn is_missing(&self) -> bool {
        self.audio.is_none()
    }

    /// The name of the file, for display.
    pub fn name(&self) -> String {
        match self.path.file_name() {
            Some(name) => name.to_string_lossy().into_owned(),
            None => self.path.display().to_string(),
        }
    }
}

impl PartialEq for Sample {
    /// Does not compare the audio itself, which can be long.
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path && is_same_audio(self.audio.as_ref(), other.audio.as_ref())
    }
}

/// Whether both are the same, and not just equal.
pub(super) fn is_same_audio(
    one: Option<&Arc<SampleAudio>>,
    other: Option<&Arc<SampleAudio>>,
) -> bool {
    match (one, other) {
        (Some(one), Some(other)) => Arc::ptr_eq(one, other),
        (None, None) => true,
        _ => false,
    }
}

/// What the user has set. All values are within the limits of [`INFO`](Self::INFO).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SamplerSettings {
    pub gain: f64,
    /// The pitch of the note that plays the sample as it is.
    pub root_note: u8,
    /// How long it takes to fall silent after a note is let go of, in seconds.
    pub release: f64,
    pub sample: Option<Sample>,
}

impl Default for SamplerSettings {
    fn default() -> Self {
        Self {
            gain: 0.8,
            root_note: 60,
            release: 0.05,
            sample: None,
        }
    }
}

impl SamplerSettings {
    pub const INFO: [InstrumentParamInfo; 3] = [
        InstrumentParamInfo {
            id: GAIN,
            name: "Gain",
            min: 0.0,
            max: 1.0,
            default: 0.8,
            unit: "",
            choices: &[],
            stepped: false,
            logarithmic: false,
        },
        InstrumentParamInfo {
            id: ROOT_NOTE,
            name: "Root note",
            min: 0.0,
            max: MAX_PITCH as f64,
            default: 60.0,
            unit: "note",
            choices: &[],
            stepped: true,
            logarithmic: false,
        },
        InstrumentParamInfo {
            id: RELEASE,
            name: "Release",
            min: 0.001,
            max: 2.0,
            default: 0.05,
            unit: "s",
            choices: &[],
            stepped: false,
            logarithmic: true,
        },
    ];

    pub fn info(param_id: u32) -> Option<&'static InstrumentParamInfo> {
        const INFO: &[InstrumentParamInfo] = &SamplerSettings::INFO;
        INFO.iter().find(|info| info.id == param_id)
    }

    /// `None` if there is no such parameter.
    pub fn get(&self, param_id: u32) -> Option<f64> {
        Some(match param_id {
            GAIN => self.gain,
            ROOT_NOTE => self.root_note.into(),
            RELEASE => self.release,
            _ => return None,
        })
    }

    /// Sets a parameter to the nearest valid value. Returns `false` and changes nothing if there
    /// is no such parameter, or if this is not a number.
    pub fn set(&mut self, param_id: u32, value: f64) -> bool {
        let Some(info) = Self::info(param_id).filter(|_| !value.is_nan()) else {
            return false;
        };
        let value = info.limited(value);
        match param_id {
            GAIN => self.gain = value,
            ROOT_NOTE => self.root_note = value as u8,
            RELEASE => self.release = value,
            _ => return false,
        }
        true
    }

    /// Whether there is nothing to save.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// How many frames of the file a note goes on by with each frame of the device. `rate_ratio` is the
/// sample rate of the file, compared to that of the device.
fn playback_speed(pitch: u8, root_note: f64, rate_ratio: f64) -> f64 {
    ((f64::from(pitch) - root_note) / 12.0).exp2() * rate_ratio
}

/// How many frames are prepared at once, for all voices.
const STRIDE: usize = 16;

/// How long it takes until about a third is left of what a voice has played last, when another note
/// takes its place, in seconds.
const CUT_TIME: f64 = 0.002;

/// What is left of that is not worth going on with. This is far below what anyone can hear.
const INAUDIBLE: f32 = 1e-6;

/// See the [module](self). None of its methods but [`new`](Self::new) allocate, lock or panic.
#[derive(Debug, Clone)]
pub struct Sampler {
    /// Without any audio, there never is a voice that sounds.
    audio: Option<Arc<SampleAudio>>,
    voices: [Voice; Self::VOICES],
    /// How many notes there have been, to tell which one is the oldest.
    count: u64,
    /// That of the device.
    sample_rate: f64,
    /// The sample rate of the file, compared to that of the device.
    rate_ratio: f64,
    gain: Ramp,
    root_note: f64,
    /// The part of the fade that is done with one frame.
    release_speed: f32,
    /// What the notes that had to make room for others have played last. It fades out quickly, so
    /// that this does not click.
    cut: [f32; 2],
    /// What is left of it after each frame.
    cut_decay: f32,
}

/// Plays one note.
#[derive(Debug, Clone, Copy, Default)]
struct Voice {
    is_sounding: bool,
    /// Whether the note has not been let go of. It can last longer than the sample.
    is_held: bool,
    pitch: u8,
    /// Larger than that of all notes before it.
    number: u64,
    /// Where in the sample it is, in frames, and how far it gets with each frame.
    position: f64,
    speed: f64,
    /// From the velocity.
    volume: f32,
    /// How much of it is left while it fades out. 1 until then.
    level: f32,
    /// What it has played last.
    last: [f32; 2],
}

impl Voice {
    /// Goes on by one frame.
    fn next(&mut self, frames: &[[f32; 2]], gain: f32, release_speed: f32) -> [f32; 2] {
        // Always positive, so this only cuts off what is behind the point.
        let index = self.position as usize;
        let Some([left, right]) = frames.get(index) else {
            self.is_sounding = false;
            return [0.0; 2];
        };
        // The sample is followed by silence.
        let [next_left, next_right] = frames.get(index + 1).unwrap_or(&[0.0; 2]);
        let part = (self.position - index as f64) as f32;
        let factor = self.volume * self.level * gain;
        self.last = [
            (left + (next_left - left) * part) * factor,
            (right + (next_right - right) * part) * factor,
        ];
        self.position += self.speed;
        if !self.is_held {
            self.level -= release_speed;
            self.is_sounding = self.level > 0.0;
        }
        self.last
    }
}

impl Sampler {
    /// How many notes can sound at once.
    pub const VOICES: usize = 16;

    pub fn new(settings: &SamplerSettings, sample_rate: u32) -> Self {
        let sample_rate = f64::from(sample_rate.max(1));
        let sample = settings.sample.as_ref();
        let audio = sample.and_then(|sample| sample.audio.clone());
        let rate = audio.as_ref().map_or(0, |audio| audio.sample_rate);
        let mut sampler = Self {
            audio,
            voices: [Voice::default(); Self::VOICES],
            count: 0,
            sample_rate,
            rate_ratio: f64::from(rate) / sample_rate,
            gain: Ramp::new(0.0),
            root_note: 0.0,
            release_speed: 1.0,
            cut: [0.0; 2],
            cut_decay: (-1.0 / (CUT_TIME * sample_rate)).exp() as f32,
        };
        for info in SamplerSettings::INFO {
            sampler.jump(info.id, settings.get(info.id).unwrap_or(info.default));
        }
        sampler
    }

    /// Sets a parameter at once. This can be heard as a click, so it is for when nothing sounds.
    pub fn jump(&mut self, param_id: u32, value: f64) {
        self.set_target(param_id, value);
        self.gain = Ramp::new(self.gain.target);
    }

    /// Sets the value that a parameter has at the end of the next block.
    pub fn set_target(&mut self, param_id: u32, value: f64) {
        let Some(info) = SamplerSettings::info(param_id) else {
            return;
        };
        let value = info.limited(value);
        match param_id {
            GAIN => self.gain.target = value,
            ROOT_NOTE if self.root_note != value => {
                self.root_note = value;
                for voice in &mut self.voices {
                    voice.speed = playback_speed(voice.pitch, value, self.rate_ratio);
                }
            }
            RELEASE => self.release_speed = (1.0 / (value * self.sample_rate).max(1.0)) as f32,
            _ => {}
        }
    }

    /// Lets the gain go to a value within some frames, starting now. Nothing happens with other parameters, which
    /// do not change gradually.
    pub fn bend(&mut self, param_id: u32, value: f64, frames: usize) {
        if param_id == GAIN {
            self.set_target(param_id, value);
            self.gain.begin(frames);
        }
    }

    /// Begins to move the gain to its target, which it reaches after `frames`.
    pub fn begin_ramps(&mut self, frames: usize) {
        self.gain.begin(frames);
    }

    /// How many notes sound, including those that are fading out.
    pub fn active_voices(&self) -> usize {
        let voices = self.voices.iter();
        voices.filter(|voice| voice.is_sounding).count()
    }

    pub fn is_silent(&self) -> bool {
        self.active_voices() == 0 && self.cut == [0.0; 2]
    }

    /// Begins a note. If too many sound already, it takes the place of another one: the quietest
    /// of those that are fading out, or else the oldest.
    pub fn note_on(&mut self, pitch: u8, velocity: u8) {
        if self.audio.is_none() {
            return;
        }
        self.count += 1;
        let number = self.count;
        // Sorts by what is lost the least. A note that is held but over is still waited for by its
        // end, which would let go of another one otherwise.
        let loss = |voice: &Voice| match (voice.is_sounding, voice.is_held) {
            (false, false) => (0, 0.0, voice.number),
            (false, true) => (1, 0.0, voice.number),
            (true, false) => (2, voice.level * voice.volume, voice.number),
            (true, true) => (3, 0.0, voice.number),
        };
        let voice = self.voices.iter_mut().min_by(|a, b| {
            let (a, b) = (loss(a), loss(b));
            a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2))
        });
        let Some(voice) = voice else {
            return;
        };
        if voice.is_sounding {
            for (cut, last) in self.cut.iter_mut().zip(voice.last) {
                *cut += last;
            }
        }
        *voice = Voice {
            is_sounding: true,
            is_held: true,
            pitch,
            number,
            position: 0.0,
            speed: playback_speed(pitch, self.root_note, self.rate_ratio),
            volume: f32::from(velocity.min(MAX_VELOCITY)) / f32::from(MAX_VELOCITY),
            level: 1.0,
            last: [0.0; 2],
        };
    }

    /// Lets go of a note. If there are several with this pitch, it is the one that began first.
    pub fn note_off(&mut self, pitch: u8) {
        let voices = self.voices.iter_mut();
        let voice = voices
            .filter(|voice| voice.is_held && voice.pitch == pitch)
            .min_by_key(|voice| voice.number);
        if let Some(voice) = voice {
            voice.is_held = false;
        }
    }

    pub fn all_notes_off(&mut self) {
        for voice in &mut self.voices {
            voice.is_held = false;
        }
    }

    pub fn reset(&mut self) {
        self.voices = [Voice::default(); Self::VOICES];
        self.cut = [0.0; 2];
    }

    /// Adds the next frames to `block`.
    pub fn process(&mut self, block: &mut [[f32; 2]]) {
        let audio = self.audio.as_ref();
        let frames = audio.map(|audio| audio.frames.as_slice());
        let frames = frames.unwrap_or_default();
        for block in block.chunks_mut(STRIDE) {
            let mut gains = [0.0; STRIDE];
            for (gain, _) in gains.iter_mut().zip(&*block) {
                *gain = self.gain.next() as f32;
            }
            for voice in &mut self.voices {
                for (sides, gain) in block.iter_mut().zip(gains) {
                    if !voice.is_sounding {
                        break;
                    }
                    let sound = voice.next(frames, gain, self.release_speed);
                    for (side, sample) in sides.iter_mut().zip(sound) {
                        *side += sample;
                    }
                }
            }
            if self.cut != [0.0; 2] {
                for sides in block {
                    for (side, cut) in sides.iter_mut().zip(&mut self.cut) {
                        *cut *= self.cut_decay;
                        *side += *cut;
                    }
                }
                if self.cut.iter().all(|cut| cut.abs() < INAUDIBLE) {
                    self.cut = [0.0; 2];
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
