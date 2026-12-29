//! Instruments, which turn the notes of a track into sound.
//!
//! There is only one so far, the Test Synth. More built-in instruments, and those that are
//! plugins, are planned for milestone M7. The Test Synth has no window and no parameters, so
//! there is nothing to automate either.
//!
//! An [`InstrumentProcessor`] takes the same way as the processor of a plugin, see the
//! [`mixer`](crate::mixer): the control thread creates it and puts it into a snapshot, it moves
//! along from one snapshot to the next, and it comes back to the control thread to be dropped.

use std::f32::consts::TAU;

use serde_derive::{Deserialize, Serialize};

use crate::midi::{MAX_VELOCITY, MidiEvent, MidiEventKind};

/// The instrument of a track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstrumentRef {
    TestSynth,
}

impl InstrumentRef {
    /// Everything there is to choose from.
    pub const ALL: [Self; 1] = [Self::TestSynth];

    pub fn name(self) -> &'static str {
        match self {
            Self::TestSynth => "Test Synth",
        }
    }
}

/// The half of an instrument that is on the audio thread. None of its methods but
/// [`new`](Self::new) allocate, lock, perform I/O or panic.
#[derive(Debug, Clone)]
pub enum InstrumentProcessor {
    TestSynth(TestSynth),
}

impl InstrumentProcessor {
    pub fn new(instrument: InstrumentRef, sample_rate: u32) -> Self {
        match instrument {
            InstrumentRef::TestSynth => Self::TestSynth(TestSynth::new(sample_rate)),
        }
    }

    pub fn note_on(&mut self, pitch: u8, velocity: u8) {
        match self {
            Self::TestSynth(synth) => synth.note_on(pitch, velocity),
        }
    }

    pub fn note_off(&mut self, pitch: u8) {
        match self {
            Self::TestSynth(synth) => synth.note_off(pitch),
        }
    }

    /// Lets go of all notes, which then fade out as usual.
    pub fn all_notes_off(&mut self) {
        match self {
            Self::TestSynth(synth) => synth.all_notes_off(),
        }
    }

    /// Falls silent at once. Only for when nobody can hear it.
    pub fn reset(&mut self) {
        match self {
            Self::TestSynth(synth) => synth.reset(),
        }
    }

    pub fn is_silent(&self) -> bool {
        match self {
            Self::TestSynth(synth) => synth.active_voices() == 0,
        }
    }

    /// Plays an event from a MIDI device.
    pub fn handle(&mut self, event: MidiEvent) {
        match event.kind {
            MidiEventKind::NoteOn { velocity } => self.note_on(event.pitch, velocity),
            MidiEventKind::NoteOff => self.note_off(event.pitch),
            MidiEventKind::Other => {}
        }
    }

    /// Adds the next frames to `block`, each of which has a left and a right side.
    pub fn process(&mut self, block: &mut [[f32; 2]]) {
        match self {
            Self::TestSynth(synth) => synth.process(block),
        }
    }
}

const ATTACK_SECONDS: f32 = 0.005;
const DECAY_SECONDS: f32 = 0.1;
const RELEASE_SECONDS: f32 = 0.1;
/// How loud a note stays after its decay, compared to its peak.
const SUSTAIN: f32 = 0.7;

/// The peak of a note at full velocity. Leaves room for a few of them at once.
const VOICE_GAIN: f32 = 0.25;

/// A simple synthesizer for trying things out: sine waves with an envelope.
#[derive(Debug, Clone)]
pub struct TestSynth {
    voices: [Voice; Self::VOICES],
    /// How many notes there have been, to tell which one is the oldest.
    count: u64,
    sample_rate: f32,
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
    pitch: u8,
    /// Larger than that of all notes before it.
    number: u64,
    /// Where in the wave it is, from 0 to 1, and how far it gets with each frame.
    phase: f32,
    phase_step: f32,
    /// The current amplitude, and how it changes with each frame.
    level: f32,
    level_step: f32,
    /// The frames that are left of a stage that ends by itself.
    remaining: u32,
    /// The amplitude at the end of the attack.
    peak: f32,
}

impl Voice {
    fn is_held(&self) -> bool {
        matches!(self.stage, Stage::Attack | Stage::Decay | Stage::Sustain)
    }

    /// Enters a stage in which the level goes to `level`.
    fn enter(&mut self, stage: Stage, level: f32, seconds: f32, sample_rate: f32) {
        self.stage = stage;
        self.remaining = (seconds * sample_rate).max(1.0) as u32;
        self.level_step = (level - self.level) / self.remaining as f32;
    }

    fn release(&mut self, sample_rate: f32) {
        self.enter(Stage::Release, 0.0, RELEASE_SECONDS, sample_rate);
    }

    /// Goes on by one frame.
    fn next(&mut self, sample_rate: f32) -> f32 {
        let sample = (self.phase * TAU).sin() * self.level;
        self.phase += self.phase_step;
        self.phase -= self.phase.floor();
        self.level += self.level_step;
        if self.stage != Stage::Sustain {
            self.remaining = self.remaining.saturating_sub(1);
            if self.remaining == 0 {
                self.finish_stage(sample_rate);
            }
        }
        sample
    }

    fn finish_stage(&mut self, sample_rate: f32) {
        let sustained = self.peak * SUSTAIN;
        match self.stage {
            Stage::Attack => {
                self.level = self.peak;
                self.enter(Stage::Decay, sustained, DECAY_SECONDS, sample_rate);
            }
            Stage::Decay => {
                self.stage = Stage::Sustain;
                (self.level, self.level_step) = (sustained, 0.0);
            }
            Stage::Release => *self = Self::default(),
            Stage::Free | Stage::Sustain => {}
        }
    }
}

impl TestSynth {
    /// How many notes can sound at once.
    pub const VOICES: usize = 16;

    pub fn new(sample_rate: u32) -> Self {
        Self {
            voices: [Voice::default(); Self::VOICES],
            count: 0,
            sample_rate: sample_rate.max(1) as f32,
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
        let (number, sample_rate) = (self.count, self.sample_rate);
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
        let frequency = 440.0 * ((f32::from(pitch) - 69.0) / 12.0).exp2();
        voice.pitch = pitch;
        voice.number = number;
        voice.phase_step = frequency / sample_rate;
        voice.peak = VOICE_GAIN * f32::from(velocity.min(MAX_VELOCITY)) / f32::from(MAX_VELOCITY);
        voice.enter(Stage::Attack, voice.peak, ATTACK_SECONDS, sample_rate);
    }

    /// Lets go of a note. If there are several with this pitch, it is the one that began first.
    pub fn note_off(&mut self, pitch: u8) {
        let voices = self.voices.iter_mut();
        let voice = voices
            .filter(|voice| voice.is_held() && voice.pitch == pitch)
            .min_by_key(|voice| voice.number);
        if let Some(voice) = voice {
            voice.release(self.sample_rate);
        }
    }

    pub fn all_notes_off(&mut self) {
        for voice in self.voices.iter_mut().filter(|voice| voice.is_held()) {
            voice.release(self.sample_rate);
        }
    }

    fn reset(&mut self) {
        self.voices = [Voice::default(); Self::VOICES];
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

    fn process(&mut self, block: &mut [[f32; 2]]) {
        for voice in &mut self.voices {
            for frame in block.iter_mut() {
                if voice.stage == Stage::Free {
                    break;
                }
                let sample = voice.next(self.sample_rate);
                for side in frame {
                    *side += sample;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    fn frames(seconds: f32) -> usize {
        (seconds * RATE as f32) as usize
    }

    /// Renders a while and returns the left side.
    fn render(synth: &mut TestSynth, seconds: f32) -> Vec<f32> {
        let mut block = vec![[0.0; 2]; frames(seconds)];
        synth.process(&mut block);
        assert!(block.iter().all(|[left, right]| left == right));
        block.iter().map(|[left, _]| *left).collect()
    }

    fn peak(sound: &[f32]) -> f32 {
        sound
            .iter()
            .fold(0.0, |peak, sample| peak.max(sample.abs()))
    }

    #[test]
    fn a_note_has_an_attack_a_decay_and_a_release() {
        let mut synth = TestSynth::new(RATE);
        assert_eq!(peak(&render(&mut synth, 0.1)), 0.0);
        synth.note_on(69, 127);
        let attack = render(&mut synth, 0.005);
        // It begins in silence and gets louder.
        assert!(attack[0] == 0.0 && peak(&attack[..24]) < 0.1 * VOICE_GAIN);
        let start = render(&mut synth, 0.01);
        assert!((peak(&start) - VOICE_GAIN).abs() < 0.05 * VOICE_GAIN);
        render(&mut synth, 0.1);
        let sustained = render(&mut synth, 1.0);
        assert!((peak(&sustained) - SUSTAIN * VOICE_GAIN).abs() < 1e-3);
        // 440 times up and down per second.
        let crossings = sustained.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0);
        assert!((439..=441).contains(&crossings.count()));

        synth.note_off(69);
        let release = render(&mut synth, 0.05);
        assert!(peak(&release[frames(0.04)..]) < 0.7 * SUSTAIN * VOICE_GAIN);
        assert_eq!(synth.active_voices(), 1);
        render(&mut synth, 0.051);
        assert_eq!(synth.active_voices(), 0);
        assert_eq!(peak(&render(&mut synth, 0.1)), 0.0);
    }

    #[test]
    fn the_velocity_makes_a_note_louder() {
        let level = |velocity| {
            let mut synth = TestSynth::new(RATE);
            synth.note_on(60, velocity);
            render(&mut synth, 0.2);
            peak(&render(&mut synth, 0.1))
        };
        assert!((level(127) / level(64) - 127.0 / 64.0).abs() < 0.01);
        assert!(level(1) > 0.0);
    }

    #[test]
    fn only_so_many_notes_sound_at_once() {
        let mut synth = TestSynth::new(RATE);
        for pitch in 40..56 {
            synth.note_on(pitch, 100);
        }
        assert_eq!(synth.active_voices(), TestSynth::VOICES);
        // The oldest one gives way.
        synth.note_on(70, 100);
        assert_eq!(synth.active_voices(), TestSynth::VOICES);
        assert_eq!(synth.held(), (41..56).chain([70]).collect::<Vec<u8>>());
        // One that is fading out is a better choice, even if it is not the oldest.
        render(&mut synth, 0.2);
        synth.note_off(50);
        render(&mut synth, 0.01);
        synth.note_off(51);
        synth.note_on(71, 100);
        let expected: Vec<u8> = (41..50).chain(52..56).chain([70, 71]).collect();
        assert_eq!(synth.held(), expected);
        let fading = synth.voices.iter().find(|v| v.stage == Stage::Release);
        assert_eq!(fading.unwrap().pitch, 51);
        // Voices become free again.
        synth.all_notes_off();
        assert!(synth.held().is_empty());
        render(&mut synth, 0.11);
        assert_eq!(synth.active_voices(), 0);
    }

    /// Neither the beginning nor the end of a note clicks, and neither does taking the place of
    /// another one.
    #[test]
    fn notes_do_not_click() {
        let mut synth = TestSynth::new(RATE);
        let mut sound = Vec::new();
        for pitch in 40..58 {
            synth.note_on(pitch, 127);
            sound.extend(render(&mut synth, 0.0137));
        }
        synth.note_off(57);
        sound.extend(render(&mut synth, 0.0031));
        synth.all_notes_off();
        sound.extend(render(&mut synth, 0.2));
        let steps = sound.windows(2).map(|pair| (pair[1] - pair[0]).abs());
        // As steep as 16 sine waves of 220 Hz at full level could be, at most.
        let steepest = 16.0 * VOICE_GAIN * TAU * 220.0 / RATE as f32;
        assert!(steps.fold(0.0, f32::max) < steepest);
        assert_eq!(sound.last(), Some(&0.0));
    }

    #[test]
    fn the_same_pitch_can_be_played_twice() {
        let mut synth = TestSynth::new(RATE);
        synth.note_on(60, 100);
        render(&mut synth, 0.01);
        synth.note_on(60, 50);
        assert_eq!(synth.held(), [60, 60]);
        synth.note_off(60);
        // The second one goes on.
        let left = synth.voices.iter().find(|voice| voice.is_held()).unwrap();
        assert_eq!(left.number, 2);
        synth.note_off(60);
        synth.note_off(60);
        synth.note_off(99);
        assert!(synth.held().is_empty());
    }

    #[test]
    fn processors_play_events() {
        let mut processor = InstrumentProcessor::new(InstrumentRef::TestSynth, RATE);
        assert!(processor.is_silent());
        processor.handle(MidiEvent::note_on(0, 60, 100));
        assert!(!processor.is_silent());
        processor.handle(MidiEvent {
            channel: 0,
            kind: MidiEventKind::Other,
            pitch: 60,
        });
        let mut block = [[0.5; 2]; 100];
        processor.process(&mut block);
        // Adds to what is there.
        assert_eq!(block[0], [0.5; 2]);
        assert!(block[50][0] > 0.5);
        processor.handle(MidiEvent::note_off(0, 60));
        let InstrumentProcessor::TestSynth(synth) = &processor;
        assert!(synth.held().is_empty() && !processor.is_silent());
        processor.reset();
        assert!(processor.is_silent());
    }
}
