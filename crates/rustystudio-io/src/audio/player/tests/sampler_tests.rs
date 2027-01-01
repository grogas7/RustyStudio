//! Samplers from the file to the sound, with a device that does not exist.

use std::fs;
use std::path::Path;

use rustystudio_core::instrument::sampler::{GAIN, RELEASE, ROOT_NOTE};
use rustystudio_core::instrument::{SampleAudio, SamplerSettings};
use rustystudio_core::message::Preferences;
use rustystudio_core::project::Project;
use rustystudio_core::recovery::Recovery;

use super::project_tests::TestFolder;
use super::*;

const RATE: u32 = 8_000;

const SAMPLER: Option<InstrumentKind> = Some(InstrumentKind::Sampler);

/// Writes a constant level, a different one on each side.
fn stereo(folder: &TestFolder, name: &str, sides: [f32; 2], sample_rate: u32) -> PathBuf {
    let path = folder.file(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(&path, spec).unwrap();
    for _ in 0..4 * sample_rate {
        for side in sides {
            writer.write_sample(side).unwrap();
        }
    }
    writer.finalize().unwrap();
    path
}

/// A sampler on the first track that plays a note of four beats, which are two seconds.
fn with_sampler(rates: &'static [u32], sample: &Path) -> Fixture {
    let mut fixture = player(rates);
    fixture.player.set_instrument(1, SAMPLER).unwrap();
    fixture.player.load_sample(1, sample).unwrap();
    fixture.player.set_instrument_param(1, GAIN, 1.0).unwrap();
    fixture.edit(EditCommand::AddMidiClip {
        track_id: 1,
        start_beat: 0.0,
        length_beats: 8.0,
        name: String::new(),
    });
    for start_beat in [0.0, 4.0] {
        fixture.edit(EditCommand::AddNote {
            clip_id: 1,
            note: MidiNote {
                pitch: 60,
                velocity: 127,
                start_beat,
                length_beats: 4.0,
                channel: 0,
            },
        });
    }
    fixture.settle();
    fixture
}

/// The last frame of the next callback.
fn level(fixture: &mut Fixture) -> [f32; 2] {
    fixture.render_sides().map(|side| side[99])
}

fn settings(fixture: &Fixture) -> SamplerSettings {
    fixture.player.arrangement().tracks[0].sampler.clone()
}

fn audio(fixture: &Fixture) -> Arc<SampleAudio> {
    settings(fixture).sample.unwrap().audio.unwrap()
}

fn assert_sides(actual: [f32; 2], expected: [f32; 2]) {
    for (a, b) in actual.into_iter().zip(expected) {
        assert!((a - b).abs() < 1e-4, "{actual:?} is not {expected:?}");
    }
}

#[test]
fn a_sample_is_played_by_the_notes_of_a_track() {
    let folder = TestFolder::new("sampler-plays");
    // Any sample rate will do, unlike with clips.
    let file = stereo(&folder, "a.wav", [0.5, 0.25], 44_100);
    let mut fixture = with_sampler(&[RATE], &file);
    let track = &fixture.player.arrangement().tracks[0];
    assert_eq!(track.input_source, InputSource::Midi);
    fixture.play();
    // In the centre, both sides are as loud as for a clip.
    let expected = [0.5, 0.25].map(centred);
    assert_sides(level(&mut fixture), expected);

    // Neither faders, nor parameters, nor other tracks cut the note.
    let instance = fixture.player.instruments[&1].instance;
    for step in 0..20 {
        let part = f64::from(step) / 20.0;
        fixture.player.edit_track(2, |track| track.set_pan(0.5));
        fixture
            .player
            .set_instrument_param(1, RELEASE, 0.1 + part)
            .unwrap();
        fixture
            .player
            .set_instrument_param(1, ROOT_NOTE, 60.0 + part)
            .unwrap();
        fixture.player.add_track().unwrap();
        assert_sides(level(&mut fixture), expected);
        fixture.player.update();
    }
    fixture.player.set_instrument_param(1, GAIN, 0.5).unwrap();
    assert_sides(level(&mut fixture), expected.map(|side| side / 2.0));
    assert_eq!(fixture.player.instruments[&1].instance, instance);
}

#[test]
fn another_sample_ends_the_notes_and_is_heard_from_the_next_one_on() {
    let folder = TestFolder::new("sampler-swap");
    let first = stereo(&folder, "a.wav", [0.5; 2], RATE);
    let second = stereo(&folder, "b.wav", [-0.25; 2], RATE);
    let mut fixture = with_sampler(&[RATE], &first);
    fixture.play();
    let before = level(&mut fixture);
    assert_sides(before, [centred(0.5); 2]);
    let old = Arc::downgrade(&audio(&fixture));

    fixture.player.load_sample(1, &second).unwrap();
    // It fades out instead of breaking off.
    let mut fade = vec![before[0]];
    fade.extend(fixture.render());
    assert!(largest_step(&fade) < 0.01 && fade[100].abs() < 0.01);
    fixture.settle();
    assert_sides(level(&mut fixture), [0.0; 2]);
    // The audio thread has given the old one back. Only the history needs it.
    assert_eq!(old.strong_count(), 1);
    fixture.player.clear_history();
    assert_eq!(old.strong_count(), 0);
    fixture.run_to(4.0);
    assert_sides(level(&mut fixture), [centred(-0.25); 2]);

    // The same when it is taken out. Undoing brings it back.
    fixture.player.clear_sample(1);
    fixture.settle();
    assert_sides(level(&mut fixture), [0.0; 2]);
    assert_eq!(settings(&fixture).sample, None);
    assert_eq!(settings(&fixture).gain, 1.0);
    fixture.player.undo().unwrap();
    assert_eq!(settings(&fixture).sample.unwrap().path, second);
}

/// A track has room for one instrument, so the new one has to wait until the old one has faded out.
#[test]
fn an_instrument_can_take_the_place_of_another_one() {
    let folder = TestFolder::new("sampler-change");
    let file = stereo(&folder, "a.wav", [0.5; 2], RATE);
    let mut fixture = with_sampler(&[RATE], &file);
    fixture.play();
    for kind in [InstrumentKind::Synth, InstrumentKind::Sampler] {
        fixture.player.set_instrument(1, Some(kind)).unwrap();
        // Another instrument begins with nothing.
        assert!(settings(&fixture).is_default());
        if kind == InstrumentKind::Sampler {
            fixture.player.load_sample(1, &file).unwrap();
        }
        fixture.settle();
        assert_eq!(fixture.run().peak, 0.0, "{kind:?}");
        fixture.send(RtCommand::Seek(0));
        fixture.run();
        assert!(fixture.run().peak > 0.05, "{kind:?}");
        assert!(fixture.player.leaving.is_empty());
    }
}

#[test]
fn a_file_that_cannot_be_loaded_changes_nothing() {
    let folder = TestFolder::new("sampler-errors");
    let file = stereo(&folder, "a.wav", [0.5; 2], RATE);
    let mut fixture = with_sampler(&[RATE], &file);
    let before = fixture.player.arrangement().clone();
    fixture.player.set_unchanged();
    fs::write(folder.file("text.wav"), "no audio").unwrap();
    for name in ["text.wav", "missing.wav"] {
        let result = fixture.player.load_sample(1, &folder.file(name));
        assert!(matches!(result, Err(AudioError::WavDecodeError(_))));
    }
    // Tracks without a sampler, or that are gone, are no error, like for other settings.
    for track_id in [2, 99] {
        fixture.player.load_sample(track_id, &file).unwrap();
        fixture.player.clear_sample(track_id);
    }
    assert_eq!(*fixture.player.arrangement(), before);
    assert!(!fixture.player.project_status().dirty);
}

#[test]
fn the_sample_survives_another_device_and_undoing() {
    let folder = TestFolder::new("sampler-stays");
    let file = stereo(&folder, "a.wav", [0.5; 2], RATE);
    let mut fixture = with_sampler(&[RATE, 16_000], &file);
    let sample = audio(&fixture);
    fixture.switch().unwrap();
    fixture.play();
    assert_sides(level(&mut fixture), [centred(0.5); 2]);
    assert!(Arc::ptr_eq(&sample, &audio(&fixture)));
    // Even if the file is gone when the track comes back.
    fs::remove_file(&file).unwrap();
    fixture.edit(EditCommand::RemoveTrack { track_id: 1 });
    fixture.settle();
    fixture.player.undo().unwrap();
    fixture.settle();
    fixture.send(RtCommand::Seek(0));
    fixture.run();
    assert_sides(level(&mut fixture), [centred(0.5); 2]);
}

#[test]
fn samplers_are_saved_with_the_project() {
    let folder = TestFolder::new("sampler-project");
    let file = stereo(&folder, "song/samples/a.wav", [0.5, 0.25], 44_100);
    let mut fixture = with_sampler(&[RATE], &file);
    fixture.player.set_instrument(2, SAMPLER).unwrap();
    fixture.player.load_sample(2, &file).unwrap();
    for (param_id, value) in [(GAIN, 0.6), (ROOT_NOTE, 57.0), (RELEASE, 0.4)] {
        fixture
            .player
            .set_instrument_param(1, param_id, value)
            .unwrap();
    }
    let target = AutomationTarget::InstrumentParam {
        track_id: 1,
        param_id: GAIN,
    };
    fixture.edit(EditCommand::AddAutomationPoint {
        target,
        beat: 0.0,
        value: 0.8,
    });
    let before = settings(&fixture);
    let project = folder.file("song/song.rustudio");
    fixture
        .with_audio(|player| player.save_project(&project))
        .unwrap();
    let text = fs::read_to_string(&project).unwrap();
    assert!(text.contains("\"samples/a.wav\""), "{text}");

    // The folder is somewhere else by now.
    fs::rename(folder.file("song"), folder.file("moved")).unwrap();
    let mut fixture = player(&[RATE]);
    let project = folder.file("moved/song.rustudio");
    let warnings = fixture.with_audio(|player| player.open_project(&project));
    assert_eq!(warnings, Ok(vec![]));
    let after = settings(&fixture);
    assert_eq!(
        (after.gain, after.root_note, after.release),
        (before.gain, before.root_note, before.release)
    );
    let path = after.sample.unwrap().path;
    assert_eq!(path, folder.file("moved").join("samples").join("a.wav"));
    // Both tracks share the audio.
    let second = fixture.player.arrangement().tracks[1].sampler.clone();
    let second = second.sample.unwrap().audio.unwrap();
    assert!(Arc::ptr_eq(&audio(&fixture), &second));
    fixture.settle();
    fixture.play();
    fixture.run();
    // The automation wins.
    let expected = [0.5, 0.25].map(|side| centred(0.8 * side));
    assert_sides(level(&mut fixture), expected);
}

#[test]
fn a_missing_sample_is_silent_and_stays_in_the_project() {
    let folder = TestFolder::new("sampler-missing");
    let file = stereo(&folder, "a.wav", [0.5; 2], RATE);
    let mut fixture = with_sampler(&[RATE], &file);
    fixture
        .player
        .set_instrument_param(1, ROOT_NOTE, 50.0)
        .unwrap();
    let project = folder.file("song.rustudio");
    fixture
        .with_audio(|player| player.save_project(&project))
        .unwrap();
    fs::rename(&file, folder.file("b.wav")).unwrap();

    let mut fixture = player(&[RATE]);
    let warnings = fixture.with_audio(|player| player.open_project(&project));
    let warnings = warnings.unwrap();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].starts_with("The sampler on Track 1 is silent"));
    assert!(warnings[0].contains("a.wav"), "{warnings:?}");
    let track = &fixture.player.arrangement().tracks[0];
    assert_eq!(track.instrument, SAMPLER);
    assert!(track.sampler.sample.as_ref().unwrap().is_missing());
    assert_eq!(track.sampler.root_note, 50);
    fixture.settle();
    fixture.play();
    for _ in 0..10 {
        assert_eq!(fixture.run().peak, 0.0);
    }

    // Saving it like that keeps the path, so it works again once the file is back.
    fixture
        .with_audio(|player| player.save_project(&project))
        .unwrap();
    let saved = Project::load(&project).unwrap();
    let sample = saved.arrangement.tracks[0].sampler.sample.as_ref();
    assert_eq!(sample.unwrap().path, file);
    // Or another file takes its place.
    fixture
        .player
        .load_sample(1, &folder.file("b.wav"))
        .unwrap();
    fixture.settle();
    fixture.send(RtCommand::Seek(0));
    fixture.run();
    assert!(fixture.run().peak > 0.3);
}

#[test]
fn autosaved_copies_know_where_the_sample_is() {
    let folder = TestFolder::new("sampler-autosave");
    let file = stereo(&folder, "a.wav", [0.5; 2], RATE);
    let mut fixture = with_sampler(&[RATE], &file);
    fixture
        .player
        .set_recovery(Recovery::new(folder.file("recovery")));
    fixture.player.set_preferences(Preferences {
        autosave_seconds: 0,
        ..Preferences::default()
    });
    fixture.with_audio(Player::autosave_if_due).unwrap();
    let copy = folder.file("recovery").join("untitled.1.rustudio");
    let copy = Project::load(&copy).unwrap();
    let sample = copy.arrangement.tracks[0].sampler.sample.as_ref();
    assert_eq!(sample.unwrap().path, file);
}
