//! Several effects on a track or bus. The test plugins do not sound the same in another order: `mono` makes
//! the sound mono, and `half` halves the right side.

use std::fs;

use rustystudio_core::mixer::MAX_EFFECTS_PER_STRIP;
use rustystudio_core::project::Project;

use super::project_tests::{TestFolder, player_with_plugins};
use super::*;

const RATE: u32 = 8_000;

fn mono() -> PluginDescriptor {
    test_plugin::descriptor::<1>()
}

fn half() -> PluginDescriptor {
    test_plugin::descriptor::<2>()
}

/// A track with a steady sound, and nothing in the way of it.
fn with_sound() -> Fixture {
    let mut fixture = player_with_plugins(&[RATE, 16_000]);
    fixture.player.edit_master(|master| master.limiter = false);
    let samples = vec![0.8; 80_000];
    fixture
        .player
        .add_clip(1, "a.wav".into(), samples, RATE, 0.0)
        .unwrap();
    fixture.settle();
    fixture.play();
    fixture
}

/// The levels of the first track, as parts of what goes in.
fn sides(fixture: &mut Fixture) -> [f32; 2] {
    fixture.settle();
    fixture.send(RtCommand::Seek(0));
    // What was louder before is still falling.
    for _ in 0..400 {
        fixture.run();
    }
    fixture.settle();
    fixture
        .run()
        .levels
        .get(0)
        .map(|level| level / centred(0.8))
}

#[track_caller]
fn assert_sides(fixture: &mut Fixture, expected: [f32; 2]) {
    let sides = sides(fixture);
    let is_near = sides
        .iter()
        .zip(expected)
        .all(|(a, b)| (a - b).abs() < 1e-3);
    assert!(is_near, "{sides:?} is not {expected:?}");
}

fn instances(player: &Player) -> Vec<(PluginPlace, u64)> {
    let plugins = player.plugins.iter();
    plugins
        .map(|(place, plugin)| (*place, plugin.instance))
        .collect()
}

#[test]
fn another_effect_joins_the_first_one() {
    let mut fixture = with_sound();
    let track = OnTrack(1);
    let first = fixture.player.load_plugin(track, &mono()).unwrap();
    assert_sides(&mut fixture, [1.0, 1.0]);
    let second = fixture.player.load_plugin(track, &half()).unwrap();
    assert_eq!((first.slot, second.slot), (0, 1));
    assert_eq!(fixture.player.arrangement().effects(track).len(), 2);
    assert_sides(&mut fixture, [1.0, 0.5]);
    // Each has its own parameters.
    fixture
        .player
        .set_plugin_param(first, GAIN_ID, 0.5)
        .unwrap();
    assert_sides(&mut fixture, [0.5, 0.25]);
    fixture
        .player
        .set_plugin_param(second, GAIN_ID, 0.5)
        .unwrap();
    assert_sides(&mut fixture, [0.25, 0.125]);
    for place in [first, second] {
        fixture
            .player
            .set_plugin_param(place, GAIN_ID, 1.0)
            .unwrap();
    }

    // Moving and bypassing keep the plugins that are there.
    let before = instances(&fixture.player);
    fixture.player.move_effect(second, 0);
    assert_sides(&mut fixture, [0.75, 0.75]);
    fixture.player.bypass_effect(first, true);
    assert_sides(&mut fixture, [1.0, 0.5]);
    fixture.player.bypass_effect(second, true);
    assert_sides(&mut fixture, [1.0, 1.0]);
    fixture.player.bypass_effect(first, false);
    fixture.player.bypass_effect(second, false);
    assert_sides(&mut fixture, [0.75, 0.75]);
    assert_eq!(instances(&fixture.player), before);
    // None of this can be undone, and all of it is saved.
    assert_eq!(fixture.player.undo(), Ok(()));
    assert_eq!(fixture.player.arrangement().effects(track).len(), 2);

    // Unloading one leaves the other one.
    fixture.player.unload_plugin(first).unwrap();
    assert_eq!(instances(&fixture.player), before[1..]);
    assert!(fixture.player.plugin_status(first).is_none());
    assert!(fixture.player.plugin_status(second).is_some());
    fixture.settle();
    assert!(fixture.player.closing.is_empty());
}

#[test]
fn there_is_room_for_a_limited_number_of_effects() {
    let mut fixture = player_with_plugins(&[RATE]);
    let bus_id = fixture.add_bus();
    for strip in [OnTrack(1), OnBus(bus_id)] {
        for _ in 0..MAX_EFFECTS_PER_STRIP {
            fixture.player.load_plugin(strip, &half()).unwrap();
        }
        let before = fixture.player.arrangement().clone();
        let error = fixture.player.load_plugin(strip, &half()).unwrap_err();
        assert_eq!(error, MixerError::TooManyEffects.into());
        assert!(error.to_string().contains("at most 8 effects"), "{error}");
        assert_eq!(*fixture.player.arrangement(), before);
        // There is room again after one is gone.
        fixture
            .player
            .unload_plugin(PluginPlace::new(strip, 3))
            .unwrap();
        let place = fixture.player.load_plugin(strip, &half()).unwrap();
        assert_eq!(place.slot, 8);
    }
    fixture.settle();
    assert_eq!(fixture.player.plugins.len(), 16);
    // All of them go with the bus.
    fixture.player.remove_bus(bus_id);
    for _ in 0..3 {
        fixture.settle();
    }
    assert_eq!(fixture.player.plugins.len(), 8);
    assert!(fixture.player.closing.is_empty() && fixture.player.leaving.is_empty());
}

#[test]
fn a_removed_track_comes_back_with_all_effects() {
    let mut fixture = with_sound();
    let track = OnTrack(1);
    let first = fixture.player.load_plugin(track, &half()).unwrap();
    let second = fixture.player.load_plugin(track, &mono()).unwrap();
    fixture.player.move_effect(second, 0);
    fixture
        .player
        .set_plugin_param(first, GAIN_ID, 0.5)
        .unwrap();
    assert_sides(&mut fixture, [0.5, 0.25]);
    let before = (
        instances(&fixture.player),
        fixture.player.arrangement().clone(),
    );
    let remove = EditCommand::RemoveTrack { track_id: 1 };
    fixture.player.edit(&remove).unwrap();
    assert_eq!(fixture.player.parked.len(), 2);
    assert_eq!(fixture.player.update().len(), 2);
    fixture.settle();
    fixture.player.undo().unwrap();
    let after = (
        instances(&fixture.player),
        fixture.player.arrangement().clone(),
    );
    assert_eq!(after, before);
    assert_sides(&mut fixture, [0.5, 0.25]);
}

#[test]
fn a_chain_is_the_same_after_it_is_opened_again() {
    let folder = TestFolder::new("chain");
    let path = folder.file("song.rustudio");
    let mut fixture = player_with_plugins(&[RATE]);
    let bus_id = fixture.add_bus();
    let mut wanted = Vec::new();
    for strip in [OnTrack(1), OnBus(bus_id)] {
        let places = [half(), mono(), half()]
            .map(|plugin| fixture.player.load_plugin(strip, &plugin).unwrap());
        for (place, gain) in places.into_iter().zip([0.1, 0.2, 0.3]) {
            fixture
                .player
                .set_plugin_param(place, GAIN_ID, gain)
                .unwrap();
        }
        // The same plugin twice, so only the slot tells them apart.
        fixture.player.move_effect(places[2], 0);
        fixture.player.bypass_effect(places[1], true);
        let target = AutomationTarget::param(places[2], GAIN_ID);
        fixture.edit(EditCommand::AddAutomationPoint {
            target,
            beat: 1.0,
            value: 0.7,
        });
        wanted.push((strip, [(0.3, false), (0.1, false), (0.2, true)]));
    }
    fixture.settle();
    fixture
        .with_audio(|player| player.save_project(&path))
        .unwrap();
    // Saving changes nothing about what is open.
    assert_eq!(fixture.player.arrangement().effects(OnTrack(1))[0].slot, 2);

    let mut other = player_with_plugins(&[RATE]);
    let warnings = other
        .with_audio(|player| player.open_project(&path))
        .unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    for (strip, expected) in wanted {
        let effects = other.player.arrangement().effects(strip).to_vec();
        assert_eq!(effects.len(), 3);
        for ((slot, effect), (gain, bypass)) in (0..).zip(effects).zip(expected) {
            assert_eq!((effect.slot, effect.bypass), (slot, bypass));
            let status = other.player.plugin_status(PluginPlace::new(strip, slot));
            let gain_now = status.unwrap().params[0].current;
            assert!(
                (gain_now - gain).abs() < 1e-6,
                "{strip:?} {slot}: {gain_now}"
            );
        }
        let lanes = &other.player.arrangement().automation;
        let first = AutomationTarget::param(strip, GAIN_ID);
        assert!(lanes.iter().any(|lane| lane.target == first));
    }
    assert_eq!(other.player.arrangement().automation.len(), 2);
}

/// Written by version 0.3, with a plugin on a track and a bus.
#[test]
fn an_older_project_has_one_effect_where_it_had_a_plugin() {
    let folder = TestFolder::new("single");
    let path = folder.file("old.rustudio");
    let plugin = |path: &str| {
        format!(
            "Some((format: Clap, id: \"{}\", name: \"Test Gain\", vendor: \"\", version: \"\", \
             path: \"{path}\"))",
            half().id
        )
    };
    let path_of_plugin = half().path.display().to_string();
    let text = format!(
        "(format_version: 1, app_version: \"0.3.0\", saved_at: 0, midi_input: None, \
         arrangement: (bpm: 120.0, time_sig: (4, 4), tracks: [(id: 1, name: \"A\", gain: 1.0, pan: 0.0, \
         mute: false, solo: false, armed: false, input_source: None, monitor: false, instrument: None, \
         plugin: {}, sends: [])], clips: [], midi_clips: [], buses: [(id: 1, name: \"B\", gain_db: 0.0, \
         pan: 0.0, mute: false, solo: false, plugin: {})], automation: [(target: \
         TrackPluginParam(track_id: 1, param_id: {GAIN_ID}), points: [(beat: 0.0, value: 0.5)], \
         enabled: true)], loop_range: None, master: (gain: 1.0, limiter: true), snap: (enabled: true, \
         grid: Quarter)), plugin_states: [(strip: Bus(1), state_method: ParameterSnapshot, state: \"\", \
         params: [({GAIN_ID}, 0.25)])])",
        plugin(&path_of_plugin),
        plugin(&path_of_plugin),
    );
    fs::write(&path, text).unwrap();
    let mut fixture = player_with_plugins(&[RATE]);
    let warnings = fixture
        .with_audio(|player| player.open_project(&path))
        .unwrap();
    // Only about the state that is not there.
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    let arrangement = fixture.player.arrangement();
    for strip in [OnTrack(1), OnBus(1)] {
        let effects = arrangement.effects(strip);
        assert_eq!((effects.len(), effects[0].slot), (1, 0));
    }
    assert_eq!(arrangement.automation.len(), 1);
    let status = fixture.player.plugin_status(OnBus(1)).unwrap();
    assert_eq!(status.params[0].current, 0.25);
    // From now on, it is a project of this version.
    fixture
        .with_audio(|player| player.save_project(&path))
        .unwrap();
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("format_version: 2,")
    );
    assert_eq!(
        Project::load(&path).unwrap().arrangement.tracks[0]
            .effects
            .len(),
        1
    );
}

/// All of them move to another sample rate, or none is left of those that cannot.
#[test]
fn a_chain_moves_to_another_device() {
    let mut fixture = player_with_plugins(&[RATE, 16_000]);
    for plugin in [half(), mono(), half()] {
        fixture.player.load_plugin(OnTrack(1), &plugin).unwrap();
    }
    fixture.settle();
    let before = instances(&fixture.player);
    fixture.switch().unwrap();
    assert_eq!(instances(&fixture.player), before);
    let mut plugins = fixture.player.plugins.values();
    assert!(plugins.all(|plugin| plugin.slot.sample_rate() == 16_000));
}
