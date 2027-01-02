//! Recording audio from an input that does not exist, all the way to clips and back from a file.

use std::fs;
use std::path::Path;

use rustystudio_core::project::Project;
use rustystudio_core::recovery::Recovery;

use super::project_tests::TestFolder;
use super::*;

/// The samples of a beat at 8 kHz and 120 bpm.
const BEAT: usize = 4_000;

/// A player with a microphone and a folder for recordings, and without any latency.
pub(super) fn recording_player(folder: &TestFolder) -> (Fixture, RunningInput) {
    let (mut fixture, input) = player_with_inputs();
    let player = &mut fixture.player;
    player.set_recordings(folder.file("recordings"));
    player.select_input(Some("Microphone")).unwrap();
    set_latency(player, LatencyCompensation::Manual(0.0));
    (fixture, input)
}

fn set_latency(player: &mut Player, input_latency: LatencyCompensation) {
    player.set_preferences(Preferences {
        input_latency,
        ..Preferences::default()
    });
}

impl Fixture {
    pub(super) fn arm(&mut self, track_id: u64, source: InputSource) {
        self.player.set_input_source(track_id, source).unwrap();
        self.player.arm_track(track_id, true).unwrap();
    }

    /// Runs one callback for every 100 samples, which the input delivers right before it.
    pub(super) fn record(&mut self, input: &RunningInput, samples: &[f32]) {
        for block in samples.chunks(100) {
            input.deliver(block);
            self.run();
            self.player.update();
            self.player.update_recording().unwrap();
        }
    }

    pub(super) fn stop_recording(&mut self) -> Result<(), AudioError> {
        let engine = self.player.engine_mut();
        engine.send(RtCommand::StopRecord).unwrap();
        self.run();
        self.player.update_recording()
    }

    /// Track, start, length and offset of all clips with audio.
    fn audio_clips(&self) -> Vec<(u64, f64, f64, usize)> {
        let clips = self.player.arrangement().clips.iter();
        clips
            .map(|c| (c.track_id, c.start_beat, c.length_beats, c.offset_samples))
            .collect()
    }

    pub(super) fn only_file(&self) -> PathBuf {
        let clips = &self.player.arrangement().clips;
        assert!(clips.iter().all(|c| c.source_path == clips[0].source_path));
        clips[0].source_path.clone()
    }
}

/// A line that rises from 0 to nearly 1, so that every sample is a different one.
pub(super) fn ramp(samples: usize) -> Vec<f32> {
    (0..samples).map(|i| i as f32 / samples as f32).collect()
}

fn files(folder: &Path) -> usize {
    fs::read_dir(folder).map_or(0, Iterator::count)
}

#[test]
fn a_recording_becomes_a_clip_on_every_armed_track() {
    let folder = TestFolder::new("record");
    let (mut fixture, input) = recording_player(&folder);
    fixture.arm(1, InputSource::Audio);
    fixture.arm(3, InputSource::Audio);
    // Neither of these is armed for it.
    fixture.arm(2, InputSource::None);
    let source = InputSource::Audio;
    fixture.player.set_input_source(4, source).unwrap();
    // One of them cannot be heard, which does not matter.
    fixture.player.edit_track(3, |track| track.monitor = false);
    fixture.player.clear_history();
    fixture.settle();
    fixture.send(RtCommand::Seek(2 * BEAT as u64));

    fixture.player.start_recording().unwrap();
    let samples = ramp(2_000);
    fixture.record(&input, &samples);
    let now = fixture.run();
    assert!(now.recording && now.playing && fixture.player.is_recording());
    // Including the one just now, for which the input has sent nothing.
    assert_eq!(now.recorded_samples, 2_100);
    assert!(fixture.player.arrangement().clips.is_empty());
    fixture.stop_recording().unwrap();
    assert!(!fixture.player.is_recording());
    // Playback goes on.
    assert!(fixture.run().playing);

    let length = 2_100.0 / BEAT as f64;
    assert_eq!(
        fixture.audio_clips(),
        [(1, 2.0, length, 0), (3, 2.0, length, 0)]
    );
    let path = fixture.only_file();
    assert!(path.is_absolute());
    assert_eq!(path.parent(), Some(&*folder.file("recordings")));
    let expected = [samples.clone(), vec![0.0; 100]].concat();
    let wav = load_wav(&path).unwrap();
    assert_eq!((wav.samples, wav.sample_rate), (expected, 8_000));
    let clip = &fixture.player.arrangement().clips[0];
    assert_eq!((clip.source_samples, clip.sample_rate), (2_100, 8_000));
    assert_eq!(clip.peak.len(), 2_100_usize.div_ceil(256));
    assert!(clip.peak[3].1 > 0.4);
    assert_eq!(clip.name(), path.file_name().unwrap().to_str().unwrap());

    // It plays what was recorded, at the same place.
    fixture.player.arm_track(3, false).unwrap();
    fixture.settle();
    fixture.player.edit_track(3, |track| track.mute = true);
    fixture.settle();
    fixture.send(RtCommand::Seek(2 * BEAT as u64 + 500));
    let sound = fixture.render();
    assert_near(sound[50], centred(samples[650]));

    // One step for both clips. The file is still needed.
    assert_eq!(fixture.player.history(), (true, false));
    fixture.player.undo().unwrap();
    assert!(fixture.audio_clips().is_empty());
    assert_eq!(fixture.player.history(), (false, true));
    fixture.settle();
    assert!(path.is_file());
    fixture.player.redo().unwrap();
    assert_eq!(fixture.audio_clips().len(), 2);
    fixture.settle();
    fixture.send(RtCommand::Seek(2 * BEAT as u64 + 500));
    assert_near(fixture.render()[50], centred(samples[650]));
}

#[test]
fn the_latency_is_left_out_at_the_beginning() {
    let folder = TestFolder::new("record-latency");
    let (mut fixture, input) = recording_player(&folder);
    fixture.arm(1, InputSource::Audio);
    let samples = ramp(2_000);
    for (setting, expected) in [
        (LatencyCompensation::Manual(100.0), 800),
        // One buffer of each device.
        (LatencyCompensation::Auto, 200),
        (LatencyCompensation::Manual(0.0), 0),
    ] {
        set_latency(&mut fixture.player, setting);
        fixture.settle();
        fixture.player.start_recording().unwrap();
        // This is for the next one.
        let later = LatencyCompensation::Manual(50.0);
        set_latency(&mut fixture.player, later);
        fixture.record(&input, &samples);
        fixture.stop_recording().unwrap();
        let clip = &fixture.player.arrangement().clips[0];
        let wav = load_wav(&clip.source_path).unwrap();
        assert_eq!(wav.samples, samples[expected..], "{setting:?}");
        assert_eq!(clip.length_beats, wav.samples.len() as f64 / BEAT as f64);
        // It is where the recording has begun, not later.
        assert_eq!((clip.start_beat, clip.offset_samples), (0.0, 0));
        fixture.player.undo().unwrap();
        fixture.send(RtCommand::Stop);
    }
}

#[test]
fn nothing_is_left_of_a_recording_that_is_too_short() {
    let folder = TestFolder::new("record-short");
    let (mut fixture, input) = recording_player(&folder);
    fixture.arm(1, InputSource::Audio);
    fixture.arm(2, InputSource::Midi);
    fixture.player.clear_history();
    set_latency(&mut fixture.player, LatencyCompensation::Manual(100.0));
    fixture.settle();
    fixture.player.start_recording().unwrap();
    fixture.record(&input, &ramp(800));
    let error = fixture.stop_recording().unwrap_err();
    assert!(error.to_string().contains("100 ms"), "{error}");
    assert!(fixture.audio_clips().is_empty());
    assert_eq!(fixture.player.history(), (false, false));
    assert_eq!(files(&folder.file("recordings")), 0);

    // That is no reason to lose the notes.
    fixture.player.start_recording().unwrap();
    fixture.inject(&[on(60, 100)]);
    fixture.record(&input, &ramp(400));
    fixture.stop_recording().unwrap_err();
    assert_eq!(fixture.recorded().2.len(), 1);
    // The next one works.
    set_latency(&mut fixture.player, LatencyCompensation::Manual(0.0));
    fixture.player.start_recording().unwrap();
    fixture.record(&input, &ramp(800));
    fixture.stop_recording().unwrap();
    assert_eq!(fixture.audio_clips().len(), 1);
}

#[test]
fn audio_and_midi_are_recorded_in_one_step() {
    let folder = TestFolder::new("record-both");
    let (mut fixture, input) = recording_player(&folder);
    fixture.add_synth(2, true);
    fixture.arm(1, InputSource::Audio);
    fixture.player.clear_history();
    fixture.settle();
    fixture.send(RtCommand::Seek(BEAT as u64));
    fixture.player.start_recording().unwrap();
    fixture.record(&input, &ramp(1_000));
    fixture.inject(&[on(60, 90)]);
    fixture.record(&input, &ramp(1_000));
    fixture.inject(&[off(60)]);
    fixture.record(&input, &ramp(2_000));
    fixture.stop_recording().unwrap();

    assert_eq!(fixture.audio_clips(), [(1, 1.0, 1.0, 0)]);
    let notes = vec![(60, 90, 0.25, 0.25)];
    assert_eq!(fixture.recorded(), (1.0, 1.0, notes));
    assert_eq!(fixture.player.arrangement().midi_clips[0].track_id, 2);
    let before = fixture.player.arrangement().clone();
    assert_eq!(fixture.player.history(), (true, false));
    fixture.player.undo().unwrap();
    let arrangement = fixture.player.arrangement();
    assert_eq!(arrangement.all_clips().count(), 0);
    assert_eq!(fixture.player.history(), (false, true));
    fixture.player.redo().unwrap();
    let after = fixture.player.arrangement();
    assert_eq!(
        (&after.clips, &after.midi_clips),
        (&before.clips, &before.midi_clips)
    );
}

/// What is armed when the recording begins is what counts.
#[test]
fn the_tracks_for_audio_are_chosen_at_the_beginning() {
    let folder = TestFolder::new("record-armed");
    let (mut fixture, input) = recording_player(&folder);
    fixture.arm(1, InputSource::Audio);
    fixture.arm(2, InputSource::Audio);
    fixture.settle();
    fixture.player.start_recording().unwrap();
    // Neither is another recording.
    fixture.record(&input, &ramp(100));
    fixture.player.start_recording().unwrap();
    fixture.player.arm_track(1, false).unwrap();
    fixture.arm(3, InputSource::Audio);
    fixture.record(&input, &ramp(300));
    fixture.edit(EditCommand::RemoveTrack { track_id: 2 });
    fixture.record(&input, &ramp(100));
    fixture.stop_recording().unwrap();
    assert_eq!(fixture.audio_clips(), [(1, 0.0, 0.125, 0)]);
    assert_eq!(files(&folder.file("recordings")), 1);

    // Without any of them, there is still the file.
    fixture.player.arm_track(1, true).unwrap();
    fixture.player.arm_track(3, false).unwrap();
    fixture.settle();
    fixture.player.start_recording().unwrap();
    fixture.record(&input, &ramp(300));
    fixture.edit(EditCommand::RemoveTrack { track_id: 1 });
    let error = fixture.stop_recording().unwrap_err();
    assert!(error.to_string().contains(".wav"), "{error}");
    assert_eq!(files(&folder.file("recordings")), 2);
}

#[test]
fn whatever_moves_the_playhead_ends_the_recording() {
    let folder = TestFolder::new("record-end");
    let (mut fixture, input) = recording_player(&folder);
    fixture.arm(1, InputSource::Audio);
    fixture.settle();
    for command in [
        RtCommand::Stop,
        RtCommand::Pause,
        RtCommand::Seek(20_000),
        RtCommand::StopRecord,
    ] {
        fixture.send(RtCommand::Stop);
        fixture.player.start_recording().unwrap();
        fixture.record(&input, &ramp(400));
        fixture.send(command);
        assert_eq!(fixture.audio_clips(), [(1, 0.0, 0.1, 0)], "{command:?}");
        fixture.player.undo().unwrap();
    }

    // The clip is as long as the sound, whatever the tempo is now.
    fixture.send(RtCommand::Stop);
    fixture.send(RtCommand::Seek(BEAT as u64));
    fixture.player.start_recording().unwrap();
    fixture.record(&input, &ramp(400));
    fixture.edit(EditCommand::SetBpm { bpm: 60.0 });
    fixture.run();
    fixture.player.update_recording().unwrap();
    assert_eq!(fixture.audio_clips(), [(1, 1.0, 0.05, 0)]);
    fixture.player.undo().unwrap();

    // The loop is ignored.
    fixture.send(RtCommand::SetLoop(true));
    fixture.edit(EditCommand::SetLoopRange {
        start: 0.0,
        end: 0.25,
    });
    fixture.send(RtCommand::Stop);
    fixture.settle();
    fixture.player.start_recording().unwrap();
    fixture.record(&input, &ramp(4_000));
    assert_eq!(fixture.player.engine().position(), 4_000);
    fixture.stop_recording().unwrap();
    assert_eq!(fixture.audio_clips().len(), 1);
}

/// Another output may have another sample rate, and the file has only one.
#[test]
fn another_output_ends_the_recording() {
    let folder = TestFolder::new("record-output");
    let (mut fixture, input) = recording_player(&folder);
    fixture.arm(1, InputSource::Audio);
    fixture.settle();
    fixture.player.start_recording().unwrap();
    fixture.record(&input, &ramp(400));
    fixture.player.set_output(Some("Headphones")).unwrap();
    assert!(fixture.player.take_problem().is_none());
    assert_eq!(fixture.audio_clips(), [(1, 0.0, 0.1, 0)]);
    let now = fixture.run();
    assert!(now.playing && !now.recording);

    // Another input goes on in the same file. The buffer in between is silent.
    fixture.send(RtCommand::Stop);
    fixture.player.undo().unwrap();
    fixture.settle();
    fixture.player.start_recording().unwrap();
    fixture.record(&input, &[0.5; 100]);
    fixture.player.select_input(None).unwrap();
    fixture.run();
    fixture.player.select_input(Some("Line")).unwrap();
    fixture.record(&input, &[0.25; 100]);
    fixture.stop_recording().unwrap();
    let samples = load_wav(&fixture.only_file()).unwrap().samples;
    assert_eq!(samples, [[0.5; 100], [0.0; 100], [0.25; 100]].concat());
}

#[test]
fn what_is_missing_for_audio_does_not_stop_midi() {
    let folder = TestFolder::new("record-missing");
    let (mut fixture, input) = recording_player(&folder);
    fixture.arm(1, InputSource::Audio);
    fixture.player.select_input(None).unwrap();
    let start = |fixture: &mut Fixture| fixture.player.start_recording();
    assert_eq!(start(&mut fixture), Err(AudioError::InputNotFound));
    assert!(!fixture.run().playing);
    // The window has said so already, and MIDI is recorded.
    fixture.arm(2, InputSource::Midi);
    assert_eq!(start(&mut fixture), Ok(()));
    assert!(fixture.run().recording);
    fixture.stop_recording().unwrap();
    fixture.send(RtCommand::Stop);

    // A folder that cannot be created is news.
    fixture.player.select_input(Some("Microphone")).unwrap();
    fs::write(folder.file("file"), "").unwrap();
    fixture.player.set_recordings(folder.file("file"));
    let error = start(&mut fixture).unwrap_err();
    assert!(error.to_string().contains("could not record to"), "{error}");
    assert!(fixture.run().recording);
    fixture.inject(&[on(60, 100)]);
    fixture.record(&input, &ramp(400));
    fixture.stop_recording().unwrap();
    assert!(fixture.audio_clips().is_empty());
    assert_eq!(fixture.recorded().2.len(), 1);
    fixture.send(RtCommand::Stop);
    fixture.player.arm_track(2, false).unwrap();
    assert!(start(&mut fixture).is_err());
    assert!(!fixture.run().playing);

    // Neither is there an audio thread that could record.
    fixture.player.set_recordings(folder.file("recordings"));
    fixture.player.engine_mut().stop().unwrap();
    assert!(start(&mut fixture).is_err());
    assert!(!fixture.player.is_recording());
    assert_eq!(files(&folder.file("recordings")), 0);
}

/// Next to the project once there is one, and nothing is ever moved or copied.
#[test]
fn recordings_are_saved_with_the_project() {
    let folder = TestFolder::new("record-project");
    let (mut fixture, input) = recording_player(&folder);
    fixture.arm(1, InputSource::Audio);
    fixture.settle();
    let record = |fixture: &mut Fixture| {
        fixture.player.start_recording().unwrap();
        fixture.record(&input, &ramp(400));
        fixture.stop_recording().unwrap();
        fixture.send(RtCommand::Stop);
        fixture.settle();
        let clips = &fixture.player.arrangement().clips;
        clips.last().unwrap().source_path.clone()
    };
    let untitled = record(&mut fixture);
    assert_eq!(untitled.parent(), Some(&*folder.file("recordings")));
    assert!(fixture.player.project_status().dirty);

    fs::create_dir_all(folder.file("song")).unwrap();
    let path = folder.file("song").join("song.rustudio");
    fixture.player.save_project(&path).unwrap();
    let saved = record(&mut fixture);
    let recordings = folder.file("song").join("Recordings");
    assert_eq!(saved.parent(), Some(&*recordings));
    fixture.player.save_project(&path).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    let name = saved.file_name().unwrap().to_str().unwrap();
    assert!(text.contains(&format!("\"Recordings/{name}\"")), "{text}");
    let project = Project::load(&path).unwrap();
    let paths = project.arrangement.clips.iter();
    let paths: Vec<&PathBuf> = paths.map(|clip| &clip.source_path).collect();
    assert_eq!(paths, [&untitled, &saved]);

    // The folder of the project can move, and then the file is where it is now.
    fs::rename(folder.file("song"), folder.file("moved")).unwrap();
    let path = folder.file("moved").join("song.rustudio");
    let before = fixture.player.arrangement().clone();
    assert_eq!(fixture.player.open_project(&path), Ok(Vec::new()));
    let clips = &fixture.player.arrangement().clips;
    assert_eq!(clips.len(), 2);
    for (clip, before) in clips.iter().zip(&before.clips) {
        assert!(!clip.missing);
        assert_eq!(clip.peak, before.peak);
        assert_eq!(clip.length_beats, before.length_beats);
    }

    // A device with another sample rate, and a file that is gone.
    fixture.player.new_project();
    fixture.player.select_input(None).unwrap();
    fixture.player.set_output(Some("Interface")).unwrap();
    let warnings = fixture.player.open_project(&path).unwrap();
    assert_eq!(warnings.len(), 2);
    assert!(warnings[0].contains("8000 Hz"), "{warnings:?}");
    fixture.player.new_project();
    fixture.player.set_output(None).unwrap();
    fs::remove_file(&untitled).unwrap();
    let warnings = fixture.player.open_project(&path).unwrap();
    assert_eq!(warnings.len(), 1);
    let clips = fixture.player.arrangement().clips.iter();
    let missing: Vec<bool> = clips.map(|clip| clip.missing).collect();
    assert_eq!(missing, [true, false]);
}

#[test]
fn nothing_is_autosaved_while_recording() {
    let folder = TestFolder::new("record-autosave");
    let (mut fixture, input) = recording_player(&folder);
    let recovery = || Recovery::new(folder.file("recovery"));
    fixture.player.set_recovery(recovery());
    fixture.player.set_preferences(Preferences {
        autosave_seconds: 0,
        input_latency: LatencyCompensation::Manual(0.0),
        ..Preferences::default()
    });
    fixture.arm(1, InputSource::Audio);
    fixture.settle();
    fixture.player.start_recording().unwrap();
    fixture.record(&input, &ramp(400));
    fixture.player.autosave_if_due().unwrap();
    assert!(recovery().scan().unwrap().is_empty());
    fixture.stop_recording().unwrap();
    fixture.player.autosave_if_due().unwrap();
    assert_eq!(recovery().scan().unwrap().len(), 1);
    // The copy finds the recording.
    let found = recovery().scan().unwrap().remove(0);
    let warnings = fixture.player.recover_project(&found.entry).unwrap();
    assert_eq!(warnings, Vec::<String>::new());
    assert_eq!(fixture.audio_clips().len(), 1);
}

/// Whoever opens another project while recording gets no clip there, but can record again.
#[test]
fn a_recording_does_not_outlive_its_project() {
    let folder = TestFolder::new("record-new");
    let (mut fixture, input) = recording_player(&folder);
    for round in 1..=2 {
        fixture.arm(1, InputSource::Audio);
        fixture.settle();
        fixture.player.start_recording().unwrap();
        fixture.record(&input, &ramp(400));
        fixture.with_audio(Player::new_project);
        assert!(!fixture.player.is_recording());
        assert!(fixture.audio_clips().is_empty());
        // Nothing that was recorded is ever deleted.
        assert_eq!(files(&folder.file("recordings")), round);
    }
    // The end of the program completes the file as well.
    fixture.arm(1, InputSource::Audio);
    fixture.settle();
    fixture.player.start_recording().unwrap();
    fixture.record(&input, &ramp(400));
    drop(fixture);
    let recordings = fs::read_dir(folder.file("recordings")).unwrap();
    let lengths = recordings.map(|file| load_wav(&file.unwrap().path()).unwrap().samples.len());
    assert!(lengths.filter(|length| *length == 400).count() >= 1);
}
