//! Saving, opening and autosaving projects with a device that does not exist.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use rustystudio_core::automation::{AutomationLane, AutomationPoint};
use rustystudio_core::message::{Preferences, ProjectStatus};
use rustystudio_core::plugin::test_plugin::SAVING_TIME;
use rustystudio_core::plugin::{PluginError, PluginFormat};
use rustystudio_core::project::{Project, StateMethod};
use rustystudio_core::recovery::Recovery;

use super::*;

const RATE: u32 = 8_000;

/// A new empty folder that is deleted in the end.
pub(super) struct TestFolder(PathBuf);

impl TestFolder {
    pub fn new(name: &str) -> Self {
        let name = format!("rustystudio-io-{}-{name}", std::process::id());
        let path = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// Writes a second of a rising line.
    pub fn wav(&self, name: &str, sample_rate: u32) -> PathBuf {
        let path = self.file(name);
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for frame in 0..sample_rate {
            writer
                .write_sample(frame as f32 / sample_rate as f32)
                .unwrap();
        }
        writer.finalize().unwrap();
        path
    }

    fn recovery(&self) -> Recovery {
        Recovery::new(self.file("recovery"))
    }
}

impl Drop for TestFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A player that can load the test plugins by their IDs, and nothing else.
pub(super) fn player_with_plugins(rates: &'static [u32]) -> Fixture {
    let mut fixture = player(rates);
    fixture.player.load_plugin = Box::new(|descriptor, sample_rate, max_block_size| {
        if descriptor.path == Path::new("gone") {
            return Err(PluginError::LoadFailed("no such file".into()));
        }
        match (descriptor.format, &*descriptor.id) {
            (PluginFormat::Clap, "rustystudio.test.gain2") => {
                Ok(test_plugin::slot::<2>(sample_rate, max_block_size))
            }
            (PluginFormat::Clap, "rustystudio.test.gain1") => {
                Ok(test_plugin::slot::<1>(sample_rate, max_block_size))
            }
            (PluginFormat::Clap, "rustystudio.test.instrument") => {
                Ok(test_plugin::instrument_slot(sample_rate, max_block_size))
            }
            #[cfg(windows)]
            (PluginFormat::Vst3, id) if id == vst3_test_plugin::instrument_descriptor().id => Ok(
                vst3_test_plugin::instrument_slot(sample_rate, max_block_size),
            ),
            #[cfg(windows)]
            (PluginFormat::Vst3, id) if id == vst3_test_plugin::descriptor().id => {
                Ok(vst3_test_plugin::slot(sample_rate, max_block_size))
            }
            _ => Err(PluginError::LoadFailed("unknown".into())),
        }
    });
    fixture.player.set_unchanged();
    fixture
}

fn point(beat: f64, value: f64) -> AutomationPoint {
    AutomationPoint { beat, value }
}

fn lane(target: AutomationTarget, points: &[AutomationPoint]) -> EditCommand {
    EditCommand::PutAutomationLane {
        lane: AutomationLane {
            points: points.to_vec(),
            ..AutomationLane::new(target)
        },
    }
}

/// Audio with a plugin on the first track, notes on the second, and a bus with a plugin that
/// cannot save its state. Every plugin has a gain that is not the default.
fn fill(fixture: &mut Fixture, audio: &Path) -> u64 {
    let player = &mut fixture.player;
    player.import_clip(1, audio, 0.0).unwrap();
    player
        .load_plugin(OnTrack(1), &test_plugin::descriptor::<2>())
        .unwrap();
    player.set_plugin_param(OnTrack(1), GAIN_ID, 0.75).unwrap();
    player.edit_track(1, |track| {
        track.set_gain(0.5);
        track.set_pan(-0.5);
    });
    player.set_track_height(1, Some(123.0));

    player
        .set_instrument(2, Some(InstrumentKind::Synth))
        .unwrap();
    for (param_id, value) in [(WAVEFORM, 1.0), (CUTOFF, 900.0), (RESONANCE, 0.4)] {
        player.set_instrument_param(2, param_id, value).unwrap();
    }
    player.edit_track(2, |track| track.armed = true);
    let add = EditCommand::AddMidiClip {
        track_id: 2,
        start_beat: 0.0,
        length_beats: 2.0,
        name: "Melody".into(),
    };
    player.edit(&add).unwrap();
    let clip_id = player.arrangement().midi_clips[0].id;
    for (pitch, start_beat) in [(60, 0.0), (64, 0.5)] {
        let note = MidiNote {
            pitch,
            velocity: 100,
            start_beat,
            length_beats: 1.0,
            channel: 0,
        };
        player
            .edit(&EditCommand::AddNote { clip_id, note })
            .unwrap();
    }

    let bus_id = player.add_bus("Hall").unwrap();
    player.add_send(1, bus_id).unwrap();
    player.set_send(1, bus_id, -6.0, true);
    player
        .load_plugin(OnBus(bus_id), &test_plugin::descriptor::<1>())
        .unwrap();
    player
        .set_plugin_param(OnBus(bus_id), GAIN_ID, 0.25)
        .unwrap();
    player
        .edit(&lane(
            AutomationTarget::TrackGain(2),
            &[point(0.0, -12.0), point(1.0, 0.0)],
        ))
        .unwrap();
    player
        .edit(&lane(
            AutomationTarget::param(OnTrack(1), GAIN_ID),
            &[point(0.5, 1.5), point(1.0, 0.1)],
        ))
        .unwrap();
    let cutoff = AutomationTarget::InstrumentParam {
        track_id: 2,
        param_id: CUTOFF,
    };
    player
        .edit(&lane(cutoff, &[point(0.0, 300.0), point(1.0, 3_000.0)]))
        .unwrap();
    player
        .edit(&EditCommand::SetLoopRange {
            start: 0.0,
            end: 1.5,
        })
        .unwrap();
    player.edit_master(|master| master.set_gain(0.9));
    fixture.settle();
    bus_id
}

/// Without what differs between two times that the same project is opened.
fn comparable(arrangement: &Arrangement) -> Arrangement {
    let mut arrangement = arrangement.clone();
    for clip in &mut arrangement.clips {
        clip.source_id = 0;
    }
    arrangement
}

fn gain_of(fixture: &mut Fixture, strip: StripId) -> f64 {
    fixture.player.plugin_status(strip).unwrap().params[0].current
}

/// What is heard in the first 40 callbacks from the start on.
fn listen(fixture: &mut Fixture) -> Vec<[Vec<f32>; 2]> {
    let engine = fixture.player.engine_mut();
    engine.send(RtCommand::Stop).unwrap();
    // Fades out, and the plugins catch up.
    fixture.settle();
    fixture.play();
    (0..40).map(|_| fixture.render_sides()).collect()
}

#[test]
fn a_project_comes_back_exactly_as_it_was() {
    let folder = TestFolder::new("round-trip");
    let audio = folder.wav("line.wav", RATE);
    let mut old = player_with_plugins(&[RATE]);
    let bus_id = fill(&mut old, &audio);
    #[cfg(windows)]
    {
        let descriptor = vst3_test_plugin::descriptor();
        old.player.load_plugin(OnTrack(3), &descriptor).unwrap();
        old.player
            .set_plugin_param(OnTrack(3), vst3_test_plugin::GAIN_ID, 0.5)
            .unwrap();
        old.settle();
    }
    let path = folder.file("song.rustudio");
    old.with_audio(|player| player.save_project(&path)).unwrap();

    let saved = Project::load(&path).unwrap();
    let method = |strip| saved.plugin_state(strip).unwrap().state_method;
    // The plugin refuses to save while it is processing, so this shows that it was not.
    assert_eq!(method(OnTrack(1)), StateMethod::NativeState);
    assert_eq!(saved.plugin_state(OnTrack(1)).unwrap().state, "AABAPw==");
    #[cfg(windows)]
    assert_eq!(method(OnTrack(3)), StateMethod::NativeState);
    assert_eq!(method(OnBus(bus_id)), StateMethod::ParameterSnapshot);
    let bus = saved.plugin_state(OnBus(bus_id)).unwrap();
    assert_eq!((&*bus.state, &*bus.params), ("", &[(GAIN_ID, 0.25)][..]));

    let mut new = player_with_plugins(&[RATE]);
    let warnings = new.with_audio(|player| player.open_project(&path)).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    let (before, after) = (old.player.arrangement(), new.player.arrangement());
    assert_eq!(comparable(before), comparable(after));
    assert!(!after.clips[0].peak.is_empty() && !after.clips[0].missing);
    assert_eq!(gain_of(&mut new, OnTrack(1)), 0.75);
    assert_eq!(gain_of(&mut new, OnBus(bus_id)), 0.25);
    #[cfg(windows)]
    assert_eq!(gain_of(&mut new, OnTrack(3)), 0.5);

    // And it sounds the same.
    let heard = listen(&mut old);
    let is_loud = |sides: &[Vec<f32>; 2]| sides[0].iter().any(|sample| sample.abs() > 0.1);
    assert!(heard.iter().any(is_loud));
    assert!(listen(&mut new) == heard);
}

#[test]
fn what_is_missing_does_not_stop_the_rest() {
    let folder = TestFolder::new("missing");
    let audio = folder.wav("line.wav", RATE);
    let other = folder.wav("other.wav", RATE);
    let mut old = player_with_plugins(&[RATE]);
    let bus_id = fill(&mut old, &audio);
    old.player.import_clip(4, &other, 3.0).unwrap();
    old.settle();
    let path = folder.file("song.rustudio");
    old.with_audio(|player| player.save_project(&path)).unwrap();
    fs::remove_file(&audio).unwrap();
    let mut project = Project::load(&path).unwrap();
    project.midi_input = Some("A keyboard that nobody has".into());
    project.arrangement.tracks[0].effects[0].plugin.path = "gone".into();
    project.save(&path).unwrap();

    let mut new = player_with_plugins(&[RATE]);
    let warnings = new.with_audio(|player| player.open_project(&path)).unwrap();
    assert_eq!(warnings.len(), 3, "{warnings:?}");
    for (warning, about) in warnings.iter().zip(["line.wav", "Track 1", "nobody"]) {
        assert!(warning.contains(about), "{warning}");
    }
    let arrangement = new.player.arrangement();
    assert!(arrangement.clips[0].missing && !arrangement.clips[1].missing);
    assert_eq!(arrangement.tracks[0].effects, []);
    // Without the plugin, nothing is left of its automation.
    let targets: Vec<_> = arrangement
        .automation
        .iter()
        .map(|lane| lane.target)
        .collect();
    let cutoff = AutomationTarget::InstrumentParam {
        track_id: 2,
        param_id: CUTOFF,
    };
    assert_eq!(targets, [AutomationTarget::TrackGain(2), cutoff]);
    // The rest is as before.
    let before = old.player.arrangement();
    assert_eq!(arrangement.midi_clips, before.midi_clips);
    assert_eq!(arrangement.buses, before.buses);
    assert_eq!(arrangement.tracks[1..], before.tracks[1..]);
    assert_eq!(gain_of(&mut new, OnBus(bus_id)), 0.25);
    assert_eq!(new.player.midi_inputs().1, None);

    // It plays, and only the clip is silent.
    new.play();
    new.run();
    let now = new.run();
    assert_eq!(now.levels.get(0), [0.0; 2]);
    assert!(now.levels.get(1)[0] > 0.0);
    // Saving it again does not make it forget the file.
    new.with_audio(|player| player.save_project(&path)).unwrap();
    assert_eq!(
        Project::load(&path).unwrap().arrangement.clips[0].source_path,
        audio
    );
}

#[test]
fn a_plugin_with_another_name_is_still_loaded() {
    let folder = TestFolder::new("renamed");
    let path = folder.file("song.rustudio");
    let mut arrangement = Arrangement::default();
    arrangement.add_track(1);
    let descriptor = PluginDescriptor {
        name: "Old Gain".into(),
        ..test_plugin::descriptor::<2>()
    };
    arrangement.add_effect(OnTrack(1), descriptor).unwrap();
    Project::new(arrangement).save(&path).unwrap();
    let mut fixture = player_with_plugins(&[RATE]);
    let warnings = fixture
        .with_audio(|player| player.open_project(&path))
        .unwrap();
    // The other one is about the state, which is not there at all.
    assert_eq!(warnings.len(), 2);
    assert!(warnings[0].contains("Old Gain") && warnings[0].contains("Test Gain"));
    let effect = &fixture.player.arrangement().tracks[0].effects[0];
    assert_eq!(effect.plugin.name, "Test Gain");
}

#[test]
fn clips_with_another_sample_rate_are_silent() {
    let folder = TestFolder::new("rate");
    let audio = folder.wav("line.wav", RATE);
    let path = folder.file("song.rustudio");
    let mut old = player_with_plugins(&[RATE]);
    old.player.import_clip(1, &audio, 0.0).unwrap();
    old.player.save_project(&path).unwrap();

    let mut new = player_with_plugins(&[16_000, RATE]);
    let warnings = new.with_audio(|player| player.open_project(&path)).unwrap();
    assert!(warnings[0].contains("8000 Hz") && warnings[0].contains("16000 Hz"));
    assert!(new.player.arrangement().clips[0].missing);
    new.play();
    new.run();
    assert_eq!(new.run().levels.get(0), [0.0; 2]);
    // The way out that the warning mentions. The clip does not keep the device from changing.
    new.switch().unwrap();
    let warnings = new.with_audio(|player| player.open_project(&path)).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(!new.player.arrangement().clips[0].missing);
}

#[test]
fn a_file_that_cannot_be_opened_changes_nothing() {
    let folder = TestFolder::new("refused");
    let path = folder.file("song.rustudio");
    fs::write(&path, "(format_version: 7)").unwrap();
    let mut fixture = player_with_plugins(&[RATE]);
    fixture.add_clip(1, 0.5, RATE);
    fixture.play();
    fixture.settle();
    let before = fixture.player.arrangement().clone();
    for path in [path, folder.file("none.rustudio")] {
        let error = fixture.player.open_project(&path).unwrap_err();
        assert!(matches!(error, AudioError::ProjectError(_)));
    }
    assert_eq!(*fixture.player.arrangement(), before);
    assert!(fixture.player.project_status().dirty);
    assert_eq!(fixture.player.project_status().path, None);
    assert!(fixture.player.history().0);
    assert!(fixture.run().playing);

    // Neither does a file that cannot be written.
    let missing = folder.file("missing").join("song.rustudio");
    assert!(fixture.player.save_project(&missing).is_err());
    assert!(fixture.player.project_status().dirty);
    assert_eq!(fixture.player.project_status().path, None);
}

#[test]
fn a_new_project_leaves_nothing_behind() {
    let folder = TestFolder::new("new");
    let audio = folder.wav("line.wav", RATE);
    let mut fixture = player_with_plugins(&[RATE]);
    fill(&mut fixture, &audio);
    // One plugin that only the history still knows.
    let descriptor = test_plugin::descriptor::<2>();
    fixture.player.load_plugin(OnTrack(4), &descriptor).unwrap();
    fixture.settle();
    fixture.edit(EditCommand::RemoveTrack { track_id: 4 });
    assert_eq!(fixture.player.parked.len(), 1);
    fixture.play();
    fixture.settle();

    let snap = rustystudio_core::arrangement::Snap {
        enabled: false,
        ..Default::default()
    };
    fixture.player.set_preferences(Preferences {
        snap,
        ..Preferences::default()
    });
    fixture.with_audio(Player::new_project);
    let player = &mut fixture.player;
    assert_eq!(*player.arrangement(), {
        let mut arrangement = Arrangement {
            snap,
            ..Arrangement::default()
        };
        (1..=4).for_each(|id| arrangement.add_track(id));
        arrangement.master.limiter = true;
        arrangement
    });
    assert!(player.plugins.is_empty() && player.parked.is_empty() && player.closing.is_empty());
    assert!(player.samples.is_empty());
    assert_eq!(player.history(), (false, false));
    assert_eq!(*player.project_status(), ProjectStatus::default());
    let now = fixture.run();
    assert!(!now.playing);
    assert_eq!((now.position, now.track_count, now.bus_count), (0, 4, 0));
    // And it is ready for what comes next.
    fixture.add_clip(1, 0.5, RATE);
    fixture.play();
    fixture.settle();
    assert_near(fixture.run().levels.get(0)[0], centred(0.5));
}

#[test]
fn a_recording_does_not_get_into_the_next_project() {
    let folder = TestFolder::new("recording");
    let path = folder.file("song.rustudio");
    let mut fixture = player_with_plugins(&[RATE]);
    // The next project has an armed track as well, with the same ID.
    let midi = InputSource::Midi;
    fixture.player.set_input_source(1, midi).unwrap();
    fixture.player.arm_track(1, true).unwrap();
    fixture.player.save_project(&path).unwrap();
    fixture.player.start_recording().unwrap();
    fixture.run();
    let note = MidiEvent::note_on(0, 60, 100);
    fixture.player.midi.inject(&[note]);
    fixture.run();
    fixture
        .with_audio(|player| player.open_project(&path))
        .unwrap();
    fixture.settle();
    fixture.player.update_recording().unwrap();
    assert!(fixture.player.arrangement().midi_clips.is_empty());
    assert!(!fixture.run().recording && !fixture.player.project_status().dirty);
}

/// Loads a project after another one, whose tracks and clips have the same IDs.
#[test]
fn ids_go_on_after_those_of_the_project() {
    let folder = TestFolder::new("ids");
    let audio = folder.wav("line.wav", RATE);
    let path = folder.file("song.rustudio");
    let mut fixture = player_with_plugins(&[RATE]);
    let bus_id = fill(&mut fixture, &audio);
    fixture.player.add_track().unwrap();
    fixture
        .with_audio(|player| player.save_project(&path))
        .unwrap();
    fixture.with_audio(Player::new_project);
    fixture
        .with_audio(|player| player.open_project(&path))
        .unwrap();
    fixture.player.add_track().unwrap();
    assert_eq!(fixture.player.add_bus("").unwrap(), bus_id + 1);
    let clip_id = fixture.player.import_clip(1, &audio, 5.0).unwrap();
    let arrangement = fixture.player.arrangement();
    assert_eq!(arrangement.tracks.last().unwrap().id, 6);
    assert_eq!(clip_id, 3);
    // Old and new clips play different copies of the audio, but both play.
    let sources: BTreeSet<u64> = arrangement.clips.iter().map(|c| c.source_id).collect();
    assert_eq!(sources.len(), 2);
    assert!(
        sources
            .iter()
            .all(|id| fixture.player.samples.contains_key(id))
    );
}

#[test]
fn everything_that_would_be_lost_counts_as_a_change() {
    let folder = TestFolder::new("dirty");
    let audio = folder.wav("line.wav", RATE);
    let path = folder.file("song.rustudio");
    let mut fixture = player_with_plugins(&[RATE]);
    let bus_id = fill(&mut fixture, &audio);
    let clip_id = fixture.player.arrangement().midi_clips[0].id;
    assert!(fixture.player.project_status().dirty);

    type Change = Box<dyn Fn(&mut Player)>;
    let edit =
        |command: EditCommand| -> Change { Box::new(move |player| player.edit(&command).unwrap()) };
    let changes: Vec<(&str, Change)> = vec![
        ("tempo", edit(EditCommand::SetBpm { bpm: 90.0 })),
        ("undo", Box::new(|player| player.undo().unwrap())),
        ("redo", Box::new(|player| player.redo().unwrap())),
        (
            "note",
            edit(EditCommand::DeleteNotes {
                clip_id,
                note_indices: vec![0],
            }),
        ),
        (
            "automation",
            edit(lane(AutomationTarget::MasterGain, &[point(0.0, 0.0)])),
        ),
        ("new track", Box::new(|player| player.add_track().unwrap())),
        (
            "fader",
            Box::new(|player| player.edit_track(1, |t| t.set_gain(0.1))),
        ),
        (
            "armed",
            Box::new(|player| player.arm_track(1, true).unwrap()),
        ),
        (
            "input source",
            Box::new(|player| {
                player.set_input_source(1, InputSource::Midi).unwrap();
            }),
        ),
        (
            "limiter",
            Box::new(|player| player.edit_master(|m| m.limiter = false)),
        ),
        (
            "bus fader",
            Box::new(move |player| player.edit_bus(bus_id, |b| b.set_gain_db(1.0))),
        ),
        (
            "send",
            Box::new(move |player| player.set_send(1, bus_id, 0.0, true)),
        ),
        (
            "parameter",
            Box::new(|player| {
                player.set_plugin_param(OnTrack(1), GAIN_ID, 0.3).unwrap();
            }),
        ),
        (
            "instrument parameter",
            Box::new(|player| player.set_instrument_param(2, CUTOFF, 440.0).unwrap()),
        ),
        (
            "no plugin",
            Box::new(|player| player.unload_plugin(OnTrack(1)).unwrap()),
        ),
        (
            "plugin",
            Box::new(|player| {
                let descriptor = test_plugin::descriptor::<2>();
                player.load_plugin(OnTrack(1), &descriptor).unwrap();
            }),
        ),
        (
            "height",
            Box::new(|player| player.set_track_height(1, Some(80.0))),
        ),
        ("no bus", Box::new(move |player| player.remove_bus(bus_id))),
        (
            "new bus",
            Box::new(|player| {
                player.add_bus("").unwrap();
            }),
        ),
    ];
    for (name, change) in changes {
        fixture
            .with_audio(|player| player.save_project(&path))
            .unwrap();
        let clean = ProjectStatus {
            path: Some(path.clone()),
            dirty: false,
        };
        // Neither time nor playing changes anything.
        fixture.play();
        fixture.settle();
        assert_eq!(*fixture.player.project_status(), clean, "before {name}");
        change(&mut fixture.player);
        assert!(fixture.player.project_status().dirty, "{name}");
        fixture.settle();
    }
}

#[cfg(windows)]
#[test]
fn a_change_in_the_window_of_a_plugin_counts() {
    let folder = TestFolder::new("editor");
    let path = folder.file("song.rustudio");
    let mut fixture = player_with_plugins(&[RATE]);
    let descriptor = vst3_test_plugin::descriptor();
    fixture.player.load_plugin(OnTrack(1), &descriptor).unwrap();
    fixture.settle();
    fixture
        .with_audio(|player| player.save_project(&path))
        .unwrap();
    assert!(!fixture.player.project_status().dirty);
    // The editor changes the gain as soon as it opens.
    fixture.player.open_plugin_editor(OnTrack(1)).unwrap();
    fixture.settle();
    assert!(fixture.player.project_status().dirty);
    // What has just been changed is saved, and does not count as new afterwards.
    fixture
        .with_audio(|player| player.save_project(&path))
        .unwrap();
    fixture.settle();
    assert!(!fixture.player.project_status().dirty);
    let mut other = player_with_plugins(&[RATE]);
    other
        .with_audio(|player| player.open_project(&path))
        .unwrap();
    assert_eq!(gain_of(&mut other, OnTrack(1)), EDITOR_GAIN);
}

#[test]
fn values_set_by_hand_are_saved_while_automation_plays() {
    let folder = TestFolder::new("automated");
    let path = folder.file("song.rustudio");
    let mut fixture = player_with_plugins(&[RATE]);
    let descriptor = test_plugin::descriptor::<2>();
    fixture.player.load_plugin(OnTrack(1), &descriptor).unwrap();
    fixture
        .player
        .set_plugin_param(OnTrack(1), GAIN_ID, 0.5)
        .unwrap();
    fixture.settle();
    let target = AutomationTarget::param(OnTrack(1), GAIN_ID);
    fixture.edit(lane(target, &[point(0.0, 2.0)]));
    fixture.play();
    fixture.settle();
    assert_eq!(gain_of(&mut fixture, OnTrack(1)), 2.0);
    fixture
        .with_audio(|player| player.save_project(&path))
        .unwrap();
    let mut other = player_with_plugins(&[RATE]);
    other
        .with_audio(|player| player.open_project(&path))
        .unwrap();
    other.settle();
    assert_eq!(gain_of(&mut other, OnTrack(1)), 0.5);
}

#[test]
fn saving_only_interrupts_the_plugins() {
    let folder = TestFolder::new("while-playing");
    let path = folder.file("song.rustudio");
    let mut fixture = player_with_plugins(&[RATE]);
    fixture.add_clip(1, 0.5, RATE);
    let descriptor = test_plugin::descriptor::<2>();
    fixture.player.load_plugin(OnTrack(1), &descriptor).unwrap();
    fixture.settle();
    let looping = RtCommand::SetLoop(true);
    fixture.player.engine_mut().send(looping).unwrap();
    fixture.play();
    fixture.settle();
    let level = fixture.run().levels.get(0)[0];
    assert!(level > 0.1);

    let start = Instant::now();
    fixture
        .with_audio(|player| player.save_project(&path))
        .unwrap();
    assert!(start.elapsed() >= SAVING_TIME);
    let state = Project::load(&path).unwrap().plugin_states.remove(0);
    assert_eq!(state.state_method, StateMethod::NativeState);
    fixture.settle();
    let now = fixture.run();
    assert!(now.playing);
    assert_near(now.levels.get(0)[0], level);
}

#[test]
fn a_device_that_does_not_respond_only_costs_the_state() {
    let folder = TestFolder::new("dead-device");
    let path = folder.file("song.rustudio");
    let mut fixture = player_with_plugins(&[RATE]);
    for track_id in 1..=4 {
        fixture.install(OnTrack(track_id), RATE);
    }
    fixture.settle();
    fixture
        .player
        .set_plugin_param(OnTrack(4), GAIN_ID, 0.5)
        .unwrap();
    fixture.run();
    // Nobody calls the callback now.
    let start = Instant::now();
    fixture.player.save_project(&path).unwrap();
    // It does not wait again for every plugin.
    assert_eq!(fixture.player.project.waits_in_vain, 1);
    // Generous, because saving can take long on a busy computer.
    assert!(start.elapsed() < Duration::from_secs(10));
    let project = Project::load(&path).unwrap();
    assert_eq!(project.plugin_states.len(), 4);
    for state in &project.plugin_states {
        assert_eq!(state.state_method, StateMethod::ParameterSnapshot);
    }
    assert_eq!(project.plugin_states[3].params, [(GAIN_ID, 0.5)]);

    // The same goes for opening, and the old plugins are closed as soon as possible.
    fixture.player.new_project();
    assert_eq!(fixture.player.closing.len(), 4);
    fixture.settle();
    assert!(fixture.player.closing.is_empty());
}

/// A player that autosaves at once after every change.
fn autosaving(folder: &TestFolder) -> Fixture {
    let mut fixture = player_with_plugins(&[RATE]);
    fixture.player.set_recovery(folder.recovery());
    fixture.player.set_preferences(Preferences {
        autosave_seconds: 0,
        ..Preferences::default()
    });
    fixture
}

fn set_bpm(fixture: &mut Fixture, bpm: f64) {
    fixture.edit(EditCommand::SetBpm { bpm });
}

#[test]
fn changes_are_autosaved_and_can_be_recovered() {
    let folder = TestFolder::new("autosave");
    let mut fixture = autosaving(&folder);
    // Nothing has changed yet.
    fixture.player.autosave_if_due().unwrap();
    assert_eq!(fixture.player.find_recoverable().unwrap(), []);

    let descriptor = test_plugin::descriptor::<2>();
    fixture.player.load_plugin(OnTrack(1), &descriptor).unwrap();
    fixture
        .player
        .set_plugin_param(OnTrack(1), GAIN_ID, 0.5)
        .unwrap();
    set_bpm(&mut fixture, 99.0);
    fixture.settle();
    fixture.with_audio(Player::autosave_if_due).unwrap();
    // That is no reason to stop warning the user.
    assert!(fixture.player.project_status().dirty);
    // The program crashes, and starts again.
    let mut fixture = autosaving(&folder);
    let found = fixture.player.find_recoverable().unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(
        (&found[0].problem, found[0].entry.name()),
        (&None, "Untitled".into())
    );
    let entry = &found[0].entry;
    let warnings = fixture
        .with_audio(|player| player.recover_project(entry))
        .unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(fixture.player.arrangement().bpm, 99.0);
    assert_eq!(gain_of(&mut fixture, OnTrack(1)), 0.5);
    let unsaved = ProjectStatus {
        path: None,
        dirty: true,
    };
    assert_eq!(*fixture.player.project_status(), unsaved);
    // It could crash again before anything is saved.
    assert_eq!(fixture.player.find_recoverable().unwrap(), found);

    let path = folder.file("song.rustudio");
    fixture
        .with_audio(|player| player.save_project(&path))
        .unwrap();
    assert_eq!(fixture.player.find_recoverable().unwrap(), []);
}

#[test]
fn autosaving_never_touches_the_project_itself() {
    let folder = TestFolder::new("autosave-saved");
    let path = folder.file("song.rustudio");
    let mut fixture = autosaving(&folder);
    set_bpm(&mut fixture, 100.0);
    fixture.player.save_project(&path).unwrap();
    fixture.player.autosave_if_due().unwrap();
    assert_eq!(fixture.player.find_recoverable().unwrap(), []);
    set_bpm(&mut fixture, 101.0);
    fixture.player.autosave_if_due().unwrap();
    let copy = folder.file("recovery").join("song.1.rustudio");
    let first = fs::metadata(&copy).unwrap().modified().unwrap();
    // Not again without another change.
    fixture.player.autosave_if_due().unwrap();
    assert_eq!(fs::metadata(&copy).unwrap().modified().unwrap(), first);
    assert_eq!(Project::load(&path).unwrap().arrangement.bpm, 100.0);

    let mut fixture = autosaving(&folder);
    let found = fixture.player.find_recoverable().unwrap();
    assert_eq!(found[0].entry.project_path.as_deref(), Some(&*path));
    fixture.player.recover_project(&found[0].entry).unwrap();
    assert_eq!(fixture.player.arrangement().bpm, 101.0);
    assert_eq!(
        fixture.player.project_status().path.as_deref(),
        Some(&*path)
    );
}

#[test]
fn copies_go_when_the_user_does_not_want_them() {
    let folder = TestFolder::new("autosave-discard");
    let has_copy = || !folder.recovery().scan().unwrap().is_empty();
    // Discards the changes by opening something else, or by ending the program.
    for close in [Player::new_project, Player::close_project] {
        let mut fixture = autosaving(&folder);
        set_bpm(&mut fixture, 101.0);
        fixture.player.autosave_if_due().unwrap();
        assert!(has_copy());
        close(&mut fixture.player);
        assert!(!has_copy());
    }
    // Discards what was found after a crash.
    let mut fixture = autosaving(&folder);
    set_bpm(&mut fixture, 101.0);
    fixture.player.autosave_if_due().unwrap();
    let mut fixture = autosaving(&folder);
    let found = fixture.player.find_recoverable().unwrap();
    // As long as the user has not decided, it stays.
    fixture.player.new_project();
    fixture.player.close_project();
    assert!(has_copy());
    fixture.player.discard_recoverable(&found[0].entry).unwrap();
    assert!(!has_copy());
}

#[test]
fn damaged_copies_are_reported() {
    let folder = TestFolder::new("autosave-damaged");
    let mut fixture = autosaving(&folder);
    set_bpm(&mut fixture, 101.0);
    fixture.player.autosave_if_due().unwrap();
    let copy = folder.file("recovery").join("untitled.1.rustudio");
    let text = fs::read_to_string(&copy).unwrap();
    fs::write(&copy, &text[..text.len() / 2]).unwrap();

    let mut fixture = autosaving(&folder);
    let found = fixture.player.find_recoverable().unwrap();
    assert!(found[0].problem.is_some());
    let before = fixture.player.arrangement().clone();
    assert!(fixture.player.recover_project(&found[0].entry).is_err());
    assert_eq!(*fixture.player.arrangement(), before);
    fixture.player.discard_recoverable(&found[0].entry).unwrap();
    assert_eq!(fixture.player.find_recoverable().unwrap(), []);
}

#[test]
fn autosaving_waits_for_its_time_and_can_be_off() {
    let folder = TestFolder::new("autosave-off");
    let mut fixture = autosaving(&folder);
    for preferences in [
        Preferences::default(),
        Preferences {
            autosave: false,
            autosave_seconds: 0,
            ..Preferences::default()
        },
    ] {
        fixture.player.set_preferences(preferences);
        set_bpm(&mut fixture, 101.0);
        fixture.player.autosave_if_due().unwrap();
        assert_eq!(fixture.player.find_recoverable().unwrap(), []);
    }
    // After a failure, it does not try again at once.
    fs::write(folder.file("recovery"), "in the way").unwrap();
    fixture.player.set_preferences(Preferences {
        autosave_seconds: 1,
        ..Preferences::default()
    });
    fixture.player.project.changed_since = Instant::now().checked_sub(Duration::from_secs(2));
    assert!(fixture.player.autosave_if_due().is_err());
    assert!(fixture.player.autosave_if_due().is_ok());
    assert!(fixture.player.project_status().dirty);
}

#[test]
fn the_height_of_a_track_is_saved_but_changes_nothing_else() {
    let folder = TestFolder::new("height");
    let path = folder.file("song.rustudio");
    let mut fixture = player_with_plugins(&[RATE]);
    fixture.settle();
    fixture.player.take_arrangement_changed();
    fixture.player.set_track_height(2, Some(140.0));
    fixture.player.set_track_height(99, Some(140.0));
    // Nothing for the audio thread, and nothing to undo.
    assert!(!fixture.player.snapshot_outdated);
    assert!(!fixture.player.take_arrangement_changed() && !fixture.player.history.can_undo());
    assert!(fixture.player.project_status().dirty);
    fixture
        .with_audio(|player| player.save_project(&path))
        .unwrap();

    let mut other = player_with_plugins(&[RATE]);
    other
        .with_audio(|player| player.open_project(&path))
        .unwrap();
    let heights = |player: &Player| -> Vec<Option<f32>> {
        let tracks = player.arrangement().tracks.iter();
        tracks.map(|track| track.height).collect()
    };
    let opened = heights(&other.player);
    assert_eq!(opened, heights(&fixture.player));
    assert_eq!(opened[1], Some(140.0));
    // Undoing something else leaves it alone, and a restored track has it again.
    let remove = EditCommand::RemoveTrack { track_id: 2 };
    other.player.edit(&remove).unwrap();
    other.player.set_track_height(1, Some(60.0));
    other.player.undo().unwrap();
    assert_eq!(heights(&other.player)[..2], [Some(60.0), Some(140.0)]);
}
