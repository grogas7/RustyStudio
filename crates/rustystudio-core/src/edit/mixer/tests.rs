use std::sync::Arc;

use super::*;
use crate::automation::AutomationPoint;
use crate::instrument::{SampleAudio, plugin_param_id, sampler, synth};
use crate::mixer::{MAX_BUSES, MAX_EFFECTS_PER_STRIP, SILENCE_DB};
use crate::plugin::PluginFormat;
use crate::undo::UndoStack;

fn plugin(name: &str) -> PluginRef {
    PluginRef {
        format: PluginFormat::Clap,
        id: name.into(),
        name: name.into(),
        vendor: String::new(),
        version: String::new(),
        path: "p".into(),
        is_instrument: false,
    }
}

fn effect_at(slot: u32) -> Effect {
    Effect {
        slot,
        plugin: plugin("x"),
        bypass: false,
    }
}

fn sample(name: &str) -> Sample {
    let audio = SampleAudio {
        frames: vec![[0.5; 2]; 4],
        sample_rate: 48_000,
        channels: 1,
    };
    Sample {
        path: name.into(),
        audio: Some(Arc::new(audio)),
    }
}

fn lane(target: AutomationTarget) -> AutomationLane {
    let mut lane = AutomationLane::new(target);
    lane.points.push(AutomationPoint {
        beat: 1.0,
        value: 0.5,
    });
    lane
}

/// Three tracks: one with a synthesizer, three effects and sends to both buses, one with a sampler, and
/// one with a plugin as its instrument. Everything that can be automated is.
fn arrangement() -> Arrangement {
    let mut arrangement = Arrangement::default();
    for id in 1..=3 {
        arrangement.add_track(id);
    }
    for id in 1..=2 {
        arrangement.add_bus(id, "").unwrap();
        arrangement.add_send(1, id).unwrap();
        arrangement
            .add_effect(StripId::Bus(id), plugin("b"))
            .unwrap();
    }
    for name in ["x", "y", "z"] {
        arrangement
            .add_effect(StripId::Track(1), plugin(name))
            .unwrap();
    }
    assert!(arrangement.set_instrument(1, Some(InstrumentKind::Synth)));
    assert!(arrangement.set_instrument(2, Some(InstrumentKind::Sampler)));
    arrangement.tracks[1].sampler.sample = Some(sample("kick.wav"));
    assert!(arrangement.set_instrument_plugin(3, plugin("i")));
    arrangement.tracks[2].instrument_slot = 4;
    arrangement.tracks[0]
        .instrument_params
        .set(synth::CUTOFF, 900.0);

    let param = |strip, slot| AutomationTarget::param(PluginPlace::new(strip, slot), 7);
    let instrument = |track_id, param_id| AutomationTarget::InstrumentParam { track_id, param_id };
    let mut targets = vec![
        AutomationTarget::MasterGain,
        AutomationTarget::TrackGain(1),
        instrument(1, synth::CUTOFF),
        instrument(2, sampler::GAIN),
        instrument(3, plugin_param_id(0).unwrap()),
    ];
    targets.extend((0..3).map(|slot| param(StripId::Track(1), slot)));
    for bus_id in 1..=2 {
        targets.extend([
            AutomationTarget::BusGain(bus_id),
            AutomationTarget::TrackSendLevel {
                track_id: 1,
                bus_id,
            },
            param(StripId::Bus(bus_id), 0),
        ]);
    }
    for target in targets {
        arrangement.put_lane(lane(target)).unwrap();
    }
    arrangement
}

/// Carries out a command and takes it back, twice, also after it was saved as text. Returns the result.
#[track_caller]
fn check(before: &Arrangement, command: MixerEdit) -> Arrangement {
    let saved = |command: &EditCommand| -> EditCommand {
        let text = ron::to_string(command).unwrap();
        ron::from_str(&text).unwrap()
    };
    let command = EditCommand::from(command);
    let inverse = command.inverse(before).unwrap();
    // All but audio, which is not in the text.
    assert_eq!(ron::to_string(&saved(&inverse)), ron::to_string(&inverse));
    assert_eq!(ron::to_string(&saved(&command)), ron::to_string(&command));
    let mut state = before.clone();
    command.apply(&mut state).unwrap();
    let after = state.clone();
    for _ in 0..2 {
        let redo = inverse.inverse(&state).unwrap();
        inverse.apply(&mut state).unwrap();
        assert_eq!(&state, before);
        redo.apply(&mut state).unwrap();
        assert_eq!(state, after);
    }
    after
}

#[test]
fn settings_of_tracks_and_the_master_can_be_undone() {
    let start = arrangement();
    let after = check(
        &start,
        MixerEdit::SetTrackGain {
            track_id: 1,
            gain: 0.25,
        },
    );
    assert_eq!(after.tracks[0].gain, 0.25);
    let after = check(
        &start,
        MixerEdit::SetTrackPan {
            track_id: 2,
            pan: -3.0,
        },
    );
    assert_eq!(after.tracks[1].pan, -1.0);
    let mute = MixerEdit::SetTrackMute {
        track_id: 1,
        mute: true,
    };
    assert!(check(&start, mute).tracks[0].mute);
    let solo = MixerEdit::SetTrackSolo {
        track_id: 3,
        solo: true,
    };
    assert!(check(&start, solo).tracks[2].solo);
    let after = check(&start, MixerEdit::SetMasterGain { gain: 0.5 });
    assert_eq!(after.master.gain, 0.5);
    let on = !start.master.limiter;
    let after = check(&start, MixerEdit::SetLimiter { on });
    assert_eq!(after.master.limiter, on);
}

#[test]
fn settings_of_buses_and_sends_can_be_undone() {
    let start = arrangement();
    let after = check(
        &start,
        MixerEdit::SetBusGain {
            bus_id: 2,
            gain_db: f32::NEG_INFINITY,
        },
    );
    assert_eq!(after.buses[1].gain_db, SILENCE_DB);
    let pan = MixerEdit::SetBusPan {
        bus_id: 1,
        pan: 0.5,
    };
    assert_eq!(check(&start, pan).buses[0].pan, 0.5);
    let mute = MixerEdit::SetBusMute {
        bus_id: 1,
        mute: true,
    };
    assert!(check(&start, mute).buses[0].mute);
    let solo = MixerEdit::SetBusSolo {
        bus_id: 1,
        solo: true,
    };
    assert!(check(&start, solo).buses[0].solo);
    let name = " Reverb ".into();
    let after = check(&start, MixerEdit::RenameBus { bus_id: 1, name });
    assert_eq!(after.buses[0].name, "Reverb");
    let after = check(
        &start,
        MixerEdit::SetSend {
            track_id: 1,
            bus_id: 2,
            level_db: -12.0,
            enabled: false,
        },
    );
    let send = after.tracks[0].sends[1];
    assert_eq!((send.level_db, send.enabled), (-12.0, false));
    let add = MixerEdit::AddSend {
        track_id: 2,
        bus_id: 1,
    };
    assert_eq!(check(&start, add).tracks[1].sends, [Send::new(1)]);
}

/// The first of two comes back before the other one, with everything that it has taken along.
#[test]
fn what_is_removed_comes_back_to_its_place_with_its_automation() {
    let start = arrangement();
    let lanes = start.automation.len();
    let after = check(&start, MixerEdit::RemoveBus { bus_id: 1 });
    assert_eq!((after.buses.len(), after.buses[0].id), (1, 2));
    assert_eq!(after.tracks[0].sends.len(), 1);
    assert_eq!(after.automation.len(), lanes - 3);

    let remove = MixerEdit::RemoveSend {
        track_id: 1,
        bus_id: 1,
    };
    let after = check(&start, remove);
    assert_eq!(after.tracks[0].sends[0].bus_id, 2);
    assert_eq!(after.automation.len(), lanes - 1);

    let place = PluginPlace::new(StripId::Track(1), 1);
    let after = check(&start, MixerEdit::RemoveEffect { place });
    let slots: Vec<u32> = after.tracks[0].effects.iter().map(|e| e.slot).collect();
    assert_eq!(slots, [0, 2]);
    assert_eq!(after.automation.len(), lanes - 1);
}

#[test]
fn effects_can_be_added_moved_and_bypassed() {
    let start = arrangement();
    let slots = |arrangement: &Arrangement| -> Vec<u32> {
        let effects = arrangement.tracks[0].effects.iter();
        effects.map(|effect| effect.slot).collect()
    };
    let insert = MixerEdit::InsertEffect {
        strip: StripId::Track(1),
        index: 99,
        effect: Box::new(effect_at(8)),
        automation: Vec::new(),
    };
    assert_eq!(slots(&check(&start, insert)), [0, 1, 2, 8]);
    let place = PluginPlace::new(StripId::Track(1), 2);
    let after = check(&start, MixerEdit::MoveEffect { place, index: 0 });
    assert_eq!(slots(&after), [2, 0, 1]);
    let bypass = true;
    let after = check(&start, MixerEdit::BypassEffect { place, bypass });
    assert!(after.tracks[0].effects[2].bypass);
}

#[test]
fn instruments_come_back_with_their_settings_and_automation() {
    let start = arrangement();
    let set = |track_id, instrument| MixerEdit::SetInstrument {
        track_id,
        instrument,
    };
    let after = check(&start, set(1, Some(InstrumentKind::Sampler)));
    assert!(after.tracks[0].instrument_params.is_default());
    let after = check(&start, set(2, None));
    assert!(after.tracks[1].sampler.sample.is_none());
    // Nothing is left to play MIDI.
    assert_eq!(after.tracks[1].input_source, InputSource::Audio);
    let after = check(&start, set(3, None));
    assert!(after.tracks[2].instrument_plugin.is_none());
    assert_eq!(after.automation.len(), start.automation.len() - 1);

    // Another plugin in place of the first one.
    let mut other = TrackInstrument::of(&start, 3).unwrap();
    other.plugin = Some(plugin("j"));
    other.slot = 5;
    other.automation.clear();
    let put = MixerEdit::PutInstrument {
        track_id: 3,
        instrument: Box::new(other),
    };
    let after = check(&start, put);
    let identity = |arrangement: &Arrangement| {
        let identity = arrangement.plugin_identity(StripId::Instrument(3).into());
        let identity = identity.unwrap();
        let place = arrangement.place_of(identity).unwrap();
        assert_eq!(place, StripId::Instrument(3).into());
        identity.slot
    };
    assert_eq!((identity(&start), identity(&after)), (4, 5));
    let old = PluginPlace::new(StripId::Instrument(3), 4);
    assert_eq!(after.place_of(old), None);
}

#[test]
fn samples_and_parameters_can_be_undone() {
    let start = arrangement();
    for new in [None, Some(sample("snare.wav"))] {
        let set = MixerEdit::SetSample {
            track_id: 2,
            sample: new.clone(),
        };
        assert_eq!(check(&start, set).tracks[1].sampler.sample, new);
    }
    let set = |track_id, param_id, value| MixerEdit::SetInstrumentParam {
        track_id,
        param_id,
        value,
    };
    let after = check(&start, set(1, synth::CUTOFF, 440.0));
    assert_eq!(after.tracks[0].instrument_params.cutoff, 440.0);
    check(&start, set(2, sampler::ROOT_NOTE, 48.0));

    // Not in the arrangement, but the command knows both values.
    let set = MixerEdit::SetPluginParam {
        plugin: PluginPlace::new(StripId::Instrument(3), 4),
        param_id: 9,
        from: 0.25,
        to: 0.75,
    };
    assert_eq!(check(&start, set.clone()), start);
    let command = EditCommand::from(set);
    let inverse = command.inverse(&start).unwrap();
    let plugin = PluginPlace::new(StripId::Instrument(3), 4);
    assert_eq!(command.plugin_params(), [(plugin, 9, 0.75)]);
    assert_eq!(inverse.plugin_params(), [(plugin, 9, 0.25)]);
}

/// Undoing must not open a microphone.
#[test]
fn only_the_user_turns_monitoring_on() {
    let mut state = arrangement();
    state.tracks[1].set_input_source(InputSource::Midi);
    state.tracks[1].set_armed(true);
    let set = |source| -> EditCommand {
        MixerEdit::SetTrackInputSource {
            track_id: 2,
            source,
            monitor: true,
        }
        .into()
    };
    let mut history = UndoStack::default();
    history.push(&set(InputSource::Audio), &mut state).unwrap();
    assert!(state.tracks[1].monitors_input());
    history.undo(&mut state).unwrap();
    assert!(state.tracks[1].takes_midi());
    history.redo(&mut state).unwrap();
    assert!(state.tracks[1].takes_audio() && !state.tracks[1].monitors_input());
    // The same if the source comes back with the instrument.
    state.tracks[2].set_input_source(InputSource::Audio);
    state.tracks[2].set_armed(true);
    let none = MixerEdit::SetInstrument {
        track_id: 3,
        instrument: None,
    };
    history.push(&none.into(), &mut state).unwrap();
    state.tracks[2].set_input_source(InputSource::None);
    history.undo(&mut state).unwrap();
    assert!(state.tracks[2].takes_audio() && !state.tracks[2].monitors_input());
}

#[test]
fn failed_changes_leave_everything_as_it_was() {
    let mut full = arrangement();
    for id in 3..=MAX_BUSES as u64 {
        full.add_bus(id, "").unwrap();
    }
    while full.effects(StripId::Track(1)).len() < MAX_EFFECTS_PER_STRIP {
        full.add_effect(StripId::Track(1), plugin("x")).unwrap();
    }
    let place = PluginPlace::new(StripId::Track(1), 99);
    let (track_id, bus_id) = (9, 99);
    let nan = f32::NAN;
    let too_many: Vec<AutomationLane> = (0..MAX_AUTOMATION_LANES as u32)
        .map(|param_id| lane(AutomationTarget::param(StripId::Bus(1), param_id)))
        .collect();
    for (command, error) in [
        (
            MixerEdit::SetTrackGain {
                track_id,
                gain: 1.0,
            },
            EditError::TrackNotFound,
        ),
        (
            MixerEdit::SetTrackPan {
                track_id: 1,
                pan: nan,
            },
            EditError::InvalidValue,
        ),
        (
            MixerEdit::RemoveBus { bus_id },
            MixerError::BusNotFound.into(),
        ),
        (
            MixerEdit::InsertBus {
                index: 0,
                bus: Box::new(Bus::new(50, "B")),
                sends: Vec::new(),
                automation: Vec::new(),
            },
            MixerError::TooManyBuses.into(),
        ),
        (
            MixerEdit::AddSend {
                track_id: 1,
                bus_id: 1,
            },
            MixerError::SendExists.into(),
        ),
        (
            MixerEdit::RemoveSend {
                track_id: 2,
                bus_id: 1,
            },
            MixerError::SendNotFound.into(),
        ),
        (
            MixerEdit::SetSend {
                track_id: 2,
                bus_id: 1,
                level_db: 0.0,
                enabled: true,
            },
            MixerError::SendNotFound.into(),
        ),
        (
            MixerEdit::InsertEffect {
                strip: StripId::Track(1),
                index: 0,
                effect: Box::new(effect_at(50)),
                automation: Vec::new(),
            },
            MixerError::TooManyEffects.into(),
        ),
        (
            MixerEdit::InsertEffect {
                strip: StripId::Bus(1),
                index: 0,
                effect: Box::new(effect_at(50)),
                automation: too_many,
            },
            AutomationError::TooManyLanes.into(),
        ),
        (
            MixerEdit::MoveEffect { place, index: 0 },
            MixerError::PluginNotFound.into(),
        ),
        (
            MixerEdit::SetInstrument {
                track_id: 1,
                instrument: Some(InstrumentKind::Plugin),
            },
            MixerError::PluginNotFound.into(),
        ),
        (
            MixerEdit::SetSample {
                track_id: 1,
                sample: None,
            },
            MixerError::InstrumentNotFound.into(),
        ),
        (
            MixerEdit::SetInstrumentParam {
                track_id: 1,
                param_id: sampler::GAIN,
                value: 1.0,
            },
            MixerError::InstrumentNotFound.into(),
        ),
        (
            MixerEdit::SetPluginParam {
                plugin: place,
                param_id: 1,
                from: 0.0,
                to: 1.0,
            },
            MixerError::PluginNotFound.into(),
        ),
    ] {
        let mut state = full.clone();
        let command = EditCommand::from(command);
        assert_eq!(command.apply(&mut state), Err(error), "{command:?}");
        assert_eq!(state, full);
        let mut history = UndoStack::default();
        assert!(history.push(&command, &mut state).is_err());
        assert!(!history.can_undo() && state == full);
    }
}

/// The history knows which plugins it can bring back, and forgets those that are lost.
#[test]
fn the_history_knows_its_plugins() {
    let mut state = arrangement();
    let mut history = UndoStack::default();
    let mut push = |history: &mut UndoStack, command: EditCommand| {
        history.push(&command, &mut state).unwrap();
    };
    let on_track = |slot| PluginPlace::new(StripId::Track(1), slot);
    let bypass = |slot| {
        EditCommand::from(MixerEdit::BypassEffect {
            place: on_track(slot),
            bypass: true,
        })
    };
    push(&mut history, bypass(1));
    assert!(history.plugins().is_empty());
    push(
        &mut history,
        MixerEdit::RemoveEffect { place: on_track(1) }.into(),
    );
    push(&mut history, MixerEdit::RemoveBus { bus_id: 2 }.into());
    push(&mut history, EditCommand::RemoveTrack { track_id: 3 });
    let bus = PluginPlace::new(StripId::Bus(2), 0);
    let instrument = PluginPlace::new(StripId::Instrument(3), 4);
    assert_eq!(
        history.plugins().into_iter().collect::<Vec<_>>(),
        [on_track(1), bus, instrument]
    );
    push(&mut history, EditCommand::batch(vec![bypass(0), bypass(2)]));

    history.forget_plugin(on_track(1));
    history.forget_plugin(on_track(0));
    assert_eq!(history.plugins().len(), 2);
    // What is left still works: bypassing the last effect, the track and the bus.
    let mut steps = 0;
    while history.undo(&mut state).unwrap() {
        steps += 1;
    }
    assert_eq!(steps, 3);
    assert_eq!((state.tracks.len(), state.buses.len()), (3, 2));
    assert!(
        !state.tracks[0]
            .effects
            .iter()
            .any(|effect| effect.slot == 2 && effect.bypass)
    );
}
