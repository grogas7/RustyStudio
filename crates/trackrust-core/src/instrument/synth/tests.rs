use std::f32::consts::TAU;

use super::*;

const RATE: u32 = 48_000;

/// How long a block of the audio device is in most tests.
const BLOCK: usize = 256;

fn frames(seconds: f32) -> usize {
    (seconds * RATE as f32) as usize
}

fn synth(params: SynthParams) -> Synth {
    Synth::new(&params, RATE)
}

/// Renders a while and returns the left side.
fn render(synth: &mut Synth, frames: usize) -> Vec<f32> {
    let mut block = vec![[0.0; 2]; frames];
    synth.process(&mut block);
    assert!(block.iter().all(|[left, right]| left == right));
    block.iter().map(|[left, _]| *left).collect()
}

/// Changes parameters and renders blocks. The new values are reached with the end of the first.
fn change(synth: &mut Synth, changes: &[(u32, f64)], blocks: usize) -> Vec<f32> {
    for (param_id, value) in changes {
        synth.set_target(*param_id, *value);
    }
    let mut sound = Vec::new();
    for _ in 0..blocks {
        synth.begin_ramps(BLOCK);
        sound.extend(render(synth, BLOCK));
    }
    sound
}

fn peak(sound: &[f32]) -> f32 {
    sound
        .iter()
        .fold(0.0, |peak, sample| peak.max(sample.abs()))
}

/// The largest difference from one sample to the next.
fn steepest(sound: &[f32]) -> f32 {
    let steps = sound.windows(2).map(|pair| (pair[1] - pair[0]).abs());
    steps.fold(0.0, f32::max)
}

/// How much there is of a frequency, as the amplitude of a sine wave.
fn amount(sound: &[f32], frequency: f32) -> f32 {
    let (mut sine, mut cosine) = (0.0_f64, 0.0_f64);
    for (index, sample) in sound.iter().enumerate() {
        // Fades in and out, so that other frequencies do not leak into this one.
        let window = 1.0 - (f64::from(TAU) * index as f64 / sound.len() as f64).cos();
        let angle = 2.0 * PI * f64::from(frequency) * index as f64 / f64::from(RATE);
        sine += window * f64::from(*sample) * angle.sin();
        cosine += window * f64::from(*sample) * angle.cos();
    }
    (2.0 * sine.hypot(cosine) / sound.len() as f64) as f32
}

/// A note at full gain that is held long enough to be steady. Full velocity.
fn steady(params: SynthParams, pitch: u8) -> Vec<f32> {
    let mut synth = synth(SynthParams {
        sustain: 1.0,
        gain: 1.0,
        ..params
    });
    synth.note_on(pitch, 127);
    render(&mut synth, frames(0.5));
    render(&mut synth, frames(0.5))
}

#[test]
fn parameters_have_ranges_defaults_and_ids() {
    // Projects refer to the IDs, and leave out values that are the defaults. So none of this can
    // change without changing how existing projects sound.
    let expected = [
        (0, "Waveform", 0.0, 3.0, 0.0),
        (1, "Attack", 0.001, 2.0, 0.005),
        (2, "Decay", 0.001, 2.0, 0.1),
        (3, "Sustain", 0.0, 1.0, 0.7),
        (4, "Release", 0.001, 3.0, 0.1),
        (5, "Cutoff", 20.0, 20_000.0, 20_000.0),
        (6, "Resonance", 0.0, 1.0, 0.0),
        (7, "Gain", 0.0, 1.0, 0.8),
    ];
    let defaults = SynthParams::default();
    for (info, expected) in SynthParams::INFO.iter().zip(expected) {
        let found = (info.id, info.name, info.min, info.max, info.default);
        assert_eq!(found, expected);
        assert_eq!(defaults.get(info.id), Some(info.default));
        assert_eq!(SynthParams::info(info.id), Some(info));
        assert!(!info.logarithmic || info.min > 0.0);
    }
    assert!(defaults.is_default());
    assert_eq!((defaults.get(8), SynthParams::info(8)), (None, None));
}

#[test]
fn values_are_kept_within_their_ranges() {
    let mut params = SynthParams::default();
    for info in SynthParams::INFO {
        for (value, expected) in [
            (-1e9, info.min),
            (1e9, info.max),
            (f64::INFINITY, info.max),
            (info.default, info.default),
        ] {
            assert!(params.set(info.id, value));
            assert_eq!(params.get(info.id), Some(expected), "{}", info.name);
        }
        assert!(!params.set(info.id, f64::NAN));
        assert_eq!(params.get(info.id), Some(info.default));
    }
    assert!(!params.set(99, 0.5));
    assert!(params.is_default());
    // There is nothing between two waveforms.
    for (value, waveform) in [
        (0.4, Waveform::Sine),
        (0.6, Waveform::Saw),
        (2.0, Waveform::Square),
        (2.5, Waveform::Triangle),
    ] {
        params.set(WAVEFORM, value);
        assert_eq!(params.waveform, waveform);
        assert_eq!(params.get(WAVEFORM), Some(waveform.value()));
    }
}

/// Every frame of the envelope, with times that are easy to count.
#[test]
fn the_envelope_is_exact_to_the_sample() {
    let params = SynthParams {
        attack: 0.01,
        decay: 0.02,
        sustain: 0.5,
        release: 0.04,
        ..SynthParams::default()
    };
    let mut synth = Synth::new(&params, 1_000);
    let level = |synth: &mut Synth| {
        render(synth, 1);
        synth.voices[0].level
    };
    synth.note_on(60, 127);
    let near = |level: f32, expected: f32| assert!((level - expected).abs() < 1e-6, "{level}");
    for frame in 0..10 {
        near(level(&mut synth), frame as f32 / 10.0);
    }
    for frame in 0..20 {
        near(level(&mut synth), 1.0 - 0.5 * frame as f32 / 20.0);
    }
    for _ in 0..50 {
        assert_eq!(level(&mut synth), 0.5);
    }
    synth.note_off(60);
    for frame in 0..40 {
        near(level(&mut synth), 0.5 * (1.0 - frame as f32 / 40.0));
    }
    assert_eq!(synth.active_voices(), 0);

    // The velocity scales all of it, and letting go early goes on from there.
    synth.note_on(60, 64);
    let mut last = 0.0;
    for _ in 0..6 {
        last = level(&mut synth);
    }
    near(last, 0.5 * 64.0 / 127.0);
    synth.note_off(60);
    near(level(&mut synth), last);
    near(level(&mut synth), last * 39.0 / 40.0);
}

#[test]
fn a_note_has_the_right_pitch_and_level() {
    let mut synth = synth(SynthParams::default());
    assert_eq!(peak(&render(&mut synth, frames(0.1))), 0.0);
    synth.note_on(69, 127);
    let attack = render(&mut synth, frames(0.005));
    assert!(attack[0] == 0.0 && peak(&attack[..24]) < 0.03);
    // A quarter is the peak at the default gain, and 70% of that stay.
    assert!((peak(&render(&mut synth, frames(0.01))) - 0.25).abs() < 0.0125);
    render(&mut synth, frames(0.1));
    let sustained = render(&mut synth, frames(1.0));
    assert!((peak(&sustained) - 0.175).abs() < 1e-3);
    let crossings = sustained.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0);
    assert!((439..=441).contains(&crossings.count()));
    synth.note_off(69);
    render(&mut synth, frames(0.1) + 1);
    assert_eq!(synth.active_voices(), 0);
    assert_eq!(peak(&render(&mut synth, frames(0.1))), 0.0);
}

#[test]
fn the_velocity_makes_a_note_louder() {
    let level = |velocity| {
        let mut synth = synth(SynthParams::default());
        synth.note_on(60, velocity);
        render(&mut synth, frames(0.2));
        peak(&render(&mut synth, frames(0.1)))
    };
    assert!((level(127) / level(64) - 127.0 / 64.0).abs() < 0.01);
    assert!(level(1) > 0.0);
}

/// Each waveform has its own mix of harmonics.
#[test]
fn waveforms_have_the_right_harmonics() {
    let frequency = 440.0 * (-24.0_f32 / 12.0).exp2();
    let pi = std::f32::consts::PI;
    for (waveform, harmonics) in [
        (Waveform::Sine, [1.0, 0.0, 0.0]),
        (Waveform::Saw, [2.0 / pi, 1.0 / pi, 2.0 / (3.0 * pi)]),
        (Waveform::Square, [4.0 / pi, 0.0, 4.0 / (3.0 * pi)]),
        (
            Waveform::Triangle,
            [8.0 / (pi * pi), 0.0, 8.0 / (9.0 * pi * pi)],
        ),
    ] {
        let sound = steady(
            SynthParams {
                waveform,
                ..SynthParams::default()
            },
            45,
        );
        for (index, expected) in harmonics.into_iter().enumerate() {
            let found = amount(&sound, frequency * (index + 1) as f32) / VOICE_GAIN;
            assert!(
                (found - expected).abs() < 0.01,
                "{waveform:?} {}: {found} instead of {expected}",
                index + 1
            );
        }
    }
}

/// High notes would come with wrong ones otherwise, see [`Waveform::at`].
#[test]
fn jumps_are_rounded_off() {
    // The harmonics of this pitch beyond half the sample rate come back at other frequencies.
    let (pitch, frequency) = (100, 440.0 * (31.0_f32 / 12.0).exp2());
    let wrong = RATE as f32 - 11.0 * frequency;
    for waveform in [Waveform::Saw, Waveform::Square] {
        let sound = steady(
            SynthParams {
                waveform,
                ..SynthParams::default()
            },
            pitch,
        );
        let step = frequency / RATE as f32;
        let plain = |frame: usize| {
            let phase = (frame as f32 * step).fract();
            VOICE_GAIN
                * match waveform {
                    Waveform::Saw => 1.0 - 2.0 * phase,
                    _ if phase < 0.5 => 1.0,
                    _ => -1.0,
                }
        };
        let plain: Vec<f32> = (0..sound.len()).map(plain).collect();
        let (rounded, plain) = (amount(&sound, wrong), amount(&plain, wrong));
        // At least 12 dB less.
        assert!(rounded < 0.25 * plain, "{waveform:?}: {rounded} {plain}");
    }
}

#[test]
fn the_filter_takes_away_what_is_above_the_cutoff() {
    // A sine wave, so the peak is all there is to know.
    let level = |cutoff, resonance| {
        let sound = steady(
            SynthParams {
                cutoff,
                resonance,
                ..SynthParams::default()
            },
            69,
        );
        20.0 * (peak(&sound) / VOICE_GAIN).log10()
    };
    // Open, it leaves everything as it is.
    assert!(level(20_000.0, 0.0).abs() < 0.01);
    assert!(level(1_760.0, 0.0).abs() < 0.1);
    // At the cutoff it takes 3 dB, and above that 12 dB for every octave.
    assert!((level(440.0, 0.0) + 3.0).abs() < 0.1);
    assert!((level(110.0, 0.0) + 24.0).abs() < 0.3);
    assert!((level(55.0, 0.0) + 36.0).abs() < 0.3);
    // The resonance raises what is at the cutoff, and not what is far below it.
    assert!((level(440.0, 1.0) - 15.6).abs() < 0.2);
    assert!(level(440.0, 0.5) > level(440.0, 0.25) && level(440.0, 0.25) > level(440.0, 0.0));
    assert!(level(7_040.0, 1.0).abs() < 0.2);
}

#[test]
fn the_filter_works_at_every_sample_rate() {
    for rate in [1, 100, 8_000, 44_100, 192_000] {
        for (cutoff, resonance) in [(20.0, 1.0), (20_000.0, 1.0), (20_000.0, 0.0)] {
            let params = SynthParams {
                waveform: Waveform::Square,
                cutoff,
                resonance,
                ..SynthParams::default()
            };
            let mut synth = Synth::new(&params, rate);
            for pitch in [0, 60, 127] {
                synth.note_on(pitch, 127);
            }
            let sound = render(&mut synth, 5_000);
            assert!(sound.iter().all(|sample| sample.abs() < 8.0), "{rate}");
        }
    }
}

/// Moving a slider while a note sounds changes how it sounds from then on. It does not begin
/// again, there is no gap, and no click.
#[test]
fn notes_go_on_while_parameters_change() {
    for (param_id, value) in [
        (GAIN, 0.3),
        (SUSTAIN, 1.0),
        (SUSTAIN, 0.2),
        (RESONANCE, 1.0),
        (ATTACK, 2.0),
        (DECAY, 0.001),
        (RELEASE, 3.0),
        (CUTOFF, 5_000.0),
        (WAVEFORM, 3.0),
    ] {
        let mut synth = synth(SynthParams::default());
        synth.note_on(69, 127);
        render(&mut synth, frames(0.2));
        let before = change(&mut synth, &[], 4);
        let during = change(&mut synth, &[(param_id, value)], 1);
        let after = change(&mut synth, &[], 4);
        assert_eq!((synth.count(), synth.active_voices()), (1, 1));
        let levels = [&before, &after].map(|sound| peak(sound));
        let lowest = levels[0].min(levels[1]);
        // A block has more than two periods of this note.
        assert!(peak(&during) > 0.97 * lowest, "{param_id}");
        // A triangle is steeper than a sine at its corners, but far from a jump.
        let sound = [&before[..], &during, &after].concat();
        let limit = 1.05 * levels[0].max(levels[1]) * TAU * 440.0 / RATE as f32;
        assert!(steepest(&sound) < limit, "{param_id}: {}", steepest(&sound));
    }
}

/// One wave fades into the other without a hole in between.
#[test]
fn notes_go_on_while_the_waveform_changes() {
    let level = |sound: &[f32]| amount(sound, 440.0);
    for from in 0..4 {
        for to in 0..4 {
            let mut synth = synth(SynthParams::default());
            synth.note_on(69, 127);
            synth.jump(WAVEFORM, from.into());
            render(&mut synth, frames(0.2));
            let before = change(&mut synth, &[], 8);
            // As long as a slow block, so that there is something to measure in the middle of it.
            synth.set_target(WAVEFORM, to.into());
            synth.begin_ramps(8 * BLOCK);
            let during = render(&mut synth, 8 * BLOCK);
            let after = change(&mut synth, &[], 8);
            let lowest = level(&before).min(level(&after));
            assert!(level(&during) > 0.99 * lowest, "{from} {to}");
            assert_eq!((synth.count(), synth.active_voices()), (1, 1));
        }
    }
}

/// Values are reached exactly with the last frame of a block, no matter in how many parts the
/// block is rendered.
#[test]
fn changes_take_one_block() {
    let mut parts = synth(SynthParams::default());
    let mut whole = synth(SynthParams::default());
    let changes = [
        (GAIN, 0.25),
        (SUSTAIN, 0.5),
        (CUTOFF, 500.0),
        (WAVEFORM, 1.0),
    ];
    for synth in [&mut parts, &mut whole] {
        synth.note_on(60, 100);
        render(synth, 1_000);
        for (param_id, value) in changes {
            synth.set_target(param_id, value);
        }
        synth.begin_ramps(BLOCK);
    }
    render(&mut parts, 100);
    assert!(parts.gain.now > 0.25 && parts.gain.now < 0.8);
    // In octaves: after a quarter of the block, a quarter of them.
    let octaves = (parts.cutoff.now - 20_000_f64.log2()) / (500_f64 / 20_000.0).log2();
    assert!((octaves - 100.0 / 256.0).abs() < 1e-9);
    assert_eq!(parts.waveforms, [Waveform::Sine, Waveform::Saw]);
    render(&mut parts, BLOCK - 100);
    render(&mut whole, BLOCK);
    for synth in [&parts, &whole] {
        assert_eq!((synth.gain.now, synth.sustain.now), (0.25, 0.5));
        assert_eq!(synth.cutoff.now, 500_f64.log2());
        assert!(!synth.gain.is_moving() && !synth.cutoff.is_moving());
        assert_eq!(synth.waveforms, [Waveform::Saw; 2]);
    }
    let sounds = [&mut parts, &mut whole].map(|synth| render(synth, 5_000));
    let pairs = sounds[0].iter().zip(&sounds[1]);
    assert!(pairs.map(|(a, b)| (a - b).abs()).fold(0.0, f32::max) < 1e-3);
}

/// The way from one cutoff to the next is smooth as well, even across all octaves in one block.
#[test]
fn a_filter_sweep_does_not_click() {
    let mut synth = synth(SynthParams {
        waveform: Waveform::Saw,
        resonance: 0.5,
        cutoff: 100.0,
        ..SynthParams::default()
    });
    synth.note_on(45, 127);
    render(&mut synth, frames(0.2));
    let mut sound = Vec::new();
    for step in 0..40 {
        // Up and down again.
        let octaves = f64::from(20 - (step - 20_i32).abs()) / 20.0 * 3.0;
        sound.extend(change(&mut synth, &[(CUTOFF, 100.0 * octaves.exp2())], 1));
    }
    // What is left of the saw at 800 Hz and below could be this steep at most.
    let limit = 0.25 * 3.0 * TAU * 800.0 / RATE as f32;
    assert!(steepest(&sound) < limit, "{}", steepest(&sound));
}

#[test]
fn only_so_many_notes_sound_at_once() {
    let mut synth = synth(SynthParams::default());
    for pitch in 40..56 {
        synth.note_on(pitch, 100);
    }
    assert_eq!(synth.active_voices(), Synth::VOICES);
    // The oldest one gives way.
    synth.note_on(70, 100);
    assert_eq!(synth.active_voices(), Synth::VOICES);
    assert_eq!(synth.held(), (41..56).chain([70]).collect::<Vec<u8>>());
    // One that is fading out is a better choice, even if it is not the oldest.
    render(&mut synth, frames(0.2));
    synth.note_off(50);
    render(&mut synth, frames(0.01));
    synth.note_off(51);
    synth.note_on(71, 100);
    let expected: Vec<u8> = (41..50).chain(52..56).chain([70, 71]).collect();
    assert_eq!(synth.held(), expected);
    let fading = synth.voices.iter().find(|v| v.stage == Stage::Release);
    assert_eq!(fading.unwrap().pitch, 51);
    // Voices become free again.
    synth.all_notes_off();
    assert!(synth.held().is_empty());
    render(&mut synth, frames(0.11));
    assert_eq!(synth.active_voices(), 0);
}

/// Neither the beginning nor the end of a note clicks, and neither does taking the place of
/// another one.
#[test]
fn notes_do_not_click() {
    let mut synth = synth(SynthParams::default());
    let mut sound = Vec::new();
    for pitch in 40..58 {
        synth.note_on(pitch, 127);
        sound.extend(render(&mut synth, frames(0.0137)));
    }
    synth.note_off(57);
    sound.extend(render(&mut synth, frames(0.0031)));
    synth.all_notes_off();
    sound.extend(render(&mut synth, frames(0.2)));
    // As steep as 16 sine waves of 220 Hz at full level could be, at most.
    let limit = 16.0 * 0.25 * TAU * 220.0 / RATE as f32;
    assert!(steepest(&sound) < limit);
    assert_eq!(sound.last(), Some(&0.0));
}

#[test]
fn the_same_pitch_can_be_played_twice() {
    let mut synth = synth(SynthParams::default());
    synth.note_on(60, 100);
    render(&mut synth, frames(0.01));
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
