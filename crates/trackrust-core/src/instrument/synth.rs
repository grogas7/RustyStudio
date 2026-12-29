//! The TrackRust Synth, a simple subtractive synthesizer.
//!
//! ```text
//!  oscillator ─▶ low-pass filter ─▶ envelope × velocity ─▶ gain
//! ```
//!
//! Every voice has its own oscillator, filter and envelope, and plays one note. All voices share
//! the parameters. The result is the same on both sides.
//!
//! # Changing parameters while notes sound
//!
//! Everything reacts at once, also in notes that sound already, and nothing jumps:
//!
//! - Gain, sustain and resonance go on a straight line to their new value within a block, and the
//!   cutoff does so in octaves.
//! - Another waveform fades in while the old one fades out, also within a block.
//! - The attack, decay and release are only about how fast the envelope moves on from where it is.

use std::f64::consts::PI;

use serde_derive::{Deserialize, Serialize};

use super::InstrumentParamInfo;
use crate::midi::MAX_VELOCITY;

/// The IDs of the parameters.
pub const WAVEFORM: u32 = 0;
pub const ATTACK: u32 = 1;
pub const DECAY: u32 = 2;
pub const SUSTAIN: u32 = 3;
pub const RELEASE: u32 = 4;
pub const CUTOFF: u32 = 5;
pub const RESONANCE: u32 = 6;
pub const GAIN: u32 = 7;

/// The shape of the oscillator's wave.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Waveform {
    #[default]
    Sine,
    Saw,
    Square,
    Triangle,
}

impl Waveform {
    const NAMES: [&'static str; 4] = ["Sine", "Saw", "Square", "Triangle"];

    fn from_value(value: f64) -> Self {
        match value.round() as i64 {
            ..=0 => Self::Sine,
            1 => Self::Saw,
            2 => Self::Square,
            3.. => Self::Triangle,
        }
    }

    fn value(self) -> f64 {
        match self {
            Self::Sine => 0.0,
            Self::Saw => 1.0,
            Self::Square => 2.0,
            Self::Triangle => 3.0,
        }
    }

    /// The wave at a phase from 0 to 1, which grows by `step` with every frame.
    ///
    /// The jumps of a saw and a square are rounded off a little ("PolyBLEP"). They would contain
    /// frequencies beyond what the sample rate allows otherwise, which come back as wrong notes.
    fn at(self, phase: f32, step: f32) -> f32 {
        match self {
            Self::Sine => (phase * std::f32::consts::TAU).sin(),
            // Falls, so that its fundamental goes up and down together with those of the others. They
            // would cancel each other out while one fades into the other.
            Self::Saw => 1.0 - 2.0 * phase + rounded_jump(phase, step),
            Self::Square => {
                let half = if phase < 0.5 { 1.0 } else { -1.0 };
                let other = if phase < 0.5 {
                    phase + 0.5
                } else {
                    phase - 0.5
                };
                half + rounded_jump(phase, step) - rounded_jump(other, step)
            }
            // Begins at zero and rises, like the sine.
            Self::Triangle => {
                let shifted = if phase < 0.25 {
                    phase + 0.75
                } else {
                    phase - 0.25
                };
                4.0 * (shifted - 0.5).abs() - 1.0
            }
        }
    }
}

/// What to add around a jump by 2 at phase 0, so that it becomes a curve over two frames.
fn rounded_jump(phase: f32, step: f32) -> f32 {
    if phase < step {
        let t = phase / step;
        t + t - t * t - 1.0
    } else if phase > 1.0 - step {
        let t = (phase - 1.0) / step;
        t * t + t + t + 1.0
    } else {
        0.0
    }
}

/// What the user has set. All values are within the limits of [`INFO`](Self::INFO).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SynthParams {
    pub waveform: Waveform,
    /// How long a note takes to get to its full level, in seconds.
    pub attack: f64,
    /// How long it takes from there to the sustained level.
    pub decay: f64,
    /// How loud a note stays while it is held, compared to its full level.
    pub sustain: f64,
    /// How long it takes to fall silent after it is let go of.
    pub release: f64,
    /// Where the low-pass filter begins to take effect, in Hz.
    pub cutoff: f64,
    /// How much the filter emphasizes what is around the cutoff.
    pub resonance: f64,
    pub gain: f64,
}

impl Default for SynthParams {
    fn default() -> Self {
        Self {
            waveform: Waveform::Sine,
            attack: 0.005,
            decay: 0.1,
            sustain: 0.7,
            release: 0.1,
            cutoff: 20_000.0,
            resonance: 0.0,
            gain: 0.8,
        }
    }
}

impl SynthParams {
    pub const INFO: [InstrumentParamInfo; 8] = {
        const fn number(id: u32, name: &'static str, default: f64) -> InstrumentParamInfo {
            InstrumentParamInfo {
                id,
                name,
                min: 0.0,
                max: 1.0,
                default,
                unit: "",
                choices: &[],
                logarithmic: false,
            }
        }
        const fn time(id: u32, name: &'static str, max: f64, default: f64) -> InstrumentParamInfo {
            InstrumentParamInfo {
                min: 0.001,
                max,
                unit: "s",
                logarithmic: true,
                ..number(id, name, default)
            }
        }
        [
            InstrumentParamInfo {
                max: 3.0,
                choices: &Waveform::NAMES,
                ..number(WAVEFORM, "Waveform", 0.0)
            },
            time(ATTACK, "Attack", 2.0, 0.005),
            time(DECAY, "Decay", 2.0, 0.1),
            number(SUSTAIN, "Sustain", 0.7),
            time(RELEASE, "Release", 3.0, 0.1),
            InstrumentParamInfo {
                min: 20.0,
                max: 20_000.0,
                unit: "Hz",
                logarithmic: true,
                ..number(CUTOFF, "Cutoff", 20_000.0)
            },
            number(RESONANCE, "Resonance", 0.0),
            number(GAIN, "Gain", 0.8),
        ]
    };

    pub fn info(param_id: u32) -> Option<&'static InstrumentParamInfo> {
        const INFO: &[InstrumentParamInfo] = &SynthParams::INFO;
        INFO.iter().find(|info| info.id == param_id)
    }

    /// `None` if there is no such parameter.
    pub fn get(&self, param_id: u32) -> Option<f64> {
        Some(match param_id {
            WAVEFORM => self.waveform.value(),
            ATTACK => self.attack,
            DECAY => self.decay,
            SUSTAIN => self.sustain,
            RELEASE => self.release,
            CUTOFF => self.cutoff,
            RESONANCE => self.resonance,
            GAIN => self.gain,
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
            WAVEFORM => self.waveform = Waveform::from_value(value),
            ATTACK => self.attack = value,
            DECAY => self.decay = value,
            SUSTAIN => self.sustain = value,
            RELEASE => self.release = value,
            CUTOFF => self.cutoff = value,
            RESONANCE => self.resonance = value,
            GAIN => self.gain = value,
            _ => return false,
        }
        true
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// The peak of a note at full velocity and full gain. With the default gain, that is a quarter,
/// which leaves room for a few notes at once.
const VOICE_GAIN: f32 = 0.3125;

/// How many frames are prepared at once, for all voices.
const STRIDE: usize = 16;

/// The highest cutoff, compared to the sample rate. The filter does not work beyond half of it.
const MAX_CUTOFF: f64 = 0.45;

/// The damping of the filter without any resonance, which leaves everything below the cutoff as it
/// is, and at full resonance. That raises the cutoff by 15 dB.
const DAMPING: (f64, f64) = (std::f64::consts::SQRT_2, 1.0 / 6.0);

/// A value that goes to another one on a straight line within a block.
#[derive(Debug, Clone, Copy)]
struct Ramp {
    now: f64,
    target: f64,
    /// Per frame.
    step: f64,
    /// The frames that are left of the block.
    remaining: usize,
}

impl Ramp {
    fn new(value: f64) -> Self {
        Self {
            now: value,
            target: value,
            step: 0.0,
            remaining: 0,
        }
    }

    fn begin(&mut self, frames: usize) {
        self.remaining = if self.now == self.target { 0 } else { frames };
        self.step = (self.target - self.now) / frames.max(1) as f64;
    }

    fn next(&mut self) -> f64 {
        match self.remaining {
            0 => {}
            1 => (self.now, self.remaining) = (self.target, 0),
            _ => {
                self.now += self.step;
                self.remaining -= 1;
            }
        }
        self.now
    }

    fn is_moving(&self) -> bool {
        self.remaining > 0
    }
}

/// What all voices need to know for one frame.
#[derive(Debug, Clone, Copy, Default)]
struct Frame {
    gain: f32,
    sustain: f32,
    /// How much of the new waveform there is, while it fades in.
    mix: f32,
    filter: Coefficients,
}

/// The settings of the filter for one frame. It is a "topology-preserving" state-variable filter,
/// which stays stable while they change, see Andrew Simper's papers about it.
#[derive(Debug, Clone, Copy, Default)]
struct Coefficients {
    a1: f32,
    a2: f32,
    a3: f32,
}

impl Coefficients {
    /// `g` stands for the cutoff.
    fn new(g: f64, damping: f64) -> Self {
        let a1 = 1.0 / (1.0 + g * (g + damping));
        let a2 = g * a1;
        Self {
            a1: a1 as f32,
            a2: a2 as f32,
            a3: (g * a2) as f32,
        }
    }
}

/// See the [module](self).
#[derive(Debug, Clone)]
pub struct Synth {
    voices: [Voice; Self::VOICES],
    /// How many notes there have been, to tell which one is the oldest.
    count: u64,
    sample_rate: f64,
    /// The old and the new waveform. They are the same most of the time.
    waveforms: [Waveform; 2],
    /// How much of the new one there is.
    mix: Ramp,
    /// The part of each stage of the envelope that is done with one frame.
    speeds: Speeds,
    sustain: Ramp,
    /// The binary logarithm of the frequency.
    cutoff: Ramp,
    resonance: Ramp,
    gain: Ramp,
    /// The `g` of the filter at the end of the last frame.
    filter_g: f64,
}

#[derive(Debug, Clone, Copy)]
struct Speeds {
    attack: f64,
    decay: f64,
    release: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Stage {
    #[default]
    Free,
    Attack,
    Decay,
    Sustain,
    Release,
}

/// Plays one note. The envelope goes on straight lines from one level to the next.
#[derive(Debug, Clone, Copy, Default)]
struct Voice {
    stage: Stage,
    /// How much of the stage is done, from 0 to 1. Does not matter while sustaining.
    progress: f64,
    /// The level at the beginning of the attack or release.
    from: f32,
    /// The current level.
    level: f32,
    /// The level at the end of the attack, which depends on the velocity.
    peak: f32,
    pitch: u8,
    /// Larger than that of all notes before it.
    number: u64,
    /// Where in the wave it is, from 0 to 1, and how far it gets with each frame.
    phase: f32,
    phase_step: f32,
    /// The state of the filter.
    memory: [f32; 2],
}

impl Voice {
    fn is_held(&self) -> bool {
        matches!(self.stage, Stage::Attack | Stage::Decay | Stage::Sustain)
    }

    fn enter(&mut self, stage: Stage) {
        self.stage = stage;
        self.progress = 0.0;
        self.from = self.level;
    }

    /// Goes on by one frame.
    fn next(&mut self, frame: &Frame, waveforms: [Waveform; 2], speeds: &Speeds) -> f32 {
        self.move_envelope(frame.sustain, speeds);
        let [old, new] = waveforms;
        let mut wave = new.at(self.phase, self.phase_step);
        if old != new {
            let old = old.at(self.phase, self.phase_step);
            wave = old + (wave - old) * frame.mix;
        }
        self.phase += self.phase_step;
        self.phase -= self.phase.floor();
        self.filter(wave, frame.filter) * self.level * frame.gain
    }

    /// Calculates the level for this frame, and enters the next stage if this one ends with it.
    fn move_envelope(&mut self, sustain: f32, speeds: &Speeds) {
        let progress = self.progress as f32;
        let (level, speed, next) = match self.stage {
            Stage::Free => (0.0, 0.0, Stage::Free),
            Stage::Attack => {
                let level = self.from + (self.peak - self.from) * progress;
                (level, speeds.attack, Stage::Decay)
            }
            Stage::Decay => {
                let level = self.peak * (1.0 + (sustain - 1.0) * progress);
                (level, speeds.decay, Stage::Sustain)
            }
            Stage::Sustain => (self.peak * sustain, 0.0, Stage::Sustain),
            Stage::Release => (self.from * (1.0 - progress), speeds.release, Stage::Free),
        };
        self.level = level;
        self.progress += speed;
        // Without the small number, rounding could make a stage longer by a frame.
        if self.progress >= 1.0 - 1e-9 {
            self.stage = next;
            self.progress = 0.0;
        }
    }

    fn filter(&mut self, input: f32, Coefficients { a1, a2, a3 }: Coefficients) -> f32 {
        let [band, low] = self.memory;
        let rest = input - low;
        let new_band = a1 * band + a2 * rest;
        let new_low = low + a2 * band + a3 * rest;
        self.memory = [2.0 * new_band - band, 2.0 * new_low - low];
        new_low
    }
}

impl Synth {
    /// How many notes can sound at once.
    pub const VOICES: usize = 16;

    pub fn new(params: &SynthParams, sample_rate: u32) -> Self {
        let mut synth = Self {
            voices: [Voice::default(); Self::VOICES],
            count: 0,
            sample_rate: sample_rate.max(1).into(),
            waveforms: [params.waveform; 2],
            mix: Ramp::new(1.0),
            speeds: Speeds {
                attack: 1.0,
                decay: 1.0,
                release: 1.0,
            },
            sustain: Ramp::new(0.0),
            cutoff: Ramp::new(0.0),
            resonance: Ramp::new(0.0),
            gain: Ramp::new(0.0),
            filter_g: 0.0,
        };
        for info in SynthParams::INFO {
            synth.jump(info.id, params.get(info.id).unwrap_or(info.default));
        }
        synth
    }

    /// Sets a parameter at once. This can be heard as a click, so it is for when nothing sounds.
    pub fn jump(&mut self, param_id: u32, value: f64) {
        self.set_target(param_id, value);
        if let Some(ramp) = self.ramp(param_id) {
            *ramp = Ramp::new(ramp.target);
        }
        match param_id {
            WAVEFORM => {
                self.waveforms = [self.waveform(); 2];
                self.mix = Ramp::new(1.0);
            }
            CUTOFF => self.filter_g = self.g_at(self.cutoff.now),
            _ => {}
        }
    }

    /// Sets the value that a parameter has at the end of the next block.
    pub fn set_target(&mut self, param_id: u32, value: f64) {
        let Some(info) = SynthParams::info(param_id) else {
            return;
        };
        let value = info.limited(value);
        let speed = 1.0 / (value * self.sample_rate).max(1.0);
        match param_id {
            WAVEFORM => {
                let new = Waveform::from_value(value);
                if self.waveform() != new {
                    self.waveforms = [self.waveform(), new];
                    self.mix = Ramp {
                        target: 1.0,
                        ..Ramp::new(0.0)
                    };
                }
            }
            ATTACK => self.speeds.attack = speed,
            DECAY => self.speeds.decay = speed,
            RELEASE => self.speeds.release = speed,
            CUTOFF => self.cutoff.target = value.log2(),
            _ => {
                if let Some(ramp) = self.ramp(param_id) {
                    ramp.target = value;
                }
            }
        }
    }

    /// The new waveform, if one is fading into another.
    fn waveform(&self) -> Waveform {
        let [_, new] = self.waveforms;
        new
    }

    fn ramp(&mut self, param_id: u32) -> Option<&mut Ramp> {
        Some(match param_id {
            SUSTAIN => &mut self.sustain,
            CUTOFF => &mut self.cutoff,
            RESONANCE => &mut self.resonance,
            GAIN => &mut self.gain,
            _ => return None,
        })
    }

    /// Begins to move all parameters to their targets, which they reach after `frames`.
    pub fn begin_ramps(&mut self, frames: usize) {
        for ramp in [
            &mut self.mix,
            &mut self.sustain,
            &mut self.cutoff,
            &mut self.resonance,
            &mut self.gain,
        ] {
            // Something is left if the last block was shorter than announced.
            ramp.begin(frames);
        }
    }

    /// What the filter needs to know about the cutoff, which is given as a logarithm.
    fn g_at(&self, cutoff: f64) -> f64 {
        (PI * (cutoff.exp2() / self.sample_rate).min(MAX_CUTOFF)).tan()
    }

    /// Prepares the next frames for all voices.
    fn prepare(&mut self, frames: &mut [Frame]) {
        let filter_moves = self.cutoff.is_moving() || self.resonance.is_moving();
        // The cutoff is only converted at the end, with a straight line in between. The error is
        // far below what anyone can hear, as this is less than a thousandth of a second.
        let from = self.filter_g;
        for _ in 0..frames.len() {
            self.cutoff.next();
        }
        if filter_moves {
            self.filter_g = self.g_at(self.cutoff.now);
        }
        let step = (self.filter_g - from) / frames.len().max(1) as f64;
        let mut g = from;
        let mut filter = Coefficients::default();
        for (index, frame) in frames.iter_mut().enumerate() {
            let resonance = self.resonance.next();
            g += step;
            if index == 0 || filter_moves {
                let (most, least) = DAMPING;
                filter = Coefficients::new(g, most * (least / most).powf(resonance));
            }
            *frame = Frame {
                gain: VOICE_GAIN * self.gain.next() as f32,
                sustain: self.sustain.next() as f32,
                mix: self.mix.next() as f32,
                filter,
            };
        }
        if !self.mix.is_moving() && self.mix.now == 1.0 {
            // Takes effect with the next frames.
            self.waveforms = [self.waveform(); 2];
        }
    }

    /// How many notes sound, including those that are fading out.
    pub fn active_voices(&self) -> usize {
        let voices = self.voices.iter();
        voices.filter(|voice| voice.stage != Stage::Free).count()
    }

    /// Begins a note. If too many sound already, it takes the place of another one: the quietest
    /// of those that are fading out, or else the oldest. That continues from the current level,
    /// so it does not click.
    pub fn note_on(&mut self, pitch: u8, velocity: u8) {
        self.count += 1;
        // Sorts by what is lost the least.
        let loss = |voice: &Voice| match voice.stage {
            Stage::Free => (0, 0.0, 0),
            Stage::Release => (1, voice.level, voice.number),
            _ => (2, 0.0, voice.number),
        };
        let voice = self.voices.iter_mut().min_by(|a, b| {
            let (a, b) = (loss(a), loss(b));
            a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2))
        });
        let Some(voice) = voice else {
            return;
        };
        if voice.stage == Stage::Free {
            *voice = Voice::default();
        }
        let frequency = 440.0 * ((f64::from(pitch) - 69.0) / 12.0).exp2();
        voice.pitch = pitch;
        voice.number = self.count;
        voice.phase_step = (frequency / self.sample_rate) as f32;
        voice.peak = f32::from(velocity.min(MAX_VELOCITY)) / f32::from(MAX_VELOCITY);
        voice.enter(Stage::Attack);
    }

    /// Lets go of a note. If there are several with this pitch, it is the one that began first.
    pub fn note_off(&mut self, pitch: u8) {
        let voices = self.voices.iter_mut();
        let voice = voices
            .filter(|voice| voice.is_held() && voice.pitch == pitch)
            .min_by_key(|voice| voice.number);
        if let Some(voice) = voice {
            voice.enter(Stage::Release);
        }
    }

    pub fn all_notes_off(&mut self) {
        for voice in self.voices.iter_mut().filter(|voice| voice.is_held()) {
            voice.enter(Stage::Release);
        }
    }

    pub fn reset(&mut self) {
        self.voices = [Voice::default(); Self::VOICES];
    }

    /// Adds the next frames to `block`.
    pub fn process(&mut self, block: &mut [[f32; 2]]) {
        for block in block.chunks_mut(STRIDE) {
            let mut frames = [Frame::default(); STRIDE];
            let frames = frames.get_mut(..block.len()).unwrap_or_default();
            // From before, as this may be the end of a fade.
            let waveforms = self.waveforms;
            self.prepare(frames);
            for voice in &mut self.voices {
                for (sides, frame) in block.iter_mut().zip(&*frames) {
                    if voice.stage == Stage::Free {
                        break;
                    }
                    let sample = voice.next(frame, waveforms, &self.speeds);
                    for side in sides {
                        *side += sample;
                    }
                }
            }
        }
    }

    /// How many notes there have been.
    #[cfg(test)]
    pub(crate) fn count(&self) -> u64 {
        self.count
    }

    /// The pitches of the notes that are held, from the lowest to the highest.
    #[cfg(test)]
    pub(crate) fn held(&self) -> Vec<u8> {
        let voices = self.voices.iter().filter(|voice| voice.is_held());
        let mut pitches: Vec<u8> = voices.map(|voice| voice.pitch).collect();
        pitches.sort_unstable();
        pitches
    }
}

#[cfg(test)]
mod tests;
