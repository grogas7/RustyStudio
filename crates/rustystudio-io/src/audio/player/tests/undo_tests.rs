//! Undoing changes of the mixer, effects and instruments: what comes back, and what goes on meanwhile.

use rustystudio_core::instrument::plugin_param_id;
use rustystudio_core::plugin::test_plugin::LEVEL_ID;

use super::StripId::Instrument as OnInstrument;
use super::project_tests::player_with_plugins;
use super::*;
use crate::audio::player::edits::MAX_PARKED;

const RATE: u32 = 8_000;

fn half() -> PluginDescriptor {
    test_plugin::descriptor::<2>()
}

/// Two tracks with a steady sound each, playing.
fn with_sound() -> Fixture {
    let mut fixture = player_with_plugins(&[RATE, 16_000]);
    fixture.player.edit_master(|master| master.limiter = false);
    for (track_id, level) in [(1, 0.4), (2, 0.1)] {
        let samples = vec![level; 400_000];
        fixture
            .player
            .add_clip(track_id, "a.wav".into(), samples, RATE, 0.0)
            .unwrap();
    }
    fixture.player.clear_history();
    fixture.play();
    fixture.settle();
    fixture
}

fn peak(fixture: &mut Fixture) -> f32 {
    fixture.settle();
    fixture.run().peak
}

fn value(fixture: &mut Fixture, place: PluginPlace) -> f64 {
    let status = fixture.player.plugin_status(place).unwrap();
    status.params[0].current
}

fn instance(fixture: &Fixture, place: PluginPlace) -> Option<u64> {
    let plugin = fixture.player.plugins.get(&place);
    plugin.map(|plugin| plugin.instance)
}

fn undo(fixture: &mut Fixture) {
    fixture.player.undo().unwrap();
}

fn redo(fixture: &mut Fixture) {
    fixture.player.redo().unwrap();
}

#[test]
fn unloading_an_effect_can_be_undone_with_its_settings() {
    let mut fixture = with_sound();
    let place = fixture.player.load_plugin(OnTrack(1), &half()).unwrap();
    fixture
        .player
        .set_plugin_param(place, GAIN_ID, 0.5)
        .unwrap();
    let target = AutomationTarget::param(place, GAIN_ID);
    fixture.edit(point(target, 64.0, 0.5));
    let expected = centred(0.2 + 0.1);
    assert_near(peak(&mut fixture), expected);
    let before = (
        fixture.player.arrangement().clone(),
        instance(&fixture, place),
    );

    for _ in 0..2 {
        fixture.player.changed_plugins.clear();
        fixture.player.unload_plugin(place).unwrap();
        assert_near(peak(&mut fixture), centred(0.5));
        assert!(fixture.player.arrangement().automation.is_empty());
        assert!(fixture.player.plugin_status(place).is_none());

        fixture.player.changed_plugins.clear();
        undo(&mut fixture);
        // The UI gets to know that it is there again.
        assert_eq!(fixture.player.update(), [place]);
        // The same plugin, which has never been restarted.
        let after = (
            fixture.player.arrangement().clone(),
            instance(&fixture, place),
        );
        assert_eq!(after, before);
        assert_near(peak(&mut fixture), expected);
        assert_eq!(value(&mut fixture, place), 0.5);
    }
    redo_and_undo_before_the_audio_thread_sees_it(&mut fixture, place, expected);

    // The whole way back and forth.
    for _ in 0..3 {
        undo(&mut fixture);
    }
    assert_eq!(fixture.player.history(), (false, true));
    assert!(fixture.player.arrangement().tracks[0].effects.is_empty());
    assert_near(peak(&mut fixture), centred(0.5));
    for _ in 0..3 {
        redo(&mut fixture);
    }
    assert_near(peak(&mut fixture), expected);
    assert_eq!(instance(&fixture, place), before.1);

    // Nobody needs it once it cannot come back any more.
    for _ in 0..3 {
        undo(&mut fixture);
    }
    fixture.edit(EditCommand::SetBpm { bpm: 90.0 });
    fixture.settle();
    let player = &fixture.player;
    assert!(player.parked.is_empty() && player.closing.is_empty() && player.plugins.is_empty());
}

fn redo_and_undo_before_the_audio_thread_sees_it(
    fixture: &mut Fixture,
    place: PluginPlace,
    expected: f32,
) {
    for _ in 0..5 {
        redo(fixture);
        undo(fixture);
    }
    assert!(instance(fixture, place).is_some());
    assert_near(peak(fixture), expected);
}

/// The slot of the first one is not free for another one, or undoing would mix them up.
#[test]
fn plugins_at_the_same_place_are_not_mixed_up() {
    let mut fixture = with_sound();
    let first = fixture.player.load_plugin(OnTrack(1), &half()).unwrap();
    fixture
        .player
        .set_plugin_param(first, GAIN_ID, 0.5)
        .unwrap();
    fixture.player.unload_plugin(first).unwrap();
    let second = fixture.player.load_plugin(OnTrack(1), &half()).unwrap();
    assert_ne!(first, second);
    fixture
        .player
        .set_plugin_param(second, GAIN_ID, 0.25)
        .unwrap();
    assert_near(peak(&mut fixture), centred(0.1 + 0.1));
    let steps = [0.5, 0.5, 0.3, 0.5, 0.5];
    for expected in steps {
        undo(&mut fixture);
        assert_near(peak(&mut fixture), centred(expected));
    }
    for expected in [0.5, 0.3, 0.5, 0.5, 0.2] {
        redo(&mut fixture);
        assert_near(peak(&mut fixture), centred(expected));
    }
}

/// A project knows nothing about the plugins that were there before it was opened, but about those that were
/// unloaded since then.
#[test]
fn slots_are_not_used_again_after_opening_a_project() {
    let mut fixture = with_sound();
    let first = fixture.player.load_plugin(OnTrack(1), &half()).unwrap();
    let second = fixture.player.load_plugin(OnTrack(1), &half()).unwrap();
    let set = |fixture: &mut Fixture, place, value| {
        let player = &mut fixture.player;
        player.set_plugin_param(place, GAIN_ID, value).unwrap();
    };
    set(&mut fixture, second, 0.5);
    fixture.player.clear_history();
    fixture.player.next_slots.clear();

    fixture.player.unload_plugin(second).unwrap();
    let third = fixture.player.load_plugin(OnTrack(1), &half()).unwrap();
    assert!(third != first && third != second);
    set(&mut fixture, third, 0.25);
    assert_near(peak(&mut fixture), centred(0.2));
    for expected in [0.5, 0.5, 0.3] {
        undo(&mut fixture);
        assert_near(peak(&mut fixture), centred(expected));
    }
    assert!(!fixture.player.history().0);
}

#[test]
fn a_removed_bus_comes_back_with_everything() {
    let mut fixture = with_sound();
    let other = fixture.player.add_bus("").unwrap();
    let bus_id = fixture.add_bus();
    let place = fixture.player.load_plugin(OnBus(bus_id), &half()).unwrap();
    fixture
        .player
        .set_plugin_param(place, GAIN_ID, 0.5)
        .unwrap();
    fixture.edit(point(AutomationTarget::BusGain(bus_id), 64.0, 0.0));
    let (with_bus, without) = (centred(0.5 + 0.2), centred(0.5));
    assert_near(peak(&mut fixture), with_bus);
    let before = fixture.player.arrangement().clone();
    let plugin = instance(&fixture, place);

    fixture.player.remove_bus(bus_id);
    fixture.player.remove_bus(other);
    assert_near(peak(&mut fixture), without);
    undo(&mut fixture);
    undo(&mut fixture);
    assert_eq!(fixture.player.arrangement(), &before);
    assert_near(peak(&mut fixture), with_bus);
    assert_eq!(
        (instance(&fixture, place), value(&mut fixture, place)),
        (plugin, 0.5)
    );

    // Before the audio thread gets to see any of it. The bus is never there twice.
    for _ in 0..3 {
        redo(&mut fixture);
        undo(&mut fixture);
        fixture.render();
        assert_eq!(fixture.run().bus_count, 2);
    }
    assert_near(peak(&mut fixture), with_bus);
    // It fades as before.
    let mut sound = fixture.render();
    redo(&mut fixture);
    for _ in 0..3 {
        sound.extend(fixture.render());
        fixture.player.update();
    }
    assert!(largest_step(&sound) < 0.01);
    assert_near(*sound.last().unwrap(), without);
    undo(&mut fixture);

    // All the way back, the bus was not there.
    while fixture.player.history().0 {
        undo(&mut fixture);
    }
    assert!(fixture.player.arrangement().buses.is_empty());
    assert_near(peak(&mut fixture), without);
    assert!(fixture.player.leaving.is_empty());
}

#[test]
fn settings_of_the_mixer_can_be_undone_and_are_heard() {
    let mut fixture = with_sound();
    let edits = [
        (
            MixerEdit::SetTrackGain {
                track_id: 1,
                gain: 0.5,
            },
            0.3,
        ),
        (
            MixerEdit::SetTrackMute {
                track_id: 2,
                mute: true,
            },
            0.2,
        ),
        (
            MixerEdit::SetTrackSolo {
                track_id: 2,
                solo: true,
            },
            0.0,
        ),
        (MixerEdit::SetMasterGain { gain: 0.5 }, 0.0),
        (
            MixerEdit::SetTrackMute {
                track_id: 2,
                mute: false,
            },
            0.05,
        ),
    ];
    let mut expected = vec![0.5];
    for (edit, level) in edits {
        fixture.player.mix(edit);
        assert_near(peak(&mut fixture), centred(level));
        expected.push(level);
    }
    for level in expected.iter().rev().skip(1) {
        undo(&mut fixture);
        assert_near(peak(&mut fixture), centred(*level));
    }
    for level in &expected[1..] {
        redo(&mut fixture);
        assert_near(peak(&mut fixture), centred(*level));
    }
}

/// One instrument after the other has been on the same track.
#[test]
fn every_instrument_comes_back_as_it_was() {
    let mut fixture = player_with_plugins(&[RATE]);
    let instrument = test_plugin::instrument_descriptor();
    let place = PluginPlace::from(OnInstrument(1));
    let kinds = |fixture: &Fixture| fixture.player.arrangement().tracks[0].instrument;
    fixture.add_synth(1, false);
    fixture
        .player
        .set_instrument_param(1, CUTOFF, 440.0)
        .unwrap();
    let mut states = vec![fixture.player.arrangement().clone()];
    let mut plugins = vec![None];
    for level in [0.25, 0.75] {
        fixture
            .player
            .set_instrument_plugin(1, &instrument)
            .unwrap();
        fixture
            .player
            .set_plugin_param(place, LEVEL_ID, level)
            .unwrap();
        fixture.settle();
        states.push(fixture.player.arrangement().clone());
        plugins.push(instance(&fixture, place));
    }
    fixture
        .player
        .set_instrument(1, Some(InstrumentKind::Sampler))
        .unwrap();
    fixture.settle();
    assert_eq!(fixture.player.parked.len(), 2);
    assert!(fixture.player.plugins.is_empty());

    undo(&mut fixture);
    fixture.settle();
    assert_eq!(fixture.player.arrangement(), &states[2]);
    assert_eq!(instance(&fixture, place), plugins[2]);
    let level = |fixture: &mut Fixture| {
        let params = fixture.player.plugin_status(place).unwrap().params;
        params.iter().find(|p| p.id == LEVEL_ID).unwrap().current
    };
    assert_eq!(level(&mut fixture), 0.75);
    undo(&mut fixture);
    undo(&mut fixture);
    fixture.settle();
    assert_eq!(fixture.player.arrangement(), &states[1]);
    assert_eq!(instance(&fixture, place), plugins[1]);
    assert_eq!(level(&mut fixture), 0.25);
    undo(&mut fixture);
    undo(&mut fixture);
    fixture.settle();
    assert_eq!(fixture.player.arrangement(), &states[0]);
    assert_eq!(kinds(&fixture), Some(InstrumentKind::Synth));
    for _ in 0..5 {
        redo(&mut fixture);
    }
    assert_eq!(kinds(&fixture), Some(InstrumentKind::Sampler));
    fixture.settle();
    assert!(fixture.player.leaving.is_empty());
}

/// Some plugins take a lot of memory, so not all of them can stay loaded.
#[test]
fn many_unloaded_plugins_are_shut_down_but_still_come_back() {
    let mut fixture = with_sound();
    let mut places = Vec::new();
    for index in 0..MAX_PARKED + 3 {
        let place = fixture.player.load_plugin(OnTrack(1), &half()).unwrap();
        let gain = (index + 1) as f64 / 100.0;
        fixture
            .player
            .set_plugin_param(place, GAIN_ID, gain)
            .unwrap();
        fixture.settle();
        fixture.player.unload_plugin(place).unwrap();
        fixture.settle();
        places.push(place);
    }
    assert_eq!(fixture.player.parked.len(), MAX_PARKED);
    // The oldest ones.
    let away: Vec<PluginPlace> = fixture.player.put_away.keys().copied().collect();
    assert_eq!(away, places[..3]);
    assert!(fixture.player.closing.is_empty());

    for (index, place) in places.iter().enumerate().skip(1).rev() {
        undo(&mut fixture);
        assert!((value(&mut fixture, *place) - (index + 1) as f64 / 100.0).abs() < 1e-6);
        let gain = (index + 1) as f32 / 100.0;
        assert_near(peak(&mut fixture), centred(0.4 * gain + 0.1));
        undo(&mut fixture);
        undo(&mut fixture);
    }
    assert!(fixture.player.take_problem().is_none());

    // The last one cannot be loaded any more, which does not get in the way of the rest.
    fixture.player.load_plugin = Box::new(|_, _, _| Err(PluginError::LoadFailed("gone".into())));
    fixture.player.update();
    undo(&mut fixture);
    let problem = fixture.player.take_problem().unwrap().to_string();
    assert!(
        problem.contains("Test Gain could not be restored"),
        "{problem}"
    );
    assert!(fixture.player.arrangement().tracks[0].effects.is_empty());
    assert_eq!(fixture.player.update(), [places[0]]);
    assert!(!fixture.player.history().0);
    while fixture.player.history().1 {
        redo(&mut fixture);
    }
    assert_near(peak(&mut fixture), centred(0.5));
}

/// Old steps are forgotten, together with what only they could bring back.
#[test]
fn the_history_does_not_keep_plugins_forever() {
    let mut fixture = with_sound();
    let place = fixture.player.load_plugin(OnTrack(1), &half()).unwrap();
    fixture.player.unload_plugin(place).unwrap();
    for index in 0..UndoStack::CAPACITY {
        let gain = index as f32 / 1_000.0;
        fixture.player.mix(MixerEdit::SetMasterGain { gain });
        fixture.player.update();
        fixture.run();
    }
    fixture.settle();
    assert!(fixture.player.parked.is_empty() && fixture.player.closing.is_empty());
}

/// Neither notes nor plugins notice that something about a parameter is undone.
#[test]
fn undoing_parameters_does_not_cut_notes() {
    let mut reference = playing_two_notes();
    let mut fixture = playing_two_notes();
    let changes = [
        MixerEdit::SetTrackGain {
            track_id: 1,
            gain: 0.5,
        },
        MixerEdit::SetTrackPan {
            track_id: 2,
            pan: 0.5,
        },
        MixerEdit::SetInstrumentParam {
            track_id: 1,
            param_id: CUTOFF,
            value: 300.0,
        },
        MixerEdit::SetBusGain {
            bus_id: 1,
            gain_db: -6.0,
        },
        MixerEdit::SetMasterGain { gain: 0.5 },
        MixerEdit::SetSend {
            track_id: 1,
            bus_id: 1,
            level_db: -6.0,
            enabled: true,
        },
    ];
    let instruments = |fixture: &Fixture| -> Vec<u64> {
        let instruments = fixture.player.instruments.values();
        instruments.map(|instrument| instrument.instance).collect()
    };
    let before = instruments(&fixture);
    let count = changes.len();
    for edit in changes {
        fixture.player.mix(edit);
        for fixture in [&mut fixture, &mut reference] {
            fixture.settle();
        }
    }
    for _ in 0..count {
        undo(&mut fixture);
        for fixture in [&mut fixture, &mut reference] {
            fixture.settle();
        }
    }
    for _ in 0..20 {
        fixture.settle();
        reference.settle();
    }
    // Everything is as if nothing had happened, and a note that was cut would be silent by now.
    for (sound, expected) in fixture
        .render_sides()
        .iter()
        .zip(reference.render_sides().iter())
    {
        assert!(rms(expected) > 0.01);
        assert!(louder(sound, expected).abs() < 0.05);
    }
    assert_eq!(instruments(&fixture), before);
}

/// Such a parameter is known to the audio thread only, which has to get the value that the user has set.
#[test]
fn parameters_of_plugins_return_to_what_the_user_has_set() {
    let mut fixture = player_with_plugins(&[RATE]);
    let instrument = test_plugin::instrument_descriptor();
    fixture
        .player
        .set_instrument_plugin(1, &instrument)
        .unwrap();
    let effect = fixture.player.load_plugin(OnTrack(1), &half()).unwrap();
    // The level is the second one in the plugin's own order.
    let level = AutomationTarget::InstrumentParam {
        track_id: 1,
        param_id: plugin_param_id(1).unwrap(),
    };
    let places = [
        (OnInstrument(1).into(), LEVEL_ID, level),
        (effect, GAIN_ID, AutomationTarget::param(effect, GAIN_ID)),
    ];
    for (place, param_id, target) in places {
        let now = |fixture: &mut Fixture| {
            fixture.settle();
            let params = fixture.player.plugin_status(place).unwrap().params;
            params.iter().find(|p| p.id == param_id).unwrap().current
        };
        let set = |fixture: &mut Fixture, value| {
            let player = &mut fixture.player;
            player.set_plugin_param(place, param_id, value).unwrap();
        };
        let initial = now(&mut fixture);
        // Faster than the plugin gets to know about the first one.
        set(&mut fixture, 0.25);
        set(&mut fixture, 0.75);
        assert_eq!(now(&mut fixture), 0.75);
        undo(&mut fixture);
        assert_eq!(now(&mut fixture), 0.25);
        let changed = (place, param_id, 0.25);
        assert_eq!(fixture.player.take_changed_params().last(), Some(&changed));

        fixture.edit(point(target, 0.0, 0.5));
        fixture.play();
        assert_eq!(now(&mut fixture), 0.5);
        set(&mut fixture, 1.0);
        assert_eq!(now(&mut fixture), 0.5);
        undo(&mut fixture);
        fixture.send(RtCommand::Stop);
        assert_eq!(now(&mut fixture), 0.25);
        undo(&mut fixture);
        undo(&mut fixture);
        assert_eq!(now(&mut fixture), initial);
    }
    // One that does not exist is an error, and no step.
    let before = fixture.player.history();
    let result = fixture.player.set_plugin_param(effect, 99, 0.5);
    assert_eq!(result, Err(PluginError::UnknownParameter(99).into()));
    assert_eq!(fixture.player.history(), before);
}

/// The instrument decides whether the track gets MIDI, also when it comes back or goes.
#[test]
fn undoing_ends_notes_that_are_being_recorded() {
    let mut fixture = player(&[RATE]);
    fixture.add_synth(1, true);
    fixture.player.start_recording().unwrap();
    fixture.run_to(1.0);
    fixture.inject(&[on(60, 100)]);
    fixture.run_to(2.0);
    undo(&mut fixture);
    assert!(!fixture.player.arrangement().tracks[0].takes_midi());
    fixture.run_to(4.0);
    fixture.send(RtCommand::StopRecord);
    let (start, length, notes) = fixture.recorded();
    assert_eq!((start, length.round()), (0.0, 4.0));
    let [(60, 100, note_start, note_length)] = notes[..] else {
        panic!("{notes:?}");
    };
    assert!((note_start - 1.0).abs() < 0.05 && (note_length - 1.0).abs() < 0.05);
}

/// What the UI sends while the user drags a control.
fn drag(fixture: &mut Fixture, target: AutomationTarget, edits: &[EditCommand]) {
    fixture.player.touch(target, false);
    for edit in edits {
        fixture.edit(edit.clone());
        fixture.run();
        fixture.player.update();
    }
    fixture.player.release();
}

fn gain(track_id: u64, gain: f32) -> EditCommand {
    MixerEdit::SetTrackGain { track_id, gain }.into()
}

#[test]
fn a_drag_is_heard_at_once_and_becomes_one_step() {
    let mut fixture = with_sound();
    let target = AutomationTarget::TrackGain(1);
    fixture.player.touch(target, false);
    for step in 1..=20 {
        fixture.edit(gain(1, 1.0 - step as f32 / 40.0));
        assert_near(
            peak(&mut fixture),
            centred(0.4 * (1.0 - step as f32 / 40.0) + 0.1),
        );
        // The buttons know that there is something to undo.
        assert_eq!(fixture.player.history(), (true, false));
        assert!(!fixture.player.history.can_undo());
    }
    fixture.player.release();
    undo(&mut fixture);
    assert_near(peak(&mut fixture), centred(0.5));
    assert_eq!(fixture.player.history(), (false, true));
    redo(&mut fixture);
    assert_near(peak(&mut fixture), centred(0.3));

    // Back to where it was: there is nothing to undo, and what was undone can still be repeated.
    undo(&mut fixture);
    drag(&mut fixture, target, &[gain(1, 0.5), gain(1, 1.0)]);
    assert_eq!(fixture.player.history(), (false, true));
    // Touching alone does not change anything either.
    drag(&mut fixture, target, &[]);
    assert_eq!(fixture.player.history(), (false, true));
}

/// Every parameter that has a fader or a slider.
#[test]
fn drags_of_all_kinds_become_one_step() {
    let mut fixture = player_with_plugins(&[RATE]);
    let bus_id = fixture.add_bus();
    fixture.add_synth(2, false);
    let place = fixture.player.load_plugin(OnTrack(1), &half()).unwrap();
    fixture.settle();
    fixture.player.clear_history();
    let (track_id, param_id) = (1, CUTOFF);
    type Change = fn(f32) -> MixerEdit;
    let changes: [(AutomationTarget, Change); 7] = [
        (AutomationTarget::MasterGain, |part| {
            MixerEdit::SetMasterGain { gain: part }
        }),
        (AutomationTarget::TrackGain(1), |part| {
            MixerEdit::SetTrackGain {
                track_id: 1,
                gain: part,
            }
        }),
        (AutomationTarget::TrackPan(1), |part| {
            MixerEdit::SetTrackPan {
                track_id: 1,
                pan: part,
            }
        }),
        (AutomationTarget::BusGain(1), |part| MixerEdit::SetBusGain {
            bus_id: 1,
            gain_db: -part,
        }),
        (AutomationTarget::BusPan(1), |part| MixerEdit::SetBusPan {
            bus_id: 1,
            pan: part,
        }),
        (
            AutomationTarget::TrackSendLevel { track_id, bus_id },
            |part| MixerEdit::SetSend {
                track_id: 1,
                bus_id: 1,
                level_db: -part,
                enabled: true,
            },
        ),
        (
            AutomationTarget::InstrumentParam {
                track_id: 2,
                param_id,
            },
            |part| MixerEdit::SetInstrumentParam {
                track_id: 2,
                param_id: CUTOFF,
                value: f64::from(part) * 1_000.0,
            },
        ),
    ];
    let mut states = vec![fixture.player.arrangement().clone()];
    for (target, change) in changes {
        let edits = [0.9, 0.7, 0.5].map(|part| change(part).into());
        drag(&mut fixture, target, &edits);
        states.push(fixture.player.arrangement().clone());
    }
    // A plugin, whose values are not in the arrangement.
    fixture
        .player
        .touch(AutomationTarget::param(place, GAIN_ID), false);
    for value in [0.9, 0.7, 0.5] {
        fixture
            .player
            .set_plugin_param(place, GAIN_ID, value)
            .unwrap();
        fixture.settle();
    }
    fixture.player.release();

    for _ in 0..2 {
        undo(&mut fixture);
        fixture.settle();
        assert_eq!(value(&mut fixture, place), 1.0);
        for state in states.iter().rev().skip(1) {
            undo(&mut fixture);
            assert_eq!(fixture.player.arrangement(), state);
        }
        assert!(!fixture.player.history().0);
        for state in &states[1..] {
            redo(&mut fixture);
            assert_eq!(fixture.player.arrangement(), state);
        }
        // To the last value, not the first one.
        redo(&mut fixture);
        fixture.settle();
        assert_eq!(value(&mut fixture, place), 0.5);
        assert!(!fixture.player.history().1);
    }
}

/// The history stays in order, whatever happens while the user holds a fader.
#[test]
fn other_changes_during_a_drag_are_steps_of_their_own() {
    let mut fixture = with_sound();
    let gains = |fixture: &Fixture| {
        let tracks = &fixture.player.arrangement().tracks;
        [tracks[0].gain, tracks[1].gain]
    };
    fixture.player.touch(AutomationTarget::TrackGain(1), false);
    fixture.edit(gain(1, 0.9));
    fixture.edit(gain(1, 0.8));
    // By a key, or something else that takes no pointer.
    fixture.edit(gain(2, 0.5));
    fixture.edit(gain(1, 0.7));
    undo(&mut fixture);
    assert_eq!(gains(&fixture), [0.8, 0.5]);
    // The user is still dragging.
    fixture.edit(gain(1, 0.6));
    fixture.edit(gain(1, 0.4));
    fixture.player.release();
    for expected in [[0.8, 0.5], [0.8, 1.0], [1.0, 1.0]] {
        undo(&mut fixture);
        assert_eq!(gains(&fixture), expected);
    }
    assert_eq!(fixture.player.history(), (false, true));

    // What it is about goes away in the middle of it.
    fixture.player.touch(AutomationTarget::TrackGain(1), false);
    fixture.edit(gain(1, 0.3));
    fixture.edit(EditCommand::RemoveTrack { track_id: 1 });
    assert_eq!(fixture.player.change(&gain(1, 0.2)), Ok(()));
    fixture.player.release();
    undo(&mut fixture);
    assert_eq!(gains(&fixture)[0], 0.3);
    undo(&mut fixture);
    assert_eq!(gains(&fixture)[0], 1.0);

    // Another control is touched although nobody has let go of the first one.
    fixture.player.touch(AutomationTarget::TrackGain(1), false);
    fixture.edit(gain(1, 0.3));
    fixture.player.touch(AutomationTarget::TrackGain(2), false);
    fixture.edit(gain(2, 0.3));
    fixture.player.release();
    undo(&mut fixture);
    assert_eq!(gains(&fixture), [0.3, 1.0]);
}

/// The second click of a double click resets what the first one has changed.
#[test]
fn a_movement_can_go_on_with_the_last_step() {
    let mut fixture = with_sound();
    let target = AutomationTarget::TrackGain(1);
    fixture.edit(gain(1, 0.25));
    fixture.edit(gain(1, 0.7));
    fixture.player.touch(target, true);
    fixture.edit(gain(1, 1.0));
    fixture.player.release();
    undo(&mut fixture);
    assert_eq!(fixture.player.arrangement().tracks[0].gain, 0.25);
    redo(&mut fixture);
    // The last step is about something else.
    fixture.edit(gain(2, 0.5));
    fixture.player.touch(target, true);
    fixture.edit(gain(1, 0.1));
    fixture.player.release();
    undo(&mut fixture);
    let tracks = &fixture.player.arrangement().tracks;
    assert_eq!([tracks[0].gain, tracks[1].gain], [1.0, 0.5]);
}

/// Another project has nothing to do with what the user holds.
#[test]
fn a_drag_ends_with_its_project() {
    let mut fixture = with_sound();
    fixture.player.touch(AutomationTarget::TrackGain(1), false);
    fixture.edit(gain(1, 0.3));
    fixture.with_audio(Player::new_project);
    assert_eq!(fixture.player.history(), (false, false));
    fixture.edit(gain(1, 0.4));
    fixture.player.release();
    undo(&mut fixture);
    assert_eq!(fixture.player.arrangement().tracks[0].gain, 1.0);
    assert_eq!(fixture.player.history(), (false, true));
}
