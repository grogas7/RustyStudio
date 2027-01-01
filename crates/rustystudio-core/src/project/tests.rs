use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use super::*;
use crate::arrangement::{Snap, SnapGrid, TimeSelection};
use crate::automation::{AutomationLane, AutomationMode, AutomationPoint, AutomationTarget};
use crate::files::tests::TestFolder;
use crate::input::InputSource;
use crate::instrument::synth::CUTOFF;
use crate::instrument::{InstrumentKind, Sample, SampleAudio, Waveform};
use crate::midi::MidiClip;
use crate::mixer::Send;
use crate::plugin::{PluginDescriptor, PluginFormat};

fn effect(slot: u32, name: &str) -> Effect {
    Effect {
        slot,
        plugin: plugin(name),
        bypass: false,
    }
}

fn plugin(name: &str) -> PluginDescriptor {
    PluginDescriptor {
        format: PluginFormat::Vst3,
        id: "0123".into(),
        name: name.into(),
        vendor: "Someone".into(),
        version: "1.0".into(),
        path: "C:/plugins/a.vst3".into(),
        is_instrument: false,
    }
}

/// An arrangement with at least one of everything. `audio` is the file of its clip.
fn arrangement(audio: PathBuf) -> Arrangement {
    let mut arrangement = Arrangement {
        bpm: 97.3,
        time_sig: (3, 4),
        loop_range: Some(TimeSelection {
            start: 1.0,
            end: 5.5,
        }),
        snap: Snap {
            enabled: false,
            grid: SnapGrid::Eighth,
        },
        ..Arrangement::default()
    };
    arrangement.add_track(1);
    arrangement.add_track(5);
    arrangement.add_bus(2, "Hall \"big\"").unwrap();
    let track = &mut arrangement.tracks[0];
    track.gain = 0.1;
    track.pan = -0.25;
    track.solo = true;
    track.effects = vec![effect(0, "Amp"), effect(1, "Echo")];
    track.effects[1].bypass = true;
    track.input_source = InputSource::Audio;
    track.set_armed(true);
    track.height = Some(120.0);
    track.sends = vec![Send {
        bus_id: 2,
        level_db: -7.5,
        enabled: false,
    }];
    let track = &mut arrangement.tracks[1];
    track.mute = true;
    track.armed = true;
    track.instrument = Some(InstrumentKind::Synth);
    track.instrument_params = SynthParams {
        waveform: Waveform::Square,
        attack: 0.05,
        decay: 0.3,
        sustain: 0.45,
        release: 1.25,
        cutoff: 1_234.5,
        resonance: 0.6,
        gain: 0.35,
    };
    arrangement.buses[0].gain_db = -3.2;
    arrangement.buses[0].effects = vec![effect(0, "Reverb")];
    arrangement.master.gain = 0.8;
    arrangement.master.limiter = true;
    arrangement.clips = vec![Clip {
        id: 4,
        track_id: 1,
        start_beat: 1.0 / 3.0,
        length_beats: 2.5,
        source_path: audio,
        source_id: 1,
        source_samples: 48_000,
        offset_samples: 77,
        sample_rate: 48_000,
        peak: Arc::default(),
        missing: false,
    }];
    let note = |pitch, start_beat| MidiNote {
        pitch,
        velocity: 99,
        start_beat,
        length_beats: 0.2,
        channel: 3,
    };
    arrangement.midi_clips = vec![MidiClip {
        id: 6,
        track_id: 5,
        start_beat: 4.0,
        length_beats: 4.0,
        name: "Melody".into(),
        // Not in order, and one that is cut off at the start.
        notes: vec![note(64, 1.7), note(60, 0.0), note(67, -0.1)],
    }];
    let point = |beat, value| AutomationPoint { beat, value };
    arrangement.automation = vec![
        AutomationLane {
            target: AutomationTarget::MasterGain,
            points: vec![point(0.0, -6.0), point(2.0, 0.1)],
            mode: AutomationMode::Read,
        },
        AutomationLane {
            target: AutomationTarget::param(StripId::Bus(2), 7),
            points: vec![point(1.0, 12_345.678)],
            mode: AutomationMode::Off,
        },
        AutomationLane {
            target: AutomationTarget::InstrumentParam {
                track_id: 5,
                param_id: CUTOFF,
            },
            points: vec![point(0.0, 200.0), point(8.0, 12_000.0)],
            mode: AutomationMode::Latch,
        },
    ];
    arrangement.unused_clip_id = 7;
    arrangement
}

fn project() -> Project {
    let mut project = Project::new(arrangement("C:/audio/a.wav".into()));
    project.midi_input = Some("Keyboard".into());
    project.plugin_states = vec![SavedPluginState::new(
        StripId::Track(1),
        &PluginState {
            data: PluginStateData::Native(vec![0, 1, 254, 255]),
            manual: vec![(7, 0.5)],
        },
    )];
    project
}

fn text() -> String {
    to_ron(&project()).unwrap()
}

/// The text as if it were from version 1, without the effects.
fn as_version_1(text: &str) -> String {
    let version = "format_version: 2,";
    assert!(text.contains(version));
    text.replacen(version, "format_version: 1,", 1)
}

/// Reads the text after replacing a part of it, which has to be there.
fn with(from: &str, to: &str) -> Result<Project, ProjectError> {
    let text = text();
    assert!(text.contains(from), "{from} is not in {text}");
    Project::parse(&text.replacen(from, to, 1))
}

#[test]
fn everything_survives_in_a_file() {
    let folder = TestFolder::new("project");
    let path = folder.0.join("song.rustudio");
    // Somewhere else, so the path stays as it is.
    let audio = std::env::temp_dir().join("a.wav");
    let mut project = Project {
        arrangement: arrangement(audio),
        ..project()
    };
    project.save(&path).unwrap();
    let loaded = Project::load(&path).unwrap();
    assert_eq!(loaded, project);
    assert_eq!(loaded.format_version, FORMAT_VERSION);
    assert_eq!(folder.files(), ["song.rustudio"]);

    // What only matters while the program runs does not.
    project.arrangement.clips[0].peak = Arc::new(vec![(-1.0, 1.0)]);
    project.arrangement.clips[0].missing = true;
    project.save(&path).unwrap();
    assert_eq!(Project::load(&path).unwrap(), loaded);
}

/// Opening a project gives new IDs to its audio, which is no reason for another file.
#[test]
fn saving_again_does_not_change_the_file() {
    let folder = TestFolder::new("same");
    let path = folder.0.join("song.rustudio");
    let mut project = project();
    let clip = project.arrangement.clips[0].clone();
    project.arrangement.clips = [(4, 1), (7, 2), (8, 1)]
        .map(|(id, source_id)| Clip {
            id,
            source_id,
            ..clip.clone()
        })
        .to_vec();
    project.save(&path).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    for clip in &mut project.arrangement.clips {
        clip.source_id += 40;
    }
    project.save(&path).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
}

#[test]
fn the_file_can_be_read_by_people() {
    let text = text();
    assert!(text.starts_with("(\n    format_version: 2,\n    app_version: \""));
    for part in [
        "name: \"Track 1\"",
        "instrument: Some(TestSynth)",
        "waveform: Square",
        "cutoff: 1234.5",
        "target: InstrumentParam(",
        "strip: Track(1)",
        "state_method: NativeState",
        "state: \"AAH+/w==\"",
    ] {
        assert!(text.contains(part), "{part} is not in {text}");
    }
    // A note takes one line.
    let line = text.lines().find(|line| line.contains("pitch: 64"));
    assert!(line.unwrap().contains("start_beat: 1.7"), "{line:?}");
}

#[test]
fn audio_in_the_folder_of_the_project_moves_along() {
    let folder = TestFolder::new("relative");
    let (old, new) = (folder.0.join("old"), folder.0.join("new"));
    fs::create_dir_all(&old).unwrap();
    let project = Project::new(arrangement(old.join("audio").join("a.wav")));
    project.save(&old.join("song.rustudio")).unwrap();
    let text = fs::read_to_string(old.join("song.rustudio")).unwrap();
    assert!(text.contains("\"audio/a.wav\""), "{text}");

    fs::rename(&old, &new).unwrap();
    let loaded = Project::load(&new.join("song.rustudio")).unwrap();
    let audio = &loaded.arrangement.clips[0].source_path;
    assert_eq!(*audio, new.join("audio").join("a.wav"));

    // Not if it is next to the folder, even with a similar name.
    let outside = folder.0.join("new audio").join("a.wav");
    let project = Project::new(arrangement(outside.clone()));
    project.save(&new.join("song.rustudio")).unwrap();
    fs::rename(&new, &old).unwrap();
    let loaded = Project::load(&old.join("song.rustudio")).unwrap();
    assert_eq!(loaded.arrangement.clips[0].source_path, outside);
}

/// A project with a sampler on the second track.
fn with_sampler(sample: PathBuf) -> Project {
    let mut arrangement = arrangement("a.wav".into());
    assert!(arrangement.set_instrument(5, Some(InstrumentKind::Sampler)));
    let audio = SampleAudio {
        frames: vec![[0.5; 2]; 100],
        sample_rate: 44_100,
        channels: 1,
    };
    arrangement.tracks[1].sampler = SamplerSettings {
        gain: 0.25,
        root_note: 48,
        release: 0.3,
        sample: Some(Sample {
            path: sample,
            audio: Some(Arc::new(audio)),
        }),
    };
    Project::new(arrangement)
}

#[test]
fn a_sampler_is_saved_with_the_path_of_its_sample() {
    let folder = TestFolder::new("sampler");
    let (old, new) = (folder.0.join("old"), folder.0.join("new"));
    fs::create_dir_all(&old).unwrap();
    let project = with_sampler(old.join("samples").join("kick.wav"));
    project.save(&old.join("song.rustudio")).unwrap();
    let text = fs::read_to_string(old.join("song.rustudio")).unwrap();
    assert!(text.contains("instrument: Some(Sampler)"), "{text}");
    // In the folder of the project, like the audio of clips. The audio itself is not in there.
    assert!(text.contains("\"samples/kick.wav\""), "{text}");
    assert!(!text.contains("44100"), "{text}");

    fs::rename(&old, &new).unwrap();
    let loaded = Project::load(&new.join("song.rustudio")).unwrap();
    let track = &loaded.arrangement.tracks[1];
    assert_eq!(track.instrument, Some(InstrumentKind::Sampler));
    let expected = SamplerSettings {
        sample: Some(Sample {
            path: new.join("samples").join("kick.wav"),
            audio: None,
        }),
        ..project.arrangement.tracks[1].sampler.clone()
    };
    assert_eq!(track.sampler, expected);
    assert!(track.sampler.sample.as_ref().unwrap().is_missing());

    // Somewhere else, the whole path is saved.
    let outside = folder.0.join("samples").join("kick.wav");
    let file = new.join("song.rustudio");
    with_sampler(outside.clone()).save(&file).unwrap();
    let loaded = Project::load(&file).unwrap();
    let sample = loaded.arrangement.tracks[1].sampler.sample.as_ref();
    assert_eq!(sample.unwrap().path, outside);
}

#[test]
fn the_settings_of_a_sampler_are_checked() {
    let text = to_ron(&with_sampler("kick.wav".into())).unwrap();
    let with = |old: &str, new: &str| {
        assert_eq!(text.matches(old).count(), 1, "{old}");
        let project = Project::parse(&text.replace(old, new));
        project.map(|project| project.arrangement.tracks[1].sampler.clone())
    };
    assert_eq!(with("gain: 0.25", "gain: 9.0").unwrap().gain, 1.0);
    assert_eq!(
        with("root_note: 48", "root_note: 200").unwrap().root_note,
        127
    );
    assert_eq!(
        with("release: 0.3", "release: -1.0").unwrap().release,
        0.001
    );
    // What is left out is the default.
    assert_eq!(with("root_note: 48,", "").unwrap().root_note, 60);
    assert!(matches!(
        with("gain: 0.25", "gain: NaN"),
        Err(ProjectError::Damaged(_))
    ));
    // Without a sampler, there is nothing about it in the file.
    assert!(!super::tests::text().contains("sampler"));
}

/// The parameters of a plugin with these IDs, in this order.
fn params(ids: &[u32]) -> Vec<ParamInfo> {
    let param = |id: &u32| ParamInfo {
        id: *id,
        name: format!("Parameter {id}"),
        min: 0.0,
        max: 1.0,
        default: 0.0,
        current: 0.0,
        stepped: false,
    };
    ids.iter().map(param).collect()
}

fn saved(params: &[(u32, f64)], known: &[u32], automated: &[usize]) -> SavedPluginState {
    let state = PluginState {
        data: PluginStateData::Params(params.to_vec()),
        manual: Vec::new(),
    };
    let known = self::params(known);
    SavedPluginState::new(StripId::Instrument(5), &state).with_param_ids(&known, automated)
}

#[test]
fn parameters_are_found_by_their_ids() {
    let saved = saved(&[(10, 0.1), (20, 0.2), (30, 0.3)], &[30, 10, 20, 40], &[3]);
    assert_eq!(saved.param_ids, [(0, 30), (1, 10), (2, 20), (3, 40)]);
    let values = |known: &[u32]| match saved.to_state(&params(known)).unwrap().data {
        PluginStateData::Params(values) => values,
        PluginStateData::Native(_) => panic!("not native"),
    };
    // Another version of the plugin has a new one at the beginning, and another order.
    let newer = [50, 40, 20, 10, 30];
    assert_eq!(values(&newer), [(10, 0.1), (20, 0.2), (30, 0.3)]);
    let place = |place, known: &[u32]| saved.find_place(place, &params(known));
    assert_eq!(place(0, &newer), Some((4, true)));
    assert_eq!(place(3, &newer), Some((1, true)));

    // All have new IDs, but the order is the same.
    let renumbered = [1, 2, 3, 4];
    assert_eq!(values(&renumbered), [(2, 0.1), (3, 0.2), (1, 0.3)]);
    assert_eq!(place(3, &renumbered), Some((3, false)));

    // One is gone, and the one that is at its place now is another one that the file knows.
    let shorter = [30, 20, 40];
    assert_eq!(values(&shorter), [(10, 0.1), (20, 0.2), (30, 0.3)]);
    assert_eq!(place(1, &shorter), None);
    assert_eq!(place(2, &shorter), Some((1, true)));
    // Nothing is known about this one but its place.
    assert_eq!(place(7, &shorter), None);
    assert_eq!(place(7, &[0; 9]), Some((7, false)));
}

#[test]
fn only_the_ids_that_are_needed_are_saved() {
    let native = PluginState {
        data: PluginStateData::Native(vec![1, 2, 3]),
        manual: vec![(20, 0.5)],
    };
    let new = |automated: &[usize]| {
        let known = params(&[30, 10, 20, 40]);
        SavedPluginState::new(StripId::Track(1), &native).with_param_ids(&known, automated)
    };
    assert_eq!(new(&[]).param_ids, [(2, 20)]);
    assert_eq!(new(&[0]).param_ids, [(0, 30), (2, 20)]);
    let state = new(&[]).to_state(&params(&[1, 2, 3])).unwrap();
    assert_eq!(state.manual, [(3, 0.5)]);
    // Files without any are the same as before.
    let state = PluginState {
        manual: Vec::new(),
        ..native.clone()
    };
    let old = SavedPluginState::new(StripId::Track(1), &state);
    let text = to_ron(&old).unwrap();
    assert!(!text.contains("param_ids"), "{text}");
    assert_eq!(ron::from_str(&text), Ok(old));
}

#[test]
fn instruments_can_be_plugins() {
    let mut arrangement = arrangement("a.wav".into());
    let instrument = PluginDescriptor {
        is_instrument: true,
        ..plugin("Organ")
    };
    assert!(arrangement.set_instrument_plugin(5, instrument.clone()));
    let automated = AutomationTarget::InstrumentParam {
        track_id: 5,
        param_id: crate::instrument::plugin_param_id(3).unwrap(),
    };
    arrangement
        .put_lane(AutomationLane {
            points: vec![AutomationPoint {
                beat: 1.0,
                value: 0.5,
            }],
            ..AutomationLane::new(automated)
        })
        .unwrap();
    let mut project = Project::new(arrangement);
    project.plugin_states = vec![saved(&[(10, 0.1)], &[30, 10, 20, 40], &[3])];
    let text = to_ron(&project).unwrap();
    for part in [
        "instrument: Some(Plugin)",
        "is_instrument: true",
        "strip: Instrument(5)",
        "param_ids: [",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    // Effects are written as they always were.
    assert_eq!(text.matches("is_instrument").count(), 1);
    let loaded = Project::parse(&text).unwrap();
    assert_eq!(loaded, project);
    let track = &loaded.arrangement.tracks[1];
    assert_eq!(track.instrument_name(), Some("Organ"));
    assert!(loaded.plugin_state(StripId::Instrument(5)).is_some());
    assert!(loaded.plugin_state(StripId::Track(5)).is_none());

    // One without the other is no instrument.
    let broken = text.replace("instrument: Some(Plugin)", "instrument: None");
    let broken = Project::parse(&broken);
    assert!(matches!(broken, Err(ProjectError::Damaged(_))));
    project.arrangement.automation.clear();
    let text = to_ron(&project).unwrap();
    let other = text.replace("instrument: Some(Plugin)", "instrument: Some(TestSynth)");
    let track = &Project::parse(&other).unwrap().arrangement.tracks[1];
    assert_eq!(track.instrument, Some(InstrumentKind::Synth));
    assert_eq!(track.instrument_plugin, None);
}

/// Another kind is only another name, which this version does not know. It has to say so, and not
/// open the project without the instrument.
#[test]
fn unknown_instruments_are_refused() {
    let unknown = with("Some(TestSynth)", "Some(SomethingNew)");
    assert!(
        matches!(unknown, Err(ProjectError::Damaged(_))),
        "{unknown:?}"
    );
}

#[test]
fn only_known_versions_are_opened() {
    assert_eq!(Project::parse(&text()), Ok(project()));
    let version = "format_version: 2,";
    let newer = with(
        version,
        "format_version: 3, something_new: [Track(1), (a: {1: 2})],",
    );
    assert_eq!(newer, Err(ProjectError::TooNew { version: 3 }));
    let message = newer.unwrap_err().to_string();
    assert!(message.contains("version 3"), "{message}");
    // Not even the rest has to make sense to say so.
    let newer = Project::parse("(format_version: 99)");
    assert_eq!(newer, Err(ProjectError::TooNew { version: 99 }));

    assert_eq!(with(version, ""), Err(ProjectError::NotAProject));
    for other in ["", "RIFF", "[1, 2]", "(bpm: 120.0)", "{\"a\": 1}"] {
        assert_eq!(
            Project::parse(other),
            Err(ProjectError::NotAProject),
            "{other}"
        );
    }
    let is_damaged = |result| matches!(result, Err(ProjectError::Damaged(_)));
    assert!(is_damaged(with(version, "format_version: 0,")));
    assert!(is_damaged(Project::parse(&text()[..500])));
    assert!(is_damaged(with("bpm: 97.3,", "")));
}

#[test]
fn a_file_that_cannot_be_read_is_an_error() {
    let folder = TestFolder::new("unreadable");
    let path = folder.0.join("song.rustudio");
    let error = Project::load(&path).unwrap_err();
    assert!(matches!(&error, ProjectError::Io(text) if text.contains("song.rustudio")));
    fs::write(&path, [0xFF, 0xFE, 0x00]).unwrap();
    assert_eq!(Project::load(&path), Err(ProjectError::NotAProject));
    // Neither does a failed attempt to save leave anything behind.
    let missing = folder.0.join("missing").join("song.rustudio");
    assert!(matches!(project().save(&missing), Err(ProjectError::Io(_))));
    assert_eq!(folder.files(), ["song.rustudio"]);
}

/// The rest of the program relies on all of this, the audio thread included.
#[test]
fn nonsense_is_refused() {
    for (from, to) in [
        ("bpm: 97.3", "bpm: 0.0"),
        ("bpm: 97.3", "bpm: NaN"),
        ("time_sig: (3, 4)", "time_sig: (3, 0)"),
        ("gain: 0.1", "gain: NaN"),
        // Two tracks with the same ID, and a clip without a track.
        ("id: 5", "id: 1"),
        ("track_id: 1", "track_id: 3"),
        // The two clips.
        ("id: 6", "id: 4"),
        // There would be no ID for the next one.
        ("id: 6", "id: 18446744073709551615"),
        ("bus_id: 2", "bus_id: 3"),
        ("start_beat: 4.0", "start_beat: -4.0"),
        ("length_beats: 2.5", "length_beats: 0.0"),
        ("length_beats: 2.5", "length_beats: inf"),
        ("length_beats: 2.5", "length_beats: 1e300"),
        ("sample_rate: 48000", "sample_rate: 0"),
        ("pitch: 64", "pitch: 128"),
        ("cutoff: 1234.5", "cutoff: NaN"),
        // A track without an instrument, and a parameter that no instrument has.
        (
            "InstrumentParam(\n                    track_id: 5",
            "InstrumentParam(track_id: 1",
        ),
        ("param_id: 5,", "param_id: 55,"),
        ("start_beat: 1.7", "start_beat: NaN"),
        // Automation of a plugin that is not there, and points in the wrong order.
        ("target: BusPluginParam", "target: TrackPluginParam"),
        ("beat: 0.0, value: -6.0", "beat: 3.0, value: -6.0"),
        ("beat: 0.0, value: -6.0", "beat: 0.0, value: NaN"),
    ] {
        let to = to.replace("bus_id: 2", "track_id: 5");
        let result = with(from, &to);
        assert!(
            matches!(result, Err(ProjectError::Damaged(_))),
            "{from} -> {to}: {result:?}"
        );
    }
    let mut many = project();
    let track = many.arrangement.tracks[0].clone();
    many.arrangement
        .tracks
        .extend((100..200).map(|id| crate::arrangement::Track {
            id,
            ..track.clone()
        }));
    let text = to_ron(&many).unwrap();
    assert!(matches!(
        Project::parse(&text),
        Err(ProjectError::Damaged(_))
    ));
}

#[test]
fn values_beyond_their_limits_are_corrected() {
    let project = with("gain: 0.1", "gain: 100.0").unwrap();
    assert_eq!(
        project.arrangement.tracks[0].gain,
        crate::arrangement::MAX_GAIN
    );
    let project = with("value: -6.0", "value: -999.0").unwrap();
    assert_eq!(project.arrangement.automation[0].points[0].value, -60.0);
    let params = |project: Project| project.arrangement.tracks[1].instrument_params;
    let project = with("resonance: 0.6", "resonance: 6.0").unwrap();
    assert_eq!(params(project).resonance, 1.0);
    let project = with("attack: 0.05", "attack: -1.0").unwrap();
    assert_eq!(params(project).attack, 0.001);
    // The loop in the wrong direction.
    let project = with("start: 1.0,", "start: 9.0,").unwrap();
    let range = project.arrangement.loop_range.unwrap();
    assert_eq!((range.start, range.end), (5.5, 9.0));
}

#[test]
fn new_clips_get_ids_that_are_not_in_the_project() {
    let mut project = Project::parse(&text()).unwrap();
    assert_eq!(project.arrangement.new_clip_id(), 7);
    let empty = to_ron(&Project::new(Arrangement::default())).unwrap();
    let mut project = Project::parse(&empty).unwrap();
    assert_eq!(project.arrangement.new_clip_id(), 1);
}

#[test]
fn plugin_states_survive_either_way() {
    let strip = StripId::Bus(3);
    let native = PluginState {
        data: PluginStateData::Native((0..=255).collect()),
        manual: vec![(7, 0.1)],
    };
    let saved = SavedPluginState::new(strip, &native);
    assert_eq!(saved.state_method, StateMethod::NativeState);
    assert_eq!(saved.to_state(&[]), Some(native));

    // The values that the user has set take the place of the automated ones.
    let params = PluginState {
        data: PluginStateData::Params(vec![(7, 0.9), (8, 0.3)]),
        manual: vec![(7, 0.1)],
    };
    let saved = SavedPluginState::new(strip, &params);
    assert_eq!(saved.state_method, StateMethod::ParameterSnapshot);
    assert_eq!(
        (&*saved.state, &*saved.params),
        ("", &[(7, 0.1), (8, 0.3)][..])
    );
    assert!(saved.to_state(&[]).unwrap().manual.is_empty());

    let damaged = SavedPluginState {
        state_method: StateMethod::NativeState,
        state: "not Base64!".into(),
        ..saved
    };
    assert_eq!(damaged.to_state(&[]), None);
}

/// Instruments did not have any settings when the format was new. Their files still sound the
/// same, and that is why this did not take a new version.
#[test]
fn projects_without_settings_for_instruments_have_the_defaults() {
    let text = text();
    let start = text.find("instrument_params: (").unwrap();
    let end = start + text[start..].find("),").unwrap() + 2;
    let old = format!("{}{}", &text[..start], &text[end..]);
    let project = Project::parse(&old).unwrap();
    let track = &project.arrangement.tracks[1];
    assert_eq!(track.instrument, Some(InstrumentKind::Synth));
    assert_eq!(track.instrument_params, SynthParams::default());
    // The same goes for a single one.
    let project = with("sustain: 0.45,", "").unwrap();
    let params = project.arrangement.tracks[1].instrument_params;
    assert_eq!((params.sustain, params.gain), (0.7, 0.35));
    // Defaults are not written at all, so the other track has none.
    assert_eq!(text.matches("instrument_params").count(), 1);
}

/// Files can be damaged in any way. Whatever comes out of one can be used, or it is an error, but
/// nothing panics.
#[test]
fn no_damage_leads_to_a_panic() {
    const NUMBERS: [&str; 8] = [
        "-1",
        "NaN",
        "inf",
        "1e308",
        "0",
        "18446744073709551615",
        "None",
        "\"",
    ];
    let text = text();
    // Not really random, so that it is the same every time.
    let mut state = 1_u64;
    let mut random = |below: usize| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (state >> 33) as usize % below.max(1)
    };
    let (mut opened, mut refused) = (0, 0);
    for _ in 0..3000 {
        let mut damaged: Vec<char> = text.chars().collect();
        for _ in 0..=random(2) {
            let at = random(damaged.len());
            let end = (at + random(60)).min(damaged.len());
            match random(4) {
                0 => damaged.truncate(at.max(1)),
                1 => drop(damaged.drain(at..end)),
                2 => {
                    let part = damaged[at..end].to_vec();
                    damaged.splice(at..at, part);
                }
                _ => {
                    let is_digit = |place: &usize| damaged[*place].is_ascii_digit();
                    let Some(start) = (at..damaged.len()).find(is_digit) else {
                        continue;
                    };
                    let length = damaged[start..].iter().take_while(|c| c.is_ascii_digit());
                    let end = start + length.count();
                    damaged.splice(start..end, NUMBERS[random(NUMBERS.len())].chars());
                }
            }
        }
        match Project::parse(&damaged.iter().collect::<String>()) {
            Ok(project) => {
                opened += 1;
                assert!(project.arrangement.end_beat().is_finite());
                assert!(project.arrangement.next_clip_id() > 0);
            }
            Err(_) => refused += 1,
        }
    }
    assert!(opened > 100 && refused > 1000, "{opened}, {refused}");
}

/// Until version 0.1.1, there was nothing but MIDI, and no field for it.
#[test]
fn tracks_of_older_projects_listen_to_midi() {
    let mut project = Project::new(Arrangement::default());
    let arrangement = &mut project.arrangement;
    for id in 1..=5 {
        arrangement.add_track(id);
    }
    arrangement.tracks[1].armed = true;
    arrangement.set_instrument(3, Some(InstrumentKind::Synth));
    arrangement.set_instrument(4, Some(InstrumentKind::Synth));
    let text = to_ron(&project).unwrap();
    let is_new = |line: &&str| line.contains("input_source:") || line.contains("monitor:");
    let old: Vec<&str> = text.lines().filter(|line| !is_new(line)).collect();
    assert_eq!(text.lines().count() - old.len(), 10);
    let sources = |text: &str| -> Vec<InputSource> {
        let tracks = Project::parse(text).unwrap().arrangement.tracks;
        assert!(tracks.iter().all(|track| !track.monitor));
        tracks.iter().map(|track| track.input_source).collect()
    };
    use InputSource::{Audio, Midi, None};
    let old = as_version_1(&old.join("\n"));
    assert_eq!(sources(&old), [Audio, Midi, Midi, Midi, Audio]);

    // Newer files say what they mean, even if it is unusual.
    for (track, source) in
        (project.arrangement.tracks.iter_mut()).zip([Audio, None, None, Midi, Midi])
    {
        track.input_source = source;
    }
    project.app_version = "0.4.0".into();
    let text = to_ron(&project).unwrap();
    assert_eq!(sources(&text), [Audio, None, None, Midi, Midi]);
}

/// Files from before version 0.4 have no heights, and those of today only if the user has chosen any.
#[test]
fn heights_of_tracks_are_optional_and_limited() {
    let mut project = Project::new(Arrangement::default());
    for id in 1..=4 {
        project.arrangement.add_track(id);
    }
    let text = to_ron(&project).unwrap();
    assert!(!text.contains("height"));
    assert_eq!(Project::parse(&text).unwrap(), project);

    for (track, height) in project.arrangement.tracks[1..]
        .iter_mut()
        .zip([90.0, 7.0, 9e9])
    {
        track.height = Some(height);
    }
    let text = to_ron(&project).unwrap();
    assert_eq!(text.matches("height: Some(").count(), 3);
    assert!(text.contains("format_version: 2,"));
    let heights = |text: &str| -> Vec<Option<f32>> {
        let tracks = Project::parse(text).unwrap().arrangement.tracks;
        tracks.iter().map(|track| track.height).collect()
    };
    let limited = [None, Some(90.0), Some(30.0), Some(300.0)];
    assert_eq!(heights(&text), limited);
    assert_eq!(heights(&text.replace("Some(90.0)", "Some(NaN)"))[1], None);
}

/// Up to version 0.3, arming and monitoring had a button each.
#[test]
fn opening_a_project_never_turns_monitoring_on() {
    let mut project = Project::new(Arrangement::default());
    use InputSource::{Audio, Midi};
    let saved = [
        (Audio, true, true),
        (Audio, true, false),
        (Audio, false, true),
        (Midi, true, true),
    ];
    for (id, (source, armed, monitor)) in (1..).zip(saved) {
        project.arrangement.add_track(id);
        let track = project.arrangement.track_mut(id).unwrap();
        (track.input_source, track.armed, track.monitor) = (source, armed, monitor);
    }
    let opened = Project::parse(&to_ron(&project).unwrap()).unwrap();
    let tracks = opened.arrangement.tracks.iter();
    let tracks: Vec<_> = tracks.map(|t| (t.armed, t.monitor)).collect();
    let expected = [(true, true), (true, false), (false, false), (true, false)];
    assert_eq!(tracks, expected);
}

#[test]
fn tracks_without_an_input_get_one_in_older_projects() {
    let mut project = Project::new(Arrangement::default());
    use InputSource::{Audio, Midi, None};
    for id in 1..=5 {
        project.arrangement.add_track(id);
    }
    project
        .arrangement
        .set_instrument(2, Some(InstrumentKind::Sampler));
    for (track, source) in
        (project.arrangement.tracks.iter_mut()).zip([None, None, None, Midi, Audio])
    {
        track.input_source = source;
    }
    // The button for monitoring was on, but it did nothing.
    let track = &mut project.arrangement.tracks[2];
    (track.armed, track.monitor) = (true, true);

    let mut open = |version: &str| {
        project.app_version = version.into();
        let text = as_version_1(&to_ron(&project).unwrap());
        let opened = Project::parse(&text).unwrap();
        assert_eq!(opened.format_version, FORMAT_VERSION);
        let tracks = opened.arrangement.tracks;
        assert!(tracks[2].armed && !tracks.iter().any(|track| track.monitors_input()));
        let sources = tracks.iter().map(|track| track.input_source);
        sources.collect::<Vec<_>>()
    };
    for version in ["0.1.1", "0.2.0", "0.3.0", "0.3.17"] {
        assert_eq!(
            open(version),
            [Audio, Midi, Audio, Midi, Audio],
            "{version}"
        );
    }
    // Since then, the user has to choose it.
    for version in ["0.4.0", "0.10.0", "1.0.0", "", "new"] {
        assert_eq!(open(version), [None, None, None, Midi, Audio], "{version}");
    }
}

/// In version 1, a track or bus had a single plugin, and nothing mentioned any slots.
#[test]
fn the_plugin_of_an_older_project_becomes_the_first_effect() {
    let mut project = Project::new(Arrangement::default());
    let arrangement = &mut project.arrangement;
    for id in 1..=3 {
        arrangement.add_track(id);
    }
    arrangement.add_bus(1, "Hall").unwrap();
    let places = [StripId::Track(2), StripId::Bus(1)];
    for (strip, name) in places.into_iter().zip(["Amp", "Reverb"]) {
        arrangement.add_effect(strip, plugin(name)).unwrap();
        let mut lane = AutomationLane::new(AutomationTarget::param(strip, 7));
        lane.add_point(1.0, 0.5).unwrap();
        arrangement.put_lane(lane).unwrap();
    }
    let state = |strip| {
        let data = PluginStateData::Native(vec![1, 2, 3]);
        let manual = Vec::new();
        SavedPluginState::new(strip, &PluginState { data, manual })
    };
    project.plugin_states = places.map(state).to_vec();

    // The same as an older version would have written it.
    let mut old = as_version_1(&to_ron(&project).unwrap());
    old = old.replace("effects: [],", "plugin: None,");
    for name in ["Amp", "Reverb"] {
        let start = old.find("effects: [").unwrap();
        let end = start + old[start..].find("],").unwrap() + 2;
        let descriptor = to_ron(&plugin(name)).unwrap();
        old.replace_range(
            start..end,
            &format!("plugin: Some({}),", descriptor.trim_end()),
        );
    }
    let old: Vec<&str> = old.lines().filter(|line| !line.contains("slot:")).collect();
    let old = old.join("\n");
    assert!(!old.contains("slot") && !old.contains("effects"), "{old}");
    assert_eq!(Project::parse(&old), Ok(project));
}

/// While the program runs, slots say nothing about the order. In a file, they do.
#[test]
fn effects_are_numbered_in_their_order_when_they_are_saved() {
    let folder = TestFolder::new("slots");
    let path = folder.0.join("song.rustudio");
    let mut project = Project::new(Arrangement::default());
    let arrangement = &mut project.arrangement;
    arrangement.add_track(1);
    arrangement.add_bus(1, "Hall").unwrap();
    for strip in [StripId::Track(1), StripId::Bus(1)] {
        for name in ["a", "b", "c", "d"] {
            arrangement.add_effect(strip, plugin(name)).unwrap();
        }
        // The slots are 3, 1, 2 now.
        let place = |slot| PluginPlace::new(strip, slot);
        arrangement.remove_effect(place(0)).unwrap();
        arrangement.move_effect(place(3), 0);
        arrangement.set_bypass(place(1), true);
        for (slot, value) in [(1, 0.1), (2, 0.2), (3, 0.3)] {
            let mut lane = AutomationLane::new(AutomationTarget::param(place(slot), 7));
            lane.add_point(0.0, value).unwrap();
            arrangement.put_lane(lane).unwrap();
            let state = PluginState {
                data: PluginStateData::Params(vec![(7, value)]),
                manual: Vec::new(),
            };
            let saved = SavedPluginState::new(place(slot), &state);
            project.plugin_states.push(saved);
        }
    }
    project.save(&path).unwrap();
    let loaded = Project::load(&path).unwrap();
    for strip in [StripId::Track(1), StripId::Bus(1)] {
        let effects = loaded.arrangement.effects(strip).iter();
        let effects: Vec<_> = effects
            .map(|effect| (effect.slot, &*effect.plugin.name, effect.bypass))
            .collect();
        assert_eq!(effects, [(0, "d", false), (1, "b", true), (2, "c", false)]);
        for (slot, value) in [(0, 0.3), (1, 0.1), (2, 0.2)] {
            let place = PluginPlace::new(strip, slot);
            let lane = loaded.arrangement.lane(AutomationTarget::param(place, 7));
            assert_eq!(lane.unwrap().points[0].value, value);
            let saved = loaded.plugin_state(place).unwrap();
            assert_eq!(saved.params, [(7, value)]);
        }
    }
    // The next time, there is nothing left to change.
    let text = fs::read_to_string(&path).unwrap();
    loaded.save(&path).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
}

#[test]
fn effects_of_a_file_are_checked() {
    let result = with("slot: 1,", "slot: 0,");
    assert!(
        matches!(result, Err(ProjectError::Damaged(_))),
        "{result:?}"
    );
    let mut many = project();
    many.arrangement.tracks[0].effects = (0..9).map(|slot| effect(slot, "x")).collect();
    let result = Project::parse(&to_ron(&many).unwrap());
    let expected = ProjectError::Damaged("an effect is not valid".into());
    assert_eq!(result, Err(expected));
}
