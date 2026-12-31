use super::*;
use crate::instrument::{InstrumentKind, InstrumentProcessor, InstrumentSettings, SynthParams};

const RATE: u32 = 48_000;

fn sample(frames: Vec<[f32; 2]>, sample_rate: u32) -> Option<Sample> {
    Some(Sample {
        path: "sample.wav".into(),
        audio: Some(Arc::new(SampleAudio {
            frames,
            sample_rate,
            channels: 2,
        })),
    })
}

/// At full gain, so that what comes out is what is in the sample.
fn settings(frames: Vec<[f32; 2]>) -> SamplerSettings {
    SamplerSettings {
        gain: 1.0,
        sample: sample(frames, RATE),
        ..SamplerSettings::default()
    }
}

/// A line whose value is the number of the frame, and the negative of it on the right.
fn line(frames: usize) -> Vec<[f32; 2]> {
    (0..frames)
        .map(|frame| [frame as f32, -(frame as f32)])
        .collect()
}

fn play(sampler: &mut Sampler, frames: usize) -> Vec<[f32; 2]> {
    let mut block = vec![[0.0; 2]; frames];
    sampler.begin_ramps(frames);
    sampler.process(&mut block);
    block
}

fn left(block: &[[f32; 2]]) -> Vec<f32> {
    block.iter().map(|[left, _]| *left).collect()
}

fn assert_close(actual: &[f32], expected: &[f32]) {
    assert_eq!(actual.len(), expected.len());
    for (index, (a, b)) in actual.iter().zip(expected).enumerate() {
        assert!((a - b).abs() < 1e-3, "{index}: {actual:?} {expected:?}");
    }
}

#[test]
fn the_speed_follows_the_note_and_both_sample_rates() {
    for (pitch, root_note, ratio, speed) in [
        (60, 60.0, 1.0, 1.0),
        (72, 60.0, 1.0, 2.0),
        (48, 60.0, 1.0, 0.5),
        (61, 60.0, 1.0, 1.059_463_094_359),
        (67, 60.0, 1.0, 1.498_307_076_877),
        (69, 69.0, 1.0, 1.0),
        (60, 72.0, 1.0, 0.5),
        // A file with 44.1 kHz on a device with 48 kHz.
        (60, 60.0, 0.918_75, 0.918_75),
        (72, 60.0, 2.0, 4.0),
        (127, 0.0, 1.0, 1_534.266_446_7),
    ] {
        let actual = playback_speed(pitch, root_note, ratio);
        assert!(
            (actual / speed - 1.0).abs() < 1e-6,
            "{pitch} {root_note}: {actual}"
        );
    }
}

#[test]
fn the_root_note_plays_the_sample_as_it_is() {
    let mut sampler = Sampler::new(&settings(line(5)), RATE);
    assert!(sampler.is_silent());
    sampler.note_on(60, 127);
    let block = play(&mut sampler, 8);
    // Both sides, and silence after the end.
    let expected = [0.0, 1.0, 2.0, 3.0, 4.0, 0.0, 0.0, 0.0];
    assert_eq!(left(&block), expected);
    assert!(block.iter().all(|[left, right]| *left == -*right));
    // It is over although the note is still held.
    assert!(sampler.is_silent());
}

#[test]
fn other_notes_are_in_between_the_frames() {
    // Half as fast, an octave below.
    let mut sampler = Sampler::new(&settings(line(4)), RATE);
    sampler.note_on(48, 127);
    let expected = [0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 1.5, 0.0, 0.0];
    assert_eq!(left(&play(&mut sampler, 10)), expected);
    assert!(sampler.is_silent());
    // A fifth above, twice as far apart as the notes are.
    let mut sampler = Sampler::new(&settings(line(100)), RATE);
    sampler.note_on(67, 127);
    let speed = 1.498_307_1;
    let expected: Vec<f32> = (0..20).map(|frame| frame as f32 * speed).collect();
    assert_close(&left(&play(&mut sampler, 20)), &expected);
}

#[test]
fn files_with_another_sample_rate_are_in_tune() {
    let mut settings = settings(Vec::new());
    settings.sample = sample(line(100), 24_000);
    let mut sampler = Sampler::new(&settings, RATE);
    sampler.note_on(60, 127);
    let expected: Vec<f32> = (0..20).map(|frame| frame as f32 * 0.5).collect();
    assert_eq!(left(&play(&mut sampler, 20)), expected);

    // A second of the file takes a second, whatever the device does.
    for (file, device) in [(44_100, 48_000), (96_000, 44_100), (8_000, 48_000)] {
        settings.sample = sample(vec![[1.0; 2]; file as usize], file);
        let mut sampler = Sampler::new(&settings, device);
        sampler.note_on(60, 127);
        let block = play(&mut sampler, 2 * device as usize);
        let length = block.iter().filter(|[left, _]| *left > 0.5).count();
        // The last frame of the file falls to silence, which takes a few frames.
        assert!(length.abs_diff(device as usize) <= 5, "{file}: {length}");
    }
}

#[test]
fn the_velocity_and_the_gain_are_factors() {
    let mut settings = settings(vec![[1.0, 0.5]; 1_000]);
    settings.gain = 0.5;
    let mut sampler = Sampler::new(&settings, RATE);
    sampler.note_on(60, 64);
    let factor = 0.5 * 64.0 / 127.0;
    assert_eq!(play(&mut sampler, 1), [[factor, factor / 2.0]]);
    // The gain gets there on a straight line within the block.
    sampler.set_target(GAIN, 1.0);
    let block = left(&play(&mut sampler, 100));
    let from = factor;
    let expected: Vec<f32> = (1..=100)
        .map(|frame| from + from * frame as f32 / 100.0)
        .collect();
    assert_close(&block, &expected);
}

#[test]
fn a_note_fades_out_after_it_is_let_go_of() {
    let mut settings = settings(vec![[1.0; 2]; 10_000]);
    // 100 frames.
    settings.release = 100.0 / f64::from(RATE);
    let mut sampler = Sampler::new(&settings, RATE);
    sampler.note_on(60, 127);
    assert!(
        play(&mut sampler, 50)
            .iter()
            .all(|frame| *frame == [1.0; 2])
    );
    sampler.note_off(60);
    let fade = left(&play(&mut sampler, 120));
    let expected: Vec<f32> = (0..120)
        .map(|frame| (1.0 - frame as f32 / 100.0).max(0.0))
        .collect();
    assert_close(&fade, &expected);
    assert!(sampler.is_silent());

    // Another release takes effect in the middle of it.
    sampler.note_on(60, 127);
    sampler.note_off(60);
    play(&mut sampler, 50);
    sampler.set_target(RELEASE, 1.0);
    let slow = left(&play(&mut sampler, 100));
    assert!((slow[0] - 0.5).abs() < 0.02 && slow[99] > 0.45);
    // All notes at once.
    sampler.note_on(62, 127);
    sampler.all_notes_off();
    sampler.set_target(RELEASE, 0.001);
    play(&mut sampler, 60);
    assert!(sampler.is_silent());
}

/// An end that belongs to a note whose sample is over must not take another one with it.
#[test]
fn every_note_waits_for_its_own_end() {
    let mut sampler = Sampler::new(&settings(vec![[1.0; 2]; 100]), RATE);
    sampler.note_on(60, 127);
    play(&mut sampler, 150);
    sampler.note_on(60, 127);
    play(&mut sampler, 10);
    // This is about the first one.
    sampler.note_off(60);
    assert!(
        play(&mut sampler, 50)
            .iter()
            .all(|frame| *frame == [1.0; 2])
    );
    sampler.note_off(60);
    assert!(play(&mut sampler, 10)[9][0] < 1.0);
    // More ends than notes do no harm.
    sampler.note_off(60);
    sampler.note_off(200);
}

#[test]
fn there_are_sixteen_voices() {
    let mut sampler = Sampler::new(&settings(vec![[0.01; 2]; 100_000]), RATE);
    for pitch in 40..40 + Sampler::VOICES as u8 {
        sampler.note_on(pitch, 127);
    }
    assert_eq!(sampler.active_voices(), Sampler::VOICES);
    let pitches = |sampler: &Sampler| {
        let voices = sampler.voices.iter().filter(|voice| voice.is_sounding);
        let mut pitches: Vec<u8> = voices.map(|voice| voice.pitch).collect();
        pitches.sort_unstable();
        pitches
    };
    // The oldest one makes room.
    sampler.note_on(100, 127);
    assert_eq!(sampler.active_voices(), Sampler::VOICES);
    assert_eq!(pitches(&sampler)[0], 41);
    // One that is fading out goes before the older ones.
    sampler.note_off(50);
    play(&mut sampler, 10);
    sampler.note_on(101, 127);
    let now = pitches(&sampler);
    assert!(now.contains(&41) && !now.contains(&50) && now.contains(&101));
    // A voice is free again after its note.
    sampler.all_notes_off();
    play(&mut sampler, RATE as usize / 10);
    assert_eq!(sampler.active_voices(), 0);
    sampler.note_on(60, 127);
    assert_eq!(sampler.active_voices(), 1);
    sampler.reset();
    assert!(sampler.is_silent());
    assert_eq!(play(&mut sampler, 10), vec![[0.0; 2]; 10]);
}

/// If a note takes the place of another one, what was heard of that does not break off.
#[test]
fn a_note_that_makes_room_does_not_click() {
    // Rises slowly from silence, and stays.
    let rising = |frame: usize| (frame as f32 / 2_000.0).min(1.0);
    let frames = (0..100_000).map(|frame| [rising(frame); 2]).collect();
    let mut sampler = Sampler::new(&settings(frames), RATE);
    for _ in 0..Sampler::VOICES {
        sampler.note_on(60, 127);
    }
    let before = left(&play(&mut sampler, 3_000));
    assert!((before[2_999] - 16.0).abs() < 1e-3);
    sampler.note_on(60, 127);
    let mut all = vec![before[2_999]];
    all.extend(left(&play(&mut sampler, 1_000)));
    let step = all.windows(2).map(|pair| (pair[1] - pair[0]).abs());
    let largest = step.fold(0.0, f32::max);
    assert!(largest < 0.02, "{largest}");
    assert!((all[1_000] - 15.5).abs() < 0.01, "{}", all[1_000]);
}

#[test]
fn another_root_note_changes_the_notes_that_sound() {
    let mut sampler = Sampler::new(&settings(line(1_000)), RATE);
    sampler.note_on(60, 127);
    play(&mut sampler, 10);
    sampler.set_target(ROOT_NOTE, 48.0);
    // Goes on from where it is, twice as fast.
    assert_eq!(left(&play(&mut sampler, 4)), [10.0, 12.0, 14.0, 16.0]);
    // Only whole notes.
    sampler.set_target(ROOT_NOTE, 59.6);
    play(&mut sampler, 1);
    assert_eq!(left(&play(&mut sampler, 2)), [19.0, 20.0]);
}

#[test]
fn a_missing_sample_is_silent() {
    for sample in [
        None,
        Some(Sample {
            path: "gone.wav".into(),
            audio: None,
        }),
        sample(Vec::new(), RATE),
        sample(vec![[1.0; 2]; 10], 0),
    ] {
        let is_empty = sample.as_ref().is_none_or(|sample| {
            let audio = sample.audio.as_ref();
            audio.is_none_or(|audio| audio.frames.is_empty())
        });
        let settings = SamplerSettings {
            sample,
            ..SamplerSettings::default()
        };
        let mut sampler = Sampler::new(&settings, RATE);
        for pitch in 0..=127 {
            sampler.note_on(pitch, 127);
        }
        let block = play(&mut sampler, 100);
        if is_empty {
            assert_eq!(block, vec![[0.0; 2]; 100]);
        }
        assert!(block.iter().flatten().all(|sample| sample.is_finite()));
        sampler.note_off(60);
        sampler.all_notes_off();
    }
}

#[test]
fn parameters_are_limited() {
    let mut settings = SamplerSettings::default();
    for info in SamplerSettings::INFO {
        assert_eq!(settings.get(info.id), Some(info.default), "{}", info.name);
    }
    for (param_id, value, limited) in [
        (GAIN, 7.0, 1.0),
        (GAIN, -1.0, 0.0),
        (ROOT_NOTE, 63.4, 63.0),
        (ROOT_NOTE, 500.0, 127.0),
        (ROOT_NOTE, -3.0, 0.0),
        (RELEASE, 0.0, 0.001),
        (RELEASE, 9.0, 2.0),
    ] {
        assert!(settings.set(param_id, value));
        assert_eq!(settings.get(param_id), Some(limited), "{param_id} {value}");
    }
    assert!(!settings.set(GAIN, f64::NAN) && !settings.set(0, 0.5));
    assert_eq!(settings.get(0), None);
    // Automation only knows the ID, so no other instrument may have the same ones.
    for kind in InstrumentKind::BUILT_IN {
        for info in kind.params() {
            assert_eq!(InstrumentKind::of_param(info.id), Some((kind, info)));
            assert!(info.choices.is_empty() || info.stepped);
        }
    }
    assert_eq!(InstrumentKind::of_param(99), None);
}

#[test]
fn it_takes_another_instrument_for_another_sample() {
    let same = |one: &SamplerSettings, other: &SamplerSettings| {
        InstrumentSettings::from(one.clone()).is_same_sound(&other.clone().into())
    };
    let first = settings(line(10));
    let mut changed = first.clone();
    changed.gain = 0.1;
    changed.root_note = 20;
    assert!(same(&first, &changed));
    // Equal, but loaded once more, because the file may be another one by now.
    assert!(!same(&first, &settings(line(10))));
    assert_ne!(first, settings(line(10)));
    let none = SamplerSettings::default();
    assert!(!same(&first, &none) && same(&none, &none));
    let synth = InstrumentSettings::from(SynthParams::default());
    assert!(!synth.is_same_sound(&none.into()));
}

/// The same way as for the synthesizer: a queue, and automation that wins.
#[test]
fn processors_get_new_values_and_follow_automation() {
    let mut settings = InstrumentSettings::from(settings(vec![[1.0; 2]; 100_000]));
    let (mut control, mut processor) = InstrumentProcessor::new(&settings, RATE);
    let last = |processor: &mut InstrumentProcessor| {
        let mut block = [[0.0; 2]; 64];
        processor.begin_block(block.len());
        processor.process(&mut block);
        block[63]
    };
    processor.note_on(60, 127);
    assert_eq!(last(&mut processor), [1.0; 2]);
    settings.set(GAIN, 0.5);
    control.send(&settings);
    assert_eq!(last(&mut processor), [0.5; 2]);
    processor.automate(GAIN, 0.25, None);
    assert_eq!(last(&mut processor), [0.25; 2]);
    // Begins there after a jump, and automation of the synthesizer does no harm.
    processor.automate(GAIN, 0.75, Some(0.75));
    processor.automate(0, 1.0, Some(1.0));
    assert_eq!(last(&mut processor), [0.75; 2]);
    assert_eq!(last(&mut processor), [0.5; 2]);
    assert!(!processor.is_silent());
    processor.reset();
    assert!(processor.is_silent());
}
