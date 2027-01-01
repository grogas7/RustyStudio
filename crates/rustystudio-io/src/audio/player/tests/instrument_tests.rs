//! Plugins as instruments, with a device that does not exist. The test instruments play the velocity of
//! every key that is down as a constant level, so each frame tells which notes there are.

use std::fs;

use rustystudio_core::instrument::plugin_param_id;
use rustystudio_core::plugin::test_plugin::{LEVEL_ID, TONE_ID};
use rustystudio_core::project::{Project, StateMethod};

use super::StripId::Instrument as OnInstrument;
use super::project_tests::{TestFolder, player_with_plugins};
use super::*;

const RATE: u32 = 8_000;
/// A beat at 120 bpm.
const BEAT: usize = 4_000;

/// The level of a key at full velocity, on the left side in the centre.
fn level(value: f32) -> f32 {
    centred(value)
}

fn instruments() -> Vec<PluginDescriptor> {
    let clap = test_plugin::instrument_descriptor();
    #[cfg(windows)]
    let all = vec![clap, vst3_test_plugin::instrument_descriptor()];
    #[cfg(not(windows))]
    let all = vec![clap];
    all
}

/// A track with a plugin that plays a note from beat 1 to 2, exactly, and one from 3 to 7. The clips
/// have the ID 1.
fn with_instrument(descriptor: &PluginDescriptor) -> Fixture {
    let mut fixture = player_with_plugins(&[RATE, 16_000]);
    let player = &mut fixture.player;
    player.edit_master(|master| master.limiter = false);
    player.set_instrument_plugin(1, descriptor).unwrap();
    fixture.edit(EditCommand::AddMidiClip {
        track_id: 1,
        start_beat: 0.0,
        length_beats: 8.0,
        name: String::new(),
    });
    for (start_beat, length_beats) in [(1.0, 1.0), (3.0, 4.0)] {
        fixture.edit(EditCommand::AddNote {
            clip_id: 1,
            note: MidiNote {
                pitch: 60,
                velocity: 127,
                start_beat,
                length_beats,
                channel: 0,
            },
        });
    }
    fixture.settle();
    fixture
}

/// The level at full velocity without anybody having touched the parameters.
fn full(fixture: &mut Fixture) -> f32 {
    let status = fixture.player.plugin_status(OnInstrument(1)).unwrap();
    let named = |name| status.params.iter().find(|param| param.name == name);
    named("Level").or(named("Gain")).unwrap().current as f32
}

fn last(fixture: &mut Fixture) -> f32 {
    fixture.render()[99]
}

fn target(place: usize) -> AutomationTarget {
    AutomationTarget::InstrumentParam {
        track_id: 1,
        param_id: plugin_param_id(place).unwrap(),
    }
}

fn point(target: AutomationTarget, beat: f64, value: f64) -> EditCommand {
    EditCommand::AddAutomationPoint {
        target,
        beat,
        value,
    }
}

#[test]
fn notes_of_clips_reach_the_plugin_at_their_sample() {
    for descriptor in instruments() {
        let mut fixture = with_instrument(&descriptor);
        let track = &fixture.player.arrangement().tracks[0];
        assert_eq!(track.instrument, Some(InstrumentKind::Plugin));
        assert_eq!(track.instrument_name(), Some("Test Instrument"));
        assert_eq!(track.input_source, InputSource::Midi);
        let full = level(full(&mut fixture));
        // So that nothing falls on the beginning of a block.
        fixture.send(RtCommand::Seek(37));
        fixture.play();
        let mut sound = Vec::new();
        while sound.len() < 2 * BEAT + 500 {
            sound.extend(fixture.render());
        }
        for (frame, value) in sound.iter().enumerate() {
            let plays = (BEAT..2 * BEAT).contains(&(frame + 37));
            assert_near(*value, if plays { full } else { 0.0 });
        }
    }
}

/// Each of these ends the note, whose own end is far away.
#[test]
fn notes_end_when_playback_does_not_go_on() {
    type Change = fn(&mut Fixture);
    let changes: [Change; 6] = [
        |f| f.send(RtCommand::Stop),
        |f| f.send(RtCommand::Pause),
        |f| f.send(RtCommand::Seek(0)),
        |f| f.edit(EditCommand::DeleteClips { ids: vec![1] }),
        |f| f.edit(EditCommand::SetBpm { bpm: 60.0 }),
        |f| f.player.set_instrument(1, None).unwrap(),
    ];
    for descriptor in instruments() {
        for (index, change) in changes.iter().enumerate() {
            let mut fixture = with_instrument(&descriptor);
            fixture.play();
            fixture.run_to(3.5);
            assert!(last(&mut fixture) > 0.1);
            change(&mut fixture);
            fixture.settle();
            assert_eq!(last(&mut fixture), 0.0, "{index}");
        }
    }
    // The end of a loop, in the middle of a block.
    let mut fixture = with_instrument(&test_plugin::instrument_descriptor());
    fixture.edit(EditCommand::SetLoopRange {
        start: 0.0,
        end: 3.51,
    });
    fixture.settle();
    fixture.send(RtCommand::SetLoop(true));
    fixture.play();
    fixture.run_to(3.5);
    let block = fixture.render();
    assert!(block[0] > 0.1 && block[99] == 0.0, "{block:?}");
}

#[test]
fn nothing_else_cuts_a_note() {
    for descriptor in instruments() {
        let mut fixture = with_instrument(&descriptor);
        fixture.play();
        fixture.run_to(3.5);
        let level = last(&mut fixture);
        assert!(level > 0.1);
        for step in 0..20 {
            let part = step as f32 / 20.0;
            fixture.player.edit_track(2, |track| track.set_gain(part));
            fixture.player.add_track().unwrap();
            fixture.player.undo().unwrap();
            fixture.player.edit_bus(1, |bus| bus.set_pan(part));
            assert_near(last(&mut fixture), level);
            fixture.player.update();
        }
        let id = fixture
            .player
            .plugin_status(OnInstrument(1))
            .unwrap()
            .params;
        let id = id
            .iter()
            .find(|p| p.name != "Tone" && p.name != "Mode")
            .unwrap()
            .id;
        let player = &mut fixture.player;
        player.set_plugin_param(OnInstrument(1), id, 0.25).unwrap();
        assert_near(last(&mut fixture), self::level(0.25));
    }
}

#[test]
fn live_notes_are_played_from_the_next_block_on() {
    let mut fixture = with_instrument(&test_plugin::instrument_descriptor());
    fixture.player.arm_track(1, true).unwrap();
    fixture.settle();
    fixture.inject(&[on(60, 127), on(64, 127)]);
    assert_eq!(fixture.render(), [level(1.0); 100]);
    fixture.inject(&[off(60)]);
    assert_eq!(fixture.render(), [level(0.5); 100]);
    // Disarming only lets go of the keys that are down.
    fixture.player.arm_track(1, false).unwrap();
    fixture.settle();
    assert_eq!(last(&mut fixture), 0.0);
}

#[test]
fn instruments_take_the_place_of_each_other() {
    let mut fixture = with_instrument(&test_plugin::instrument_descriptor());
    fixture.play();
    fixture.run_to(3.5);
    let before = last(&mut fixture);
    // Fades out instead of breaking off, and is closed afterwards.
    fixture
        .player
        .set_instrument(1, Some(InstrumentKind::Synth))
        .unwrap();
    let mut fade = vec![before];
    fade.extend(fixture.render());
    assert!(largest_step(&fade) < 0.01, "{}", largest_step(&fade));
    fixture.settle();
    let player = &fixture.player;
    assert!(player.plugins.is_empty() && player.closing.is_empty() && player.leaving.is_empty());
    assert_eq!(player.arrangement().tracks[0].instrument_plugin, None);

    for (index, descriptor) in instruments().iter().cycle().take(4).enumerate() {
        fixture.player.set_instrument_plugin(1, descriptor).unwrap();
        fixture.settle();
        fixture.send(RtCommand::Seek(3 * BEAT as u64));
        fixture.run();
        assert!(last(&mut fixture) > 0.1, "{index}");
        let player = &fixture.player;
        assert_eq!((player.plugins.len(), player.closing.len()), (1, 0));
        assert!(player.instruments.is_empty());
    }
    fixture.player.set_instrument(1, None).unwrap();
    fixture.settle();
    assert!(fixture.player.plugins.is_empty() && fixture.player.closing.is_empty());
    assert_eq!(fixture.run().peak, 0.0);
}

#[test]
fn effects_and_instruments_have_their_own_places() {
    let mut fixture = with_instrument(&test_plugin::instrument_descriptor());
    let player = &mut fixture.player;
    let before = player.arrangement().clone();
    let (effect, instrument) = (
        test_plugin::descriptor::<2>(),
        test_plugin::instrument_descriptor(),
    );
    let wrong = |is_instrument| {
        let error = PluginError::WrongKind { is_instrument };
        Err(AudioError::PluginError(error))
    };
    assert_eq!(player.set_instrument_plugin(1, &effect), wrong(false));
    let result = player.load_plugin(OnTrack(1), &instrument);
    assert_eq!(result.map(|_| ()), wrong(true));
    let gone = player.set_instrument_plugin(99, &instrument);
    assert_eq!(gone, Err(AudioError::TrackNotFound));
    assert_eq!(*player.arrangement(), before);

    // Both on the same track: the effect gets what the instrument plays.
    player.load_plugin(OnTrack(1), &effect).unwrap();
    player.set_plugin_param(OnTrack(1), GAIN_ID, 0.5).unwrap();
    fixture.settle();
    fixture.play();
    fixture.run_to(3.5);
    assert_near(last(&mut fixture), level(0.25));
    fixture.player.unload_plugin(OnTrack(1)).unwrap();
    fixture.settle();
    assert!(last(&mut fixture) > 0.3);
}

#[test]
fn removed_tracks_come_back_with_their_plugin() {
    for descriptor in instruments() {
        let mut fixture = with_instrument(&descriptor);
        let params = fixture
            .player
            .plugin_status(OnInstrument(1))
            .unwrap()
            .params;
        let id = params
            .iter()
            .find(|p| p.name == "Level" || p.name == "Gain")
            .unwrap()
            .id;
        let player = &mut fixture.player;
        player.set_plugin_param(OnInstrument(1), id, 0.25).unwrap();
        fixture.play();
        // In the middle of a note.
        fixture.run_to(3.5);
        fixture.edit(EditCommand::RemoveTrack { track_id: 1 });
        fixture.settle();
        assert!(fixture.player.plugins.is_empty());
        assert_eq!(fixture.player.parked.len(), 1);
        fixture.player.undo().unwrap();
        fixture.settle();
        // The note does not hang.
        assert_eq!(last(&mut fixture), 0.0);
        fixture.send(RtCommand::Seek(3 * BEAT as u64));
        fixture.run();
        assert_near(last(&mut fixture), level(0.25));
        fixture.edit(EditCommand::RemoveTrack { track_id: 1 });
        fixture.settle();
        fixture.player.clear_history();
        fixture.settle();
        assert!(fixture.player.parked.is_empty() && fixture.player.closing.is_empty());
    }
}

#[test]
fn another_device_restarts_the_plugin_without_hanging_notes() {
    for descriptor in instruments() {
        let mut fixture = with_instrument(&descriptor);
        fixture.play();
        fixture.run_to(3.5);
        fixture.switch().unwrap();
        fixture.settle();
        assert_eq!(last(&mut fixture), 0.0);
        fixture.send(RtCommand::Seek(6 * BEAT as u64));
        fixture.run();
        assert!(last(&mut fixture) > 0.1);
    }
}

#[test]
fn parameters_follow_automation_and_return() {
    let mut fixture = with_instrument(&test_plugin::instrument_descriptor());
    // The level is the second one.
    fixture.edit(point(target(1), 3.0, 0.0));
    fixture.edit(point(target(1), 7.0, 1.0));
    fixture.settle();
    fixture.play();
    fixture.run_to(5.0);
    let half = last(&mut fixture);
    assert!((half - level(0.5)).abs() < 0.02, "{half}");
    // What the user does in the meantime comes afterwards.
    let player = &mut fixture.player;
    player
        .set_plugin_param(OnInstrument(1), LEVEL_ID, 0.125)
        .unwrap();
    fixture.run_to(6.0);
    assert!((last(&mut fixture) - level(0.75)).abs() < 0.02);
    fixture.edit(EditCommand::SetAutomationMode {
        target: target(1),
        mode: AutomationMode::Off,
    });
    fixture.settle();
    assert_near(last(&mut fixture), level(0.125));
    // With another instrument, the automation goes, also from the history.
    fixture
        .player
        .set_instrument_plugin(1, &instruments().pop().unwrap())
        .unwrap();
    assert!(fixture.player.arrangement().automation.is_empty() || cfg!(not(windows)));
}

fn save(fixture: &mut Fixture, folder: &TestFolder) -> PathBuf {
    let file = folder.file("song.rustudio");
    fixture
        .with_audio(|player| player.save_project(&file))
        .unwrap();
    file
}

#[test]
fn instruments_come_back_with_the_project() {
    let folder = TestFolder::new("instrument-project");
    for descriptor in instruments() {
        let mut fixture = with_instrument(&descriptor);
        let params = fixture
            .player
            .plugin_status(OnInstrument(1))
            .unwrap()
            .params;
        let (place, param) = params
            .iter()
            .enumerate()
            .find(|(_, param)| param.name == "Level" || param.name == "Gain")
            .unwrap();
        let player = &mut fixture.player;
        player
            .set_plugin_param(OnInstrument(1), param.id, 0.375)
            .unwrap();
        fixture.edit(point(target(place), 6.0, 1.0));
        fixture.edit(point(target(place), 6.5, 0.0));
        fixture.edit(EditCommand::SetAutomationMode {
            target: target(place),
            mode: AutomationMode::Off,
        });
        fixture.settle();
        let file = save(&mut fixture, &folder);
        let saved = Project::load(&file).unwrap();
        let state = saved.plugin_state(OnInstrument(1)).unwrap();
        assert_eq!(state.state_method, StateMethod::NativeState);
        assert_eq!(state.param_ids, [(place as u32, param.id)]);
        let arrangement = fixture.player.arrangement().clone();

        let mut fixture = player_with_plugins(&[RATE]);
        let warnings = fixture.with_audio(|player| player.open_project(&file));
        assert_eq!(warnings, Ok(vec![]));
        assert_eq!(*fixture.player.arrangement(), arrangement);
        fixture.settle();
        fixture.play();
        fixture.run_to(3.5);
        assert_near(last(&mut fixture), level(0.375));
    }
}

/// The project was saved with another version of the plugin, whose parameters had another order.
#[test]
fn automation_finds_its_parameter_by_the_id() {
    let folder = TestFolder::new("instrument-ids");
    let mut fixture = with_instrument(&test_plugin::instrument_descriptor());
    fixture.edit(point(target(0), 0.0, 0.5));
    let file = save(&mut fixture, &folder);
    let text = fs::read_to_string(&file).unwrap();
    let open = |old: &str, new: &str| {
        assert_eq!(text.matches(old).count(), 1, "{old}: {text}");
        fs::write(&file, text.replace(old, new)).unwrap();
        let mut fixture = player_with_plugins(&[RATE]);
        let warnings = fixture.with_audio(|player| player.open_project(&file));
        let lanes = &fixture.player.arrangement().automation;
        let targets: Vec<AutomationTarget> = lanes.iter().map(|lane| lane.target).collect();
        (targets, warnings.unwrap())
    };
    let tone = format!("(0, {TONE_ID})");
    assert_eq!(open(&tone, &tone), (vec![target(0)], vec![]));
    // It was the level that had this place.
    assert_eq!(
        open(&tone, &format!("(0, {LEVEL_ID})")),
        (vec![target(1)], vec![])
    );
    // An ID that does not exist any more: the place is all there is.
    let (targets, warnings) = open(&tone, "(0, 12345)");
    assert_eq!(targets, [target(0)]);
    assert!(warnings[0].contains("has changed"), "{warnings:?}");
    // A place beyond the last one, with an ID that nobody knows.
    let gone = format!("param_id: {}", plugin_param_id(0).unwrap());
    let (targets, warnings) = open(&gone, &format!("param_id: {}", plugin_param_id(9).unwrap()));
    assert!(targets.is_empty());
    assert!(warnings[0].contains("does not have all"), "{warnings:?}");
}

#[test]
fn a_missing_instrument_leaves_its_track_silent() {
    let folder = TestFolder::new("instrument-missing");
    let mut fixture = with_instrument(&test_plugin::instrument_descriptor());
    fixture.edit(point(target(0), 0.0, 0.5));
    let file = save(&mut fixture, &folder);
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, text.replace("path: \"test\"", "path: \"gone\"")).unwrap();
    let mut fixture = player_with_plugins(&[RATE]);
    let warnings = fixture.with_audio(|player| player.open_project(&file));
    let warnings = warnings.unwrap();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].starts_with("Test Instrument on Track 1 is missing"));
    let arrangement = fixture.player.arrangement();
    let track = &arrangement.tracks[0];
    assert_eq!((track.instrument, &track.instrument_plugin), (None, &None));
    assert!(arrangement.automation.is_empty());
    assert_eq!(arrangement.midi_clips[0].notes.len(), 2);
    fixture.settle();
    fixture.play();
    fixture.run_to(3.5);
    assert_eq!(fixture.run().peak, 0.0);
}

/// The windows of plugins that exist on this thread, which are real ones.
#[cfg(windows)]
fn editor_windows() -> usize {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumThreadWindows, GetClassNameW};
    use windows_sys::core::BOOL;

    unsafe extern "system" fn count(window: HWND, count: LPARAM) -> BOOL {
        let mut name = [0; 64];
        // SAFETY: The buffer has this length, and `count` is that of the caller, who waits.
        unsafe {
            let length = GetClassNameW(window, name.as_mut_ptr(), name.len() as i32);
            let name = String::from_utf16_lossy(&name[..length as usize]);
            if name == "RustyStudio plugin editor" {
                *(count as *mut usize) += 1;
            }
        }
        1
    }
    let mut found = 0_usize;
    // SAFETY: `count` is only called before this returns.
    unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(count), &raw mut found as LPARAM) };
    found
}

/// Each plugin has a window of its own, which only goes together with that plugin.
#[cfg(windows)]
#[test]
fn several_editors_are_open_at_once() {
    use rustystudio_core::plugin::vst3_test_plugin;

    let descriptor = vst3_test_plugin::descriptor();
    let mut fixture = player_with_plugins(&[RATE]);
    let bus_id = fixture.add_bus();
    let places = [OnTrack(1), OnTrack(2), OnTrack(3), StripId::Bus(bus_id)];
    let open_all = |fixture: &mut Fixture| {
        for strip in places {
            // The same plugin everywhere.
            fixture.player.load_plugin(strip, &descriptor).unwrap();
            fixture.player.open_plugin_editor(strip).unwrap();
        }
        fixture.settle();
    };
    let open = |fixture: &mut Fixture| -> Vec<bool> {
        let states = places.map(|strip| fixture.player.plugin_status(strip));
        let is_open = |status: PluginStatus| status.editor == EditorState::Open;
        states.map(|status| status.is_some_and(is_open)).to_vec()
    };
    open_all(&mut fixture);
    assert_eq!((open(&mut fixture), editor_windows()), (vec![true; 4], 4));
    // Again only brings it to the front.
    fixture.player.open_plugin_editor(OnTrack(1)).unwrap();
    fixture.settle();
    assert_eq!((open(&mut fixture), editor_windows()), (vec![true; 4], 4));

    // Closing one leaves its plugin, and the others.
    fixture.player.close_plugin_editor(OnTrack(1));
    assert_eq!(open(&mut fixture), [false, true, true, true]);
    assert!(fixture.player.plugin_status(OnTrack(1)).is_some());
    assert_eq!(editor_windows(), 3);
    fixture.player.unload_plugin(OnTrack(2)).unwrap();
    assert_eq!(open(&mut fixture), [false, false, true, true]);
    let remove = EditCommand::RemoveTrack { track_id: 3 };
    fixture.player.edit(&remove).unwrap();
    assert_eq!(open(&mut fixture), [false, false, false, true]);
    assert_eq!(editor_windows(), 1);
    fixture.player.remove_bus(bus_id);
    assert_eq!(editor_windows(), 0);
    fixture.settle();

    // An instrument has one next to that of the effect of its track, and takes it along.
    let instrument = vst3_test_plugin::instrument_descriptor();
    fixture
        .player
        .set_instrument_plugin(1, &instrument)
        .unwrap();
    for strip in [OnInstrument(1), OnTrack(1)] {
        fixture.player.open_plugin_editor(strip).unwrap();
    }
    fixture.settle();
    assert_eq!(editor_windows(), 2);
    let synth = Some(InstrumentKind::Synth);
    fixture.player.set_instrument(1, synth).unwrap();
    let effect = fixture.player.plugin_status(OnTrack(1)).unwrap();
    assert_eq!((effect.editor, editor_windows()), (EditorState::Open, 1));
    fixture.player.close_plugin_editor(OnTrack(1));

    // Another project, and the end of the program, close all of them.
    let places = [OnTrack(1), OnTrack(2)];
    let open_both = |fixture: &mut Fixture| {
        for strip in places {
            let place = fixture.player.load_plugin(strip, &descriptor).unwrap();
            fixture.player.open_plugin_editor(place).unwrap();
        }
        fixture.settle();
        assert_eq!(editor_windows(), 2);
    };
    open_both(&mut fixture);
    fixture.with_audio(Player::new_project);
    assert_eq!(editor_windows(), 0);
    open_both(&mut fixture);
    drop(fixture);
    assert_eq!(editor_windows(), 0);
}
