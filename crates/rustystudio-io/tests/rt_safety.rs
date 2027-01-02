//! Proves that the audio callback path never touches the heap.
//!
//! This is an integration test so that its global allocator does not affect the unit
//! tests. `assert_no_alloc` aborts the test process on a violation, which includes freeing
//! memory. That works in debug and in release builds alike, and
//! `a_violation_is_noticed` makes sure that it does. Release builds matter as well: the compiler
//! may remove allocations there, but plugins and libraries can behave differently, too.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use rustystudio_core::arrangement::{
    Arrangement, Clip, DEFAULT_BPM, TimeSelection, samples_to_beats,
};
use rustystudio_core::automation::{AutomationMode, AutomationTarget};
use rustystudio_core::edit::{Clipboard, EditCommand};
use rustystudio_core::input::InputSource;
use rustystudio_core::instrument::{
    InstrumentKind, InstrumentProcessor, InstrumentSettings, Sample, SampleAudio, SamplerSettings,
    SynthParams, plugin_param_id, sampler, synth,
};
use rustystudio_core::master::LIMITER_CEILING;
use rustystudio_core::message::{
    MidiInputSender, Recorded, RtCommand, TelemetryReader, midi_input_channel, telemetry_channel,
};
use rustystudio_core::midi::{MAX_MIDI_QUEUE, MidiClip, MidiEvent, MidiNote};
use rustystudio_core::mixer::{ArrangementSnapshot, ClipSamples, StripId, Transport};
use rustystudio_core::plugin::test_delay;
use rustystudio_core::plugin::test_plugin::{self, GAIN_ID};
use rustystudio_core::plugin::{
    ParamInfo, PluginProcessor, PluginSlot, PluginStateData, vst3_test_plugin,
};
use rustystudio_core::undo::UndoStack;
use rustystudio_io::audio::{
    AudioBackend, AudioCallback, AudioError, DeviceInfo, PlaybackEngine, input_channel,
    render_converted,
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const RATE: u32 = 48_000;
const FRAMES: usize = 512;
const CALLS: usize = 100;
const TRACKS: u64 = 6;

/// Clips of 0.25 that overlap in several ways on every track but the last, which is empty.
/// Tracks are panned hard left, so that they are played at full level there.
/// The mode of a lane that is on or off.
fn read_if(on: bool) -> AutomationMode {
    if on {
        AutomationMode::Read
    } else {
        AutomationMode::Off
    }
}

fn arrangement() -> (Arrangement, ClipSamples) {
    let mut arrangement = Arrangement::default();
    let mut samples = ClipSamples::new();
    for track_id in 1..=TRACKS {
        arrangement.add_track(track_id);
    }
    for track in &mut arrangement.tracks {
        track.pan = -1.0;
    }
    let bpm = arrangement.bpm;
    for track_id in 1..TRACKS {
        for (start, frames) in [(0, 1_000), (300, 200), (900, 5_000)] {
            let id = samples.len() as u64;
            arrangement.clips.push(Clip {
                id,
                track_id,
                start_beat: samples_to_beats(start, bpm, RATE),
                length_beats: samples_to_beats(frames, bpm, RATE),
                source_path: "a.wav".into(),
                source_id: id,
                source_samples: frames,
                offset_samples: 0,
                sample_rate: RATE,
                peak: Arc::default(),
                missing: false,
            });
            samples.insert(id, Arc::new(vec![0.25; frames]));
        }
    }
    (arrangement, samples)
}

fn snapshot((arrangement, samples): &(Arrangement, ClipSamples)) -> ArrangementSnapshot {
    ArrangementSnapshot::new(arrangement, samples, RATE).unwrap()
}

fn with_plugins(
    input: &(Arrangement, ClipSamples),
    plugins: [Option<Box<PluginProcessor>>; 2],
) -> ArrangementSnapshot {
    let mut snapshot = snapshot(input);
    for (track_id, plugin) in (1..).zip(plugins) {
        // The instance is the same whether the processor is there or still to be taken over.
        snapshot.set_plugin(StripId::Track(track_id), track_id + 10, plugin);
    }
    snapshot
}

/// The name of the variable that makes [`violate`] do its work.
const VIOLATE: &str = "RUSTYSTUDIO_TEST_VIOLATION";

/// Does what is forbidden, but only in the process that the next test starts.
#[test]
#[ignore = "ends the process, see `a_violation_is_noticed`"]
fn violate() {
    let Ok(kind) = std::env::var(VIOLATE) else {
        return;
    };
    let mut kept = Some(std::hint::black_box(vec![0_u8; 100]));
    assert_no_alloc(|| match &*kind {
        "allocate" => drop(std::hint::black_box(vec![1_u8; 100])),
        "free" => drop(kept.take()),
        _ => {}
    });
}

/// If the check were switched off, all other tests here would pass without proving anything.
#[test]
fn a_violation_is_noticed() {
    let violate = |kind: &str| {
        let mut test = std::process::Command::new(std::env::current_exe().unwrap());
        test.args(["--exact", "violate", "--ignored"]);
        test.env(VIOLATE, kind).output().unwrap().status.success()
    };
    assert!(violate("nothing"));
    assert!(!violate("allocate") && !violate("free"));
}

#[test]
fn rendering_does_not_allocate() {
    let mut input = arrangement();
    input.0.set_loop_range(Some(TimeSelection {
        start: samples_to_beats(100, input.0.bpm, RATE),
        // Not a multiple of the buffer size, so looping wraps in the middle of a buffer.
        end: samples_to_beats(1_777, input.0.bpm, RATE),
    }));
    let mut snapshot = snapshot(&input);
    let mut out = [0.0_f32; FRAMES * 2];
    let mut position = 0;
    assert_no_alloc(|| {
        for _ in 0..CALLS {
            let transport = Transport {
                position,
                playing: true,
                looping: true,
            };
            position = snapshot.render(transport, &mut out);
        }
    });
    assert!((100..=1_777).contains(&position));
    assert!(out.iter().any(|sample| *sample > 1.0));
}

/// The master gain, changing all the time, and the limiter at work. This includes new snapshots,
/// which carry on with the state of the previous one.
#[test]
fn the_master_chain_does_not_allocate() {
    let mut input = arrangement();
    input.0.master.limiter = true;
    input.0.set_loop_range(Some(TimeSelection {
        start: 0.0,
        end: samples_to_beats(1_000, input.0.bpm, RATE),
    }));
    let (mut engine, mut callback, mut telemetry) = playing(snapshot(&input));
    engine.send(RtCommand::SetLoop(true)).unwrap();
    let mut out = [0.0_f32; FRAMES * 2];
    for call in 0..CALLS {
        input.0.master.set_gain(1.0 + (call % 10) as f32 / 10.0);
        engine.set_snapshot(snapshot(&input));
        assert_no_alloc(|| {
            callback(&mut out);
            callback(&mut out);
        });
        assert!(out.iter().all(|sample| sample.abs() <= LIMITER_CEILING));
        drop(engine.take_retired());
        // Five tracks of 0.25 are 1.25 on the left. All of them are panned there.
        let now = *telemetry.read();
        assert!(now.gain_reduction_db > 2.0, "{}", now.gain_reduction_db);
        let [left, right] = now.master_levels;
        assert!((0.3..=LIMITER_CEILING).contains(&left) && right == 0.0);
    }
}

/// Covers devices that do not take `f32`, which includes most ASIO drivers.
#[test]
fn sample_conversion_does_not_allocate() {
    // Smaller than the output, so that every buffer takes several blocks.
    let mut scratch = [0.0_f32; 200];
    let mut out = [0_i32; FRAMES];

    assert_no_alloc(|| {
        for _ in 0..CALLS {
            render_converted(|block| block.fill(0.25), &mut scratch, &mut out);
        }
    });

    assert_eq!(out, [i32::MAX / 4 + 1; FRAMES]);
}

/// Hands the engine's callback to the test instead of an audio device.
struct CapturingBackend(Arc<Mutex<Option<AudioCallback>>>);

impl AudioBackend for CapturingBackend {
    fn start(&mut self, callback: AudioCallback) -> Result<(), AudioError> {
        *self.0.lock().unwrap() = Some(callback);
        Ok(())
    }
    fn stop(&mut self) -> Result<(), AudioError> {
        Ok(())
    }
    fn set_buffer_size(&mut self, _: u32) -> Result<(), AudioError> {
        Ok(())
    }
    fn reported_latency(&self) -> Duration {
        Duration::ZERO
    }
    fn device_info(&self) -> DeviceInfo {
        DeviceInfo {
            name: "capture".into(),
            sample_rate: RATE,
            channels: 2,
            buffer_size: FRAMES as u32,
            backend_name: "test".into(),
            ..DeviceInfo::default()
        }
    }
}

/// An engine that plays, with its callback in the hands of the test.
fn playing(snapshot: ArrangementSnapshot) -> (PlaybackEngine, AudioCallback, TelemetryReader) {
    let (engine, callback, telemetry, _) = playing_with_midi(snapshot);
    (engine, callback, telemetry)
}

/// The same, together with what stands in for a MIDI device.
fn playing_with_midi(
    snapshot: ArrangementSnapshot,
) -> (
    PlaybackEngine,
    AudioCallback,
    TelemetryReader,
    MidiInputSender,
) {
    let captured = Arc::new(Mutex::new(None));
    let backend = CapturingBackend(Arc::clone(&captured));
    let (writer, telemetry) = telemetry_channel();
    let (keyboard, midi) = midi_input_channel();
    let mut engine = PlaybackEngine::new(Box::new(backend), snapshot, writer, midi);
    engine
        .send(RtCommand::SelectPlugin(StripId::Track(1).into()))
        .unwrap();
    engine.start().unwrap();
    engine.send(RtCommand::Play).unwrap();
    let callback = captured.lock().unwrap().take().expect("engine started");
    (engine, callback, telemetry, keyboard)
}

/// Covers the complete callback of the engine: draining every kind of command from the rtrb
/// queue, rendering all tracks and writing telemetry to the triple buffer.
#[test]
fn engine_callback_does_not_allocate() {
    let (mut engine, mut callback, mut telemetry) = playing(snapshot(&arrangement()));
    let mut out = [0.0_f32; FRAMES * 2];
    let mut failed_sends = 0;

    assert_no_alloc(|| {
        for call in 0..CALLS as u64 {
            for command in [
                RtCommand::Pause,
                RtCommand::Stop,
                RtCommand::SetLoop(call % 2 == 0),
                RtCommand::Seek(call * 10),
                RtCommand::Play,
            ] {
                failed_sends += usize::from(engine.send(command).is_err());
            }
            callback(&mut out);
        }
    });

    assert_eq!(failed_sends, 0);
    // Five tracks of 0.25 on the left, and 0.25 more where the third clip has begun.
    let left = |frame: usize| out[frame * 2];
    assert_eq!((left(9), left(10)), (2.5, 1.25));
    let telemetry = *telemetry.read();
    assert_eq!((telemetry.position, telemetry.peak), (990 + FRAMES, 2.5));
    assert_eq!(telemetry.track_count, TRACKS as usize);
    assert!(telemetry.playing && !telemetry.looping);
}

/// Uses the test plugins that are compiled into the tests, so that no installed plugin is
/// needed. They share this allocator. A real plugin brings its own, which this could not
/// observe anyway.
///
/// While they play, new snapshots arrive all the time, and the audio thread has to take the
/// plugins over from the old ones without freeing any of those.
#[test]
fn engine_callback_with_plugins_and_new_snapshots_does_not_allocate() {
    let input = arrangement();
    let (mut clap, clap_processor) = test_plugin::slot::<2>(RATE, 1024);
    let (mut vst3, vst3_processor) = vst3_test_plugin::slot(RATE, 1024);
    let processors = [Some(clap_processor), Some(vst3_processor)];
    let (mut engine, mut callback, mut telemetry) = playing(with_plugins(&input, processors));
    engine.send(RtCommand::SetLoop(true)).unwrap();
    clap.set_param(GAIN_ID, 2.0).unwrap();
    vst3.set_param(vst3_test_plugin::GAIN_ID, 0.5).unwrap();
    let mut out = [0.0_f32; FRAMES * 2];

    for _ in 0..CALLS {
        assert!(engine.is_ready_for_snapshot());
        engine.set_snapshot(with_plugins(&input, [None, None]));
        assert_no_alloc(|| {
            callback(&mut out);
            callback(&mut out);
        });
        for mut retired in engine.take_retired() {
            let snapshot = Arc::get_mut(&mut retired).unwrap();
            assert!(snapshot.take_plugins().is_empty());
        }
    }
    engine.send(RtCommand::Seek(0)).unwrap();
    assert_no_alloc(|| callback(&mut out));
    // The first track doubled, the second halved, and three without a plugin.
    assert_eq!(out[0], 0.25 * (2.0 + 0.5 + 3.0));
    let now = *telemetry.read();
    assert_eq!(
        (now.plugin_place, now.params.values()),
        (Some(StripId::Track(1).into()), &[2.0][..])
    );

    // Giving the plugins back.
    engine.set_snapshot(snapshot(&input));
    assert_no_alloc(|| callback(&mut out));
    assert!(telemetry.read().loaded_plugin.is_none());
    let mut retired = engine.take_retired().remove(0);
    let mut returned = Arc::get_mut(&mut retired).unwrap().take_plugins();
    assert_eq!(returned.len(), 2);
    vst3.close(returned.remove(1).1);
    clap.close(returned.remove(0).1);
}

/// The complete signal flow: two tracks, a send to a bus with a plugin, and the limiter. Every
/// setting of the mixer changes while it plays, and buses and sends come and go.
#[test]
fn the_whole_mixer_does_not_allocate() {
    let mut input = arrangement();
    for track_id in 3..=TRACKS {
        input.0.remove_track(track_id);
    }
    input.0.master.limiter = true;
    input.0.set_loop_range(Some(TimeSelection {
        start: 0.0,
        end: samples_to_beats(1_000, input.0.bpm, RATE),
    }));
    input.0.add_bus(1, "Reverb").unwrap();
    input.0.add_send(1, 1).unwrap();
    let (mut slot, processor) = test_plugin::slot::<2>(RATE, 1024);
    slot.set_param(GAIN_ID, 2.0).unwrap();
    let snapshot = |input: &(Arrangement, ClipSamples), processor| {
        let mut snapshot = ArrangementSnapshot::new(&input.0, &input.1, RATE).unwrap();
        snapshot.set_plugin(StripId::Bus(1), 7, processor);
        snapshot
    };
    let (mut engine, mut callback, mut telemetry) = playing(snapshot(&input, Some(processor)));
    engine.send(RtCommand::SetLoop(true)).unwrap();
    engine
        .send(RtCommand::SelectPlugin(StripId::Bus(1).into()))
        .unwrap();
    let mut out = [0.0_f32; FRAMES * 2];
    assert_no_alloc(|| {
        for _ in 0..CALLS {
            callback(&mut out);
        }
    });
    let now = *telemetry.read();
    assert_eq!((now.track_count, now.bus_count), (2, 1));
    assert_eq!(now.plugin_place, Some(StripId::Bus(1).into()));
    // All of it is panned to the left. The clips are at 0.25 or 0.5, doubled by the plugin.
    let [left, right] = now.bus_levels.get(0);
    assert!((0.5..=1.0).contains(&left) && right == 0.0, "{left}");
    assert!((0.25..=0.5).contains(&now.levels.get(1)[0]));
    assert!(now.gain_reduction_db > 0.0);

    for call in 0..CALLS {
        let db = -(call as f32) / 10.0;
        let (mixer, on) = (&mut input.0, call % 3 == 0);
        mixer.buses[0].set_gain_db(db);
        mixer.buses[0].set_pan(db / 10.0);
        mixer.buses[0].mute = call % 7 == 0;
        mixer.buses[0].solo = on;
        mixer.tracks[1].solo = call % 5 == 0;
        mixer.set_send(1, 1, db, !on);
        if on {
            mixer.add_bus(2, "Delay").unwrap();
            mixer.add_send(1, 2).unwrap();
            mixer.add_send(2, 2).unwrap();
        } else {
            mixer.remove_bus(2);
        }
        engine.set_snapshot(snapshot(&input, None));
        assert_no_alloc(|| {
            callback(&mut out);
            callback(&mut out);
        });
        assert!(out.iter().all(|sample| sample.abs() <= LIMITER_CEILING));
        for mut retired in engine.take_retired() {
            let snapshot = Arc::get_mut(&mut retired).unwrap();
            assert!(snapshot.take_plugins().is_empty());
        }
        let now = *telemetry.read();
        assert_eq!(now.bus_count, 1 + usize::from(on));
        assert_eq!(now.params.values(), [2.0]);
    }

    // The bus goes, and its plugin comes back.
    input.0.remove_bus(1).unwrap();
    engine.set_snapshot(snapshot(&input, None));
    assert_no_alloc(|| callback(&mut out));
    let mut retired = engine.take_retired().remove(0);
    let mut returned = Arc::get_mut(&mut retired).unwrap().take_plugins();
    assert_eq!(returned.len(), 1);
    slot.close(returned.remove(0).1);
}

/// Full chains on a track and a bus, of which some are plugins with a single channel. New snapshots move the
/// effects, bypass them, leave some out and bring them back, while they follow automation.
#[test]
fn chains_of_effects_do_not_allocate() {
    use rustystudio_core::mixer::{MAX_EFFECTS_PER_STRIP, PluginPlace};
    let mut input = arrangement();
    let mixer = &mut input.0;
    mixer.add_bus(1, "Reverb").unwrap();
    mixer.add_send(1, 1).unwrap();
    let mut slots = Vec::new();
    let mut processors = Vec::new();
    for strip in [StripId::Track(1), StripId::Bus(1)] {
        for index in 0..MAX_EFFECTS_PER_STRIP {
            let (slot, processor) = match index % 3 {
                0 => test_plugin::slot::<2>(RATE, 1024),
                1 => test_plugin::slot::<1>(RATE, 1024),
                _ => vst3_test_plugin::slot(RATE, 1024),
            };
            let place = mixer.add_effect(strip, slot.descriptor().clone());
            processors.push((place.unwrap(), Some(processor)));
            slots.push(slot);
        }
        let target = AutomationTarget::param(PluginPlace::new(strip, 3), GAIN_ID);
        for (beat, value) in [(0.0, 0.5), (4.0, 1.5)] {
            let command = EditCommand::AddAutomationPoint {
                target,
                beat,
                value,
            };
            command.apply(mixer).unwrap();
        }
    }
    let instance = |place: PluginPlace| {
        let strip = u64::from(place.strip == StripId::Bus(1));
        1 + strip * 100 + u64::from(place.slot)
    };
    let mut first = ArrangementSnapshot::new(&input.0, &input.1, RATE).unwrap();
    for (place, processor) in &mut processors {
        first.set_plugin(*place, instance(*place), processor.take());
    }
    let (mut engine, mut callback, mut telemetry) = playing(first);
    let mut out = [0.0_f32; FRAMES * 2];
    for call in 0..CALLS {
        let strip = [StripId::Track(1), StripId::Bus(1)][call % 2];
        let place = PluginPlace::new(strip, (call / 2 % MAX_EFFECTS_PER_STRIP) as u32);
        let mixer = &mut input.0;
        match call % 5 {
            0 | 1 => {
                assert!(mixer.set_bypass(place, mixer.effect(place).is_some_and(|e| !e.bypass)))
            }
            _ => {
                mixer.move_effect(place, call * 7 % MAX_EFFECTS_PER_STRIP);
            }
        }
        let mut next = ArrangementSnapshot::new(mixer, &input.1, RATE).unwrap();
        for (place, _) in &processors {
            next.set_plugin(*place, instance(*place), None);
        }
        engine.set_snapshot(next);
        engine.send(RtCommand::SelectPlugin(place)).unwrap();
        engine.send(RtCommand::Seek(call as u64 * 64)).unwrap();
        assert_no_alloc(|| {
            callback(&mut out);
            callback(&mut out);
        });
        for mut retired in engine.take_retired() {
            // All of them went along.
            let snapshot = Arc::get_mut(&mut retired).unwrap();
            assert!(snapshot.take_plugins().is_empty());
        }
        assert_eq!(telemetry.read().plugin_place, Some(place));
        assert!(out.iter().all(|sample| sample.is_finite()));
    }
    engine.set_snapshot(ArrangementSnapshot::empty());
    assert_no_alloc(|| callback(&mut out));
    let mut retired = engine.take_retired().remove(0);
    let mut returned = Arc::get_mut(&mut retired).unwrap().take_plugins();
    assert_eq!(returned.len(), slots.len());
    returned.sort_by_key(|(instance, _)| *instance);
    for (slot, (_, processor)) in slots.into_iter().zip(returned) {
        slot.close(processor);
    }
}

/// Automation of everything at once, with a CLAP and a VST3 plugin: a send to a bus, the
/// limiter, lanes that are edited, turned off and removed while they play, and all the ways to
/// get from automated to manual values and back.
#[test]
fn automation_does_not_allocate() {
    use AutomationTarget::{BusGain, BusPan, MasterGain, TrackGain, TrackPan, TrackSendLevel};
    let mut input = arrangement();
    let mixer = &mut input.0;
    for track_id in 3..=TRACKS {
        mixer.remove_track(track_id);
    }
    mixer.master.limiter = true;
    mixer.add_bus(1, "Reverb").unwrap();
    mixer.add_send(1, 1).unwrap();
    let (mut clap, clap_processor) = test_plugin::slot::<2>(RATE, 1024);
    let (mut vst3, vst3_processor) = vst3_test_plugin::slot(RATE, 1024);
    mixer
        .add_effect(StripId::Track(1), clap.descriptor().clone())
        .unwrap();
    mixer
        .add_effect(StripId::Bus(1), vst3.descriptor().clone())
        .unwrap();
    let clap_gain = AutomationTarget::param(StripId::Track(1), GAIN_ID);
    let targets = [
        (TrackGain(1), -20.0, 0.0),
        (TrackPan(1), -1.0, 0.0),
        (
            TrackSendLevel {
                track_id: 1,
                bus_id: 1,
            },
            -30.0,
            6.0,
        ),
        (BusGain(1), 0.0, -20.0),
        (BusPan(1), -1.0, 1.0),
        (MasterGain, 0.0, 6.0),
        (clap_gain, 0.5, 2.0),
        (
            AutomationTarget::param(StripId::Bus(1), vst3_test_plugin::GAIN_ID),
            0.0,
            1.0,
        ),
        (
            AutomationTarget::param(StripId::Bus(1), vst3_test_plugin::MODE_ID),
            0.0,
            3.0,
        ),
    ];
    for (target, first, last) in targets {
        // Up and down again, many times within a second.
        for step in 0..50 {
            let command = EditCommand::AddAutomationPoint {
                target,
                beat: f64::from(step) / 25.0,
                value: if step % 2 == 0 { first } else { last },
            };
            command.apply(mixer).unwrap();
        }
    }
    let snapshot = |input: &(Arrangement, ClipSamples), plugins: [Option<_>; 2]| {
        let mut snapshot = ArrangementSnapshot::new(&input.0, &input.1, RATE).unwrap();
        let strips = [StripId::Track(1), StripId::Bus(1)];
        for ((strip, instance), plugin) in strips.into_iter().zip(7..).zip(plugins) {
            snapshot.set_plugin(strip, instance, plugin);
        }
        snapshot
    };
    let plugins = [Some(clap_processor), Some(vst3_processor)];
    let (mut engine, mut callback, mut telemetry) = playing(snapshot(&input, plugins));
    let mut out = [0.0_f32; FRAMES * 2];
    let mut values = Vec::with_capacity(CALLS);
    assert_no_alloc(|| {
        for _ in 0..CALLS {
            callback(&mut out);
            values.push(telemetry.read().params.values()[0]);
        }
    });
    let [lowest, highest] = [f64::min, f64::max].map(|f| values.iter().copied().reduce(f).unwrap());
    assert!(lowest < 0.6 && highest > 1.9, "{lowest} to {highest}");

    let enable = |target, on| EditCommand::SetAutomationMode {
        target,
        mode: read_if(on),
    };
    for call in 0..CALLS {
        let (target, ..) = targets[call % targets.len()];
        let command = match call % 4 {
            0 => enable(target, false),
            1 => enable(target, true),
            2 => EditCommand::MoveAutomationPoint {
                target,
                index: call % 7,
                beat: 0.1,
                value: 0.3,
            },
            _ => EditCommand::DeleteAutomationPoint { target, index: 0 },
        };
        command.apply(&mut input.0).unwrap();
        let manual = (call % 5) as f64 / 5.0;
        clap.set_param(GAIN_ID, manual).unwrap();
        vst3.set_param(vst3_test_plugin::GAIN_ID, manual).unwrap();
        for command in [
            RtCommand::Seek(call as u64 * 100),
            if call % 3 == 0 {
                RtCommand::Pause
            } else {
                RtCommand::Play
            },
        ] {
            engine.send(command).unwrap();
        }
        engine.set_snapshot(snapshot(&input, [None, None]));
        assert_no_alloc(|| {
            callback(&mut out);
            callback(&mut out);
        });
        for mut retired in engine.take_retired() {
            let snapshot = Arc::get_mut(&mut retired).unwrap();
            assert!(snapshot.take_plugins().is_empty());
        }
        vst3.update();
        let now = *telemetry.read();
        if call % 3 == 0 {
            assert_eq!(now.params.values(), [manual]);
        }
        assert!(out.iter().all(|sample| sample.abs() <= LIMITER_CEILING));
    }

    // Everything that is left returns to the values set by hand.
    clap.set_param(GAIN_ID, 0.75).unwrap();
    input.0.automation.clear();
    engine.set_snapshot(snapshot(&input, [None, None]));
    engine.send(RtCommand::Play).unwrap();
    assert_no_alloc(|| callback(&mut out));
    assert_eq!(telemetry.read().params.values(), [0.75]);
    drop(engine.take_retired());
    engine.set_snapshot(ArrangementSnapshot::empty());
    assert_no_alloc(|| callback(&mut out));
    let mut retired = engine.take_retired().remove(0);
    let mut returned = Arc::get_mut(&mut retired).unwrap().take_plugins();
    assert_eq!(returned.len(), 2);
    vst3.close(returned.remove(1).1);
    clap.close(returned.remove(0).1);
}

/// Notes on the whole way that there is: from a MIDI clip and from a MIDI device at the same time,
/// through the synthesizer, the track's plugin, a send, a bus and the limiter. All of it is
/// recorded, and in the meantime the notes, the instrument and everything about the track change,
/// and playback stops, jumps and loops.
#[test]
fn midi_does_not_allocate() {
    let mut input = arrangement();
    let mixer = &mut input.0;
    for track_id in 3..=TRACKS {
        mixer.remove_track(track_id);
    }
    mixer.master.limiter = true;
    mixer.add_bus(1, "Reverb").unwrap();
    mixer.add_send(1, 1).unwrap();
    mixer.set_loop_range(Some(TimeSelection {
        start: 0.0,
        end: samples_to_beats(1_777, DEFAULT_BPM, RATE),
    }));
    mixer.tracks[0].armed = true;
    mixer.tracks[0].input_source = InputSource::Midi;
    // Chords of 20 notes, more than there are voices, many times per buffer.
    let notes = (0..2_000).map(|index| MidiNote {
        pitch: 30 + index as u8 % 20 * 4,
        velocity: 1 + index as u8 % 127,
        start_beat: f64::from(index / 20) / 200.0,
        length_beats: f64::from(1 + index % 7) / 300.0,
        channel: 0,
    });
    let id = mixer.new_clip_id();
    let clips = vec![MidiClip {
        id,
        track_id: 1,
        start_beat: 0.0,
        length_beats: 8.0,
        name: "Notes".into(),
        notes: notes.collect(),
    }];
    let add = EditCommand::AddMidiClips { clips };
    add.apply(mixer).unwrap();

    let (mut slot, plugin) = test_plugin::slot::<2>(RATE, 1024);
    slot.set_param(GAIN_ID, 2.0).unwrap();
    let synth = || InstrumentProcessor::new(&SynthParams::default().into(), RATE).1;
    // The instrument is `None` if the audio thread has it already.
    let snapshot = |input: &(Arrangement, ClipSamples), plugin, synth, leaving| {
        let mut snapshot = ArrangementSnapshot::new(&input.0, &input.1, RATE).unwrap();
        snapshot.set_plugin(StripId::Track(1), 7, plugin);
        snapshot.set_instrument(1, 8, synth, leaving);
        snapshot
    };
    input.0.tracks[0].instrument = Some(InstrumentKind::Synth);
    let first = snapshot(&input, Some(plugin), Some(synth()), false);
    let (mut engine, mut callback, mut telemetry, mut keyboard) = playing_with_midi(first);
    engine.send(RtCommand::SetLoop(true)).unwrap();
    let mut out = [0.0_f32; FRAMES * 2];
    let live: Vec<MidiEvent> = (0..64)
        .map(|index| match index % 3 {
            0 => MidiEvent::note_off(0, 60 + index / 3),
            _ => MidiEvent::note_on(0, 60 + index / 3, 100),
        })
        .collect();

    assert_no_alloc(|| {
        for _ in 0..CALLS {
            keyboard.inject(&live);
            callback(&mut out);
        }
    });
    assert!(out.iter().any(|sample| sample.abs() > 0.5));
    let now = *telemetry.read();
    assert!(now.position <= 1_777 && now.bus_levels.get(0)[0] > 0.1);
    assert_eq!((now.midi_events_dropped, now.recording), (0, false));

    // Nobody collects the recording, so its queue gets full as well.
    engine.send(RtCommand::Record { audio: false }).unwrap();
    assert_no_alloc(|| {
        for _ in 0..CALLS {
            keyboard.inject(&live);
            callback(&mut out);
        }
    });
    let now = *telemetry.read();
    assert!(now.recording && now.position > CALLS * FRAMES);
    let expected = CALLS * live.len() - MAX_MIDI_QUEUE;
    assert!((expected..expected + 100).contains(&(now.midi_events_dropped as usize)));

    for call in 0..CALLS {
        let mixer = &mut input.0;
        mixer.tracks[0].armed = call % 3 != 0;
        mixer.tracks[0].mute = call % 5 == 0;
        mixer.tracks[0].set_gain(1.0 - call as f32 / 200.0);
        let command = match call % 4 {
            0 => EditCommand::MoveNote {
                clip_id: id,
                note_index: call,
                start_beat: 0.01,
                pitch: 90,
            },
            1 => EditCommand::DeleteNotes {
                clip_id: id,
                note_indices: vec![call],
            },
            2 => EditCommand::MoveClip {
                clip_id: id,
                track_id: 1 + call as u64 / 4 % 2,
                start_beat: 0.0,
            },
            _ => EditCommand::ResizeNote {
                clip_id: id,
                note_index: call,
                length_beats: 5.0,
            },
        };
        command.apply(mixer).unwrap();
        for command in [
            RtCommand::StopRecord,
            RtCommand::Seek(call as u64 * 10),
            RtCommand::SelectPlugin(StripId::Track(1 + call as u64 % 3).into()),
            match call % 4 {
                0 => RtCommand::Pause,
                1 => RtCommand::Record { audio: false },
                2 => RtCommand::ReleaseNotes,
                _ => RtCommand::Play,
            },
        ] {
            engine.send(command).unwrap();
        }
        // Goes away and comes back.
        let removed = call % 10 == 9;
        let returning = (call % 10 == 0 && call > 0).then(synth);
        input.0.tracks[0].instrument = (!removed).then_some(InstrumentKind::Synth);
        engine.set_snapshot(snapshot(&input, None, returning, removed));
        assert_no_alloc(|| {
            keyboard.inject(&live);
            callback(&mut out);
            callback(&mut out);
        });
        assert!(out.iter().all(|sample| sample.abs() <= LIMITER_CEILING));
        for mut retired in engine.take_retired() {
            let snapshot = Arc::get_mut(&mut retired).unwrap();
            assert!(snapshot.take_plugins().is_empty());
            let returned = snapshot.take_instruments();
            assert_eq!(returned.len(), usize::from(call > 0 && call % 10 == 0));
        }
        // Every recording has a start and an end, no matter how full the queue was.
        let marks =
            std::iter::from_fn(|| engine.take_recorded()).filter_map(|recorded| match recorded {
                Recorded::Started { .. } => Some(true),
                Recorded::Event { .. } => None,
                Recorded::Stopped { .. } => Some(false),
            });
        let marks: Vec<bool> = marks.collect();
        let expected: &[bool] = match call {
            0 => &[true, false],
            _ if call % 4 == 1 => &[true],
            _ if call % 4 == 2 => &[false],
            _ => &[],
        };
        assert_eq!(marks, expected, "{call}");
    }

    engine.set_snapshot(ArrangementSnapshot::empty());
    assert_no_alloc(|| callback(&mut out));
    let mut retired = engine.take_retired().remove(0);
    let snapshot = Arc::get_mut(&mut retired).unwrap();
    assert_eq!(snapshot.take_instruments().len(), 1);
    slot.close(snapshot.take_plugins().remove(0).1);
}

/// An input device that delivers its buffers while two tracks monitor it, one of them through a plugin.
/// Next to them, there is a track with notes, a bus and the limiter. The input is recorded, too fast, too
/// slow, replaced and taken away, and new snapshots change what the tracks listen to.
#[test]
fn monitoring_and_recording_an_input_does_not_allocate() {
    let mut input = arrangement();
    let mixer = &mut input.0;
    for track_id in 4..=TRACKS {
        mixer.remove_track(track_id);
    }
    mixer.clips.clear();
    mixer.master.limiter = true;
    mixer.add_bus(1, "Reverb").unwrap();
    mixer.add_send(1, 1).unwrap();
    for track in &mut mixer.tracks[..2] {
        (track.armed, track.monitor) = (true, true);
        track.input_source = InputSource::Audio;
    }
    mixer.set_instrument(3, Some(InstrumentKind::Synth));
    let clips = vec![MidiClip {
        id: mixer.new_clip_id(),
        track_id: 3,
        start_beat: 0.0,
        length_beats: 400.0,
        name: "Notes".into(),
        notes: vec![MidiNote {
            pitch: 60,
            velocity: 100,
            start_beat: 0.0,
            length_beats: 400.0,
            channel: 0,
        }],
    }];
    EditCommand::AddMidiClips { clips }.apply(mixer).unwrap();

    let (slot, plugin) = test_plugin::slot::<2>(RATE, 1024);
    let (_, synth) = InstrumentProcessor::new(&SynthParams::default().into(), RATE);
    let snapshot = |input: &(Arrangement, ClipSamples), plugin, synth| {
        let mut snapshot = ArrangementSnapshot::new(&input.0, &input.1, RATE).unwrap();
        snapshot.set_plugin(StripId::Track(1), 7, plugin);
        snapshot.set_instrument(3, 8, synth, false);
        snapshot
    };
    let first = snapshot(&input, Some(plugin), Some(synth));
    let (mut engine, mut callback, mut telemetry) = playing(first);
    let (mut microphone, receiver) = input_channel(FRAMES as u32, FRAMES as u32);
    engine.set_input(Some(receiver));
    // Both channels of the device.
    let buffer = [0.25_f32; FRAMES * 2];
    // Longer than a block of the mixer.
    let mut out = [0.0_f32; 2_500 * 2];
    let (short, _) = out.split_at_mut(FRAMES * 2);
    assert_no_alloc(|| {
        for _ in 0..CALLS {
            microphone.send(&buffer, 2);
            callback(short);
        }
    });
    let now = *telemetry.read();
    assert!(now.input_active && now.input_peak == 0.25);
    assert_eq!((now.input_underruns, now.input_dropped), (0, 0));
    for level in [0, 1, 2].map(|track| now.levels.get(track)[0]) {
        assert!(level > 0.1, "{level}");
    }
    assert!(now.bus_levels.get(0)[0] > 0.1);

    // The same while recording. A thread like the one that writes the file empties the queue.
    let mut recorded = engine.audio_recorded().take().unwrap();
    engine.send(RtCommand::Record { audio: true }).unwrap();
    let samples = std::thread::spawn(move || {
        let start = Instant::now();
        let mut samples = Vec::new();
        while samples.len() < CALLS * FRAMES && start.elapsed() < Duration::from_secs(20) {
            recorded.receive(&mut samples);
            std::thread::yield_now();
        }
        assert_eq!(recorded.take_dropped(), 0);
        samples
    });
    assert_no_alloc(|| {
        for _ in 0..CALLS {
            microphone.send(&buffer, 2);
            callback(short);
        }
    });
    let now = *telemetry.read();
    assert!(now.recording && now.levels.get(0)[0] > 0.1);
    assert_eq!(now.recorded_samples, CALLS * FRAMES);
    assert_eq!(samples.join().unwrap(), [0.25; CALLS * FRAMES]);
    // From here on, nobody does, so the queue gets full.
    engine.send(RtCommand::StopRecord).unwrap();

    let mut inputs = Vec::new();
    for call in 0..CALLS {
        let command = match call % 10 {
            0 => RtCommand::Record { audio: true },
            7 => RtCommand::StopRecord,
            8 => RtCommand::Record { audio: false },
            9 => RtCommand::Seek(0),
            _ => RtCommand::Play,
        };
        engine.send(command).unwrap();
        let sources = [InputSource::Audio, InputSource::Midi, InputSource::None];
        for (index, track) in input.0.tracks.iter_mut().enumerate() {
            track.monitor = (call + index) % 3 != 0;
            track.armed = (call + index) % 5 != 0;
            track.input_source = sources[(call / 4 + index) % 3];
        }
        engine.set_snapshot(snapshot(&input, None, None));
        if call % 7 == 3 {
            let (sender, receiver) = input_channel(64, 64);
            inputs.push(std::mem::replace(&mut microphone, sender));
            engine.set_input((call % 2 == 0).then_some(receiver));
        }
        assert_no_alloc(|| {
            // From nothing at all to more than there is room for.
            for _ in 0..call % 12 {
                microphone.send(&buffer, 2);
            }
            callback(&mut out[..FRAMES * 2]);
            callback(&mut out);
        });
        assert!(out.iter().all(|sample| sample.abs() <= LIMITER_CEILING));
        // The note goes on through all of this, apart from the jumps.
        if call < 9 {
            assert!(telemetry.read().levels.get(2)[0] > 0.05, "{call}");
        }
        for mut retired in engine.take_retired() {
            let snapshot = Arc::get_mut(&mut retired).unwrap();
            assert!(snapshot.take_plugins().is_empty());
            assert!(snapshot.take_instruments().is_empty());
        }
    }

    engine.set_snapshot(ArrangementSnapshot::empty());
    engine.set_input(None);
    assert_no_alloc(|| callback(&mut out));
    assert!(!telemetry.read().input_active);
    let mut retired = engine.take_retired().remove(0);
    let last = Arc::get_mut(&mut retired).unwrap();
    slot.close(last.take_plugins().remove(0).1);
}

/// The synthesizer with everything that can move at once: notes from a clip, automation of its
/// gain and cutoff, and changes of all parameters by the user in the meantime. It goes through a
/// plugin, a send, a bus and the limiter.
#[test]
fn the_synthesizer_with_automation_does_not_allocate() {
    let mut input = arrangement();
    let mixer = &mut input.0;
    for track_id in 2..=TRACKS {
        mixer.remove_track(track_id);
    }
    mixer.clips.clear();
    mixer.master.limiter = true;
    mixer.add_bus(1, "Reverb").unwrap();
    mixer.add_send(1, 1).unwrap();
    mixer.set_loop_range(Some(TimeSelection {
        start: 0.0,
        end: 4.0,
    }));
    mixer.set_instrument(1, Some(InstrumentKind::Synth));
    let notes = (0..64).map(|index| MidiNote {
        pitch: 36 + index as u8 % 48,
        velocity: 100,
        start_beat: f64::from(index) / 16.0,
        length_beats: 0.4,
        channel: 0,
    });
    let clips = vec![MidiClip {
        id: mixer.new_clip_id(),
        track_id: 1,
        start_beat: 0.0,
        length_beats: 4.0,
        name: "Notes".into(),
        notes: notes.collect(),
    }];
    EditCommand::AddMidiClips { clips }.apply(mixer).unwrap();
    let target = |param_id| AutomationTarget::InstrumentParam {
        track_id: 1,
        param_id,
    };
    for (param_id, beat, value) in [
        (synth::GAIN, 0.0, 0.2),
        (synth::GAIN, 4.0, 1.0),
        (synth::CUTOFF, 0.0, 100.0),
        (synth::CUTOFF, 2.0, 15_000.0),
        (synth::CUTOFF, 4.0, 200.0),
    ] {
        let add = EditCommand::AddAutomationPoint {
            target: target(param_id),
            beat,
            value,
        };
        add.apply(mixer).unwrap();
    }

    let mut params = SynthParams::default();
    let (mut control, instrument) = InstrumentProcessor::new(&params.into(), RATE);
    let (slot, plugin) = test_plugin::slot::<2>(RATE, 1024);
    let snapshot = |input: &(Arrangement, ClipSamples), plugin, instrument| {
        let mut snapshot = ArrangementSnapshot::new(&input.0, &input.1, RATE).unwrap();
        snapshot.set_plugin(StripId::Track(1), 7, plugin);
        snapshot.set_instrument(1, 8, instrument, false);
        snapshot
    };
    let first = snapshot(&input, Some(plugin), Some(instrument));
    let (mut engine, mut callback, mut telemetry) = playing(first);
    engine.send(RtCommand::SetLoop(true)).unwrap();
    let mut out = [0.0_f32; FRAMES * 2];
    assert_no_alloc(|| {
        for _ in 0..CALLS {
            callback(&mut out);
        }
    });
    let now = *telemetry.read();
    assert!(now.levels.get(0)[0] > 0.05 && now.bus_levels.get(0)[0] > 0.05);

    for call in 0..CALLS {
        // Moves every slider, and turns the lanes on and off.
        for info in SynthParams::INFO {
            let part = (call as f64 * 0.37 + f64::from(info.id)).sin().abs();
            params.set(info.id, info.min + part * (info.max - info.min));
        }
        control.send(&params.into());
        if call % 5 == 0 {
            let switch = EditCommand::SetAutomationMode {
                target: target(synth::CUTOFF),
                mode: read_if(call % 10 != 0),
            };
            switch.apply(&mut input.0).unwrap();
            engine.set_snapshot(snapshot(&input, None, None));
        }
        assert_no_alloc(|| {
            callback(&mut out);
            callback(&mut out);
        });
        assert!(out.iter().all(|sample| sample.abs() <= LIMITER_CEILING));
        drop(engine.take_retired());
    }

    engine.set_snapshot(ArrangementSnapshot::empty());
    assert_no_alloc(|| callback(&mut out));
    let mut retired = engine.take_retired().remove(0);
    let last = Arc::get_mut(&mut retired).unwrap();
    assert_eq!(last.take_instruments().len(), 1);
    slot.close(last.take_plugins().remove(0).1);
}

/// The same for the sampler, with automation of its gain and release. Another sample, and another
/// instrument in its place, get to the audio thread and back while it plays.
#[test]
fn the_sampler_with_automation_does_not_allocate() {
    let mut input = arrangement();
    let mixer = &mut input.0;
    for track_id in 2..=TRACKS {
        mixer.remove_track(track_id);
    }
    mixer.clips.clear();
    mixer.master.limiter = true;
    mixer.add_bus(1, "Reverb").unwrap();
    mixer.add_send(1, 1).unwrap();
    mixer.set_loop_range(Some(TimeSelection {
        start: 0.0,
        end: 4.0,
    }));
    mixer.set_instrument(1, Some(InstrumentKind::Sampler));
    // More than there are voices, and longer than the sample as well as shorter.
    let notes = (0..64).map(|index| MidiNote {
        pitch: 36 + index as u8 % 48,
        velocity: 100,
        start_beat: f64::from(index) / 16.0,
        length_beats: if index % 2 == 0 { 2.0 } else { 0.1 },
        channel: 0,
    });
    let clips = vec![MidiClip {
        id: mixer.new_clip_id(),
        track_id: 1,
        start_beat: 0.0,
        length_beats: 4.0,
        name: "Notes".into(),
        notes: notes.collect(),
    }];
    EditCommand::AddMidiClips { clips }.apply(mixer).unwrap();
    let target = |param_id| AutomationTarget::InstrumentParam {
        track_id: 1,
        param_id,
    };
    for (param_id, beat, value) in [
        (sampler::GAIN, 0.0, 0.2),
        (sampler::GAIN, 4.0, 1.0),
        (sampler::RELEASE, 0.0, 0.001),
        (sampler::RELEASE, 2.0, 1.5),
        (sampler::RELEASE, 4.0, 0.01),
    ] {
        let add = EditCommand::AddAutomationPoint {
            target: target(param_id),
            beat,
            value,
        };
        add.apply(mixer).unwrap();
    }

    // Any sample rate will do.
    let sample = |sample_rate: u32| {
        let wave = (0..sample_rate).map(|frame| [(frame as f32 * 0.05).sin(), 0.5]);
        Some(Sample {
            path: "a.wav".into(),
            audio: Some(Arc::new(SampleAudio {
                frames: wave.collect(),
                sample_rate,
                channels: 2,
            })),
        })
    };
    let settings = SamplerSettings {
        sample: sample(44_100),
        ..SamplerSettings::default()
    };
    let mut settings = InstrumentSettings::from(settings);
    let (mut control, instrument) = InstrumentProcessor::new(&settings, RATE);
    let (slot, plugin) = test_plugin::slot::<2>(RATE, 1024);
    let snapshot = |input: &(Arrangement, ClipSamples), plugin, instance, instrument, leaving| {
        let mut snapshot = ArrangementSnapshot::new(&input.0, &input.1, RATE).unwrap();
        snapshot.set_plugin(StripId::Track(1), 7, plugin);
        snapshot.set_instrument(1, instance, instrument, leaving);
        snapshot
    };
    let first = snapshot(&input, Some(plugin), 8, Some(instrument), false);
    let (mut engine, mut callback, mut telemetry) = playing(first);
    engine.send(RtCommand::SetLoop(true)).unwrap();
    let mut out = [0.0_f32; FRAMES * 2];
    assert_no_alloc(|| {
        for _ in 0..CALLS {
            callback(&mut out);
        }
    });
    let now = *telemetry.read();
    assert!(now.levels.get(0)[0] > 0.05 && now.bus_levels.get(0)[0] > 0.05);

    let mut instance = 8;
    for call in 0..CALLS {
        for info in SamplerSettings::INFO {
            let part = (call as f64 * 0.37 + f64::from(info.id)).sin().abs();
            settings.set(info.id, info.min + part * (info.max - info.min));
        }
        control.send(&settings);
        if call % 5 == 0 {
            let switch = EditCommand::SetAutomationMode {
                target: target(sampler::RELEASE),
                mode: read_if(call % 10 != 0),
            };
            switch.apply(&mut input.0).unwrap();
            // The notes go on with the same sample.
            engine.set_snapshot(snapshot(&input, None, instance, None, false));
        }
        if call % 20 == 10 {
            // The old one fades out, and the next one follows.
            assert_no_alloc(|| callback(&mut out));
            engine.take_retired().clear();
            engine.set_snapshot(snapshot(&input, None, instance, None, true));
            assert_no_alloc(|| callback(&mut out));
            engine.take_retired().clear();
            let next = match call % 40 {
                10 => SynthParams::default().into(),
                _ => SamplerSettings {
                    sample: sample(48_000),
                    ..SamplerSettings::default()
                }
                .into(),
            };
            let (next_control, next_instrument) = InstrumentProcessor::new(&next, RATE);
            (control, settings) = (next_control, next);
            instance += 1;
            engine.set_snapshot(snapshot(
                &input,
                None,
                instance,
                Some(next_instrument),
                false,
            ));
            assert_no_alloc(|| callback(&mut out));
            // The sample comes back in one piece, and is dropped here.
            let mut retired = engine.take_retired();
            let old = Arc::get_mut(&mut retired[0]).unwrap();
            assert_eq!(old.take_instruments().len(), 1);
        }
        assert_no_alloc(|| {
            callback(&mut out);
            callback(&mut out);
        });
        assert!(out.iter().all(|sample| sample.abs() <= LIMITER_CEILING));
        drop(engine.take_retired());
    }

    engine.set_snapshot(ArrangementSnapshot::empty());
    assert_no_alloc(|| callback(&mut out));
    let mut retired = engine.take_retired().remove(0);
    let last = Arc::get_mut(&mut retired).unwrap();
    assert_eq!(last.take_instruments().len(), 1);
    slot.close(last.take_plugins().remove(0).1);
}

/// Plugins as instruments, with notes from a clip and from a MIDI device at the same time, automation, a
/// plugin on the same track, a send, a bus and the limiter. Snapshots that only change values must not
/// interrupt the notes, and the plugin comes back in the end.
#[test]
fn instrument_plugins_do_not_make_the_callback_allocate() {
    for (slot, instrument) in [
        test_plugin::instrument_slot(RATE, 1024),
        vst3_test_plugin::instrument_slot(RATE, 1024),
    ] {
        play_instrument_plugin(slot, instrument);
    }
}

fn play_instrument_plugin(mut slot: PluginSlot, instrument: Box<PluginProcessor>) {
    let mut input = arrangement();
    let mixer = &mut input.0;
    for track_id in 2..=TRACKS {
        mixer.remove_track(track_id);
    }
    mixer.clips.clear();
    mixer.master.limiter = true;
    mixer.add_bus(1, "Reverb").unwrap();
    mixer.add_send(1, 1).unwrap();
    mixer.set_loop_range(Some(TimeSelection {
        start: 0.0,
        end: 4.0,
    }));
    mixer.set_instrument_plugin(1, slot.descriptor().clone());
    mixer.tracks[0].armed = true;
    // One that is held all the time, and many short ones.
    let short = (0..256).map(|index| MidiNote {
        pitch: 36 + index as u8 % 48,
        velocity: 20,
        start_beat: f64::from(index) / 64.0,
        length_beats: 0.1,
        channel: 0,
    });
    let long = MidiNote {
        pitch: 100,
        velocity: 127,
        start_beat: 0.0,
        length_beats: 4.0,
        channel: 0,
    };
    let clips = vec![MidiClip {
        id: mixer.new_clip_id(),
        track_id: 1,
        start_beat: 0.0,
        length_beats: 4.0,
        name: "Notes".into(),
        notes: short.chain([long]).collect(),
    }];
    EditCommand::AddMidiClips { clips }.apply(mixer).unwrap();
    let params = slot.params();
    let is_level = |param: &ParamInfo| param.name == "Level" || param.name == "Gain";
    let level = params.iter().position(is_level).unwrap();
    let target = |place| AutomationTarget::InstrumentParam {
        track_id: 1,
        param_id: plugin_param_id(place).unwrap(),
    };
    for (place, beat, value) in [(0, 0.0, 0.3), (0, 4.0, 1.0), (1, 0.0, 0.4), (1, 3.0, 0.9)] {
        let add = EditCommand::AddAutomationPoint {
            target: target(place),
            beat,
            value,
        };
        add.apply(mixer).unwrap();
    }

    let (effect_slot, effect) = test_plugin::slot::<2>(RATE, 1024);
    let snapshot = |input: &(Arrangement, ClipSamples), effect, instrument| {
        let mut snapshot = ArrangementSnapshot::new(&input.0, &input.1, RATE).unwrap();
        snapshot.set_plugin(StripId::Track(1), 7, effect);
        snapshot.set_plugin(StripId::Instrument(1), 8, instrument);
        snapshot
    };
    let first = snapshot(&input, Some(effect), Some(instrument));
    let (mut engine, mut callback, mut reader, mut midi) = playing_with_midi(first);
    engine.send(RtCommand::SetLoop(true)).unwrap();
    let select = RtCommand::SelectPlugin(StripId::Instrument(1).into());
    engine.send(select).unwrap();
    let mut out = [0.0_f32; FRAMES * 2];
    // More than a whole turn of the loop.
    for call in 0..4 * CALLS {
        for pitch in 60..64 {
            let event = match call % 2 {
                0 => MidiEvent::note_on(0, pitch, 30),
                _ => MidiEvent::note_off(0, pitch),
            };
            midi.send(event);
        }
        if call % 7 == 0 {
            let part = call as f64 / (4 * CALLS) as f64;
            slot.set_param(params[level].id, 0.3 + part / 2.0).unwrap();
        }
        if call % 10 == 5 {
            // Nothing but values. The notes go on, so there is no moment of silence.
            input.0.tracks[0].set_pan(if call % 20 == 5 { -0.5 } else { -0.4 });
            let switch = EditCommand::SetAutomationMode {
                target: target(level),
                mode: read_if(call % 20 == 5),
            };
            switch.apply(&mut input.0).unwrap();
            engine.set_snapshot(snapshot(&input, None, None));
        }
        assert_no_alloc(|| callback(&mut out));
        drop(engine.take_retired());
        assert!(out.iter().all(|sample| sample.abs() <= LIMITER_CEILING));
        // The note that is held is louder than all others can hide.
        assert!(
            call < 2 || out.iter().step_by(2).all(|left| *left > 0.05),
            "{call}"
        );
    }
    let now = *reader.read();
    assert!(now.levels.get(0)[0] > 0.05 && now.bus_levels.get(0)[0] > 0.05);
    assert_eq!(now.plugin_place, Some(StripId::Instrument(1).into()));
    assert_eq!(now.params.values().len(), 2);

    engine.set_snapshot(ArrangementSnapshot::empty());
    assert_no_alloc(|| callback(&mut out));
    let mut retired = engine.take_retired().remove(0);
    let last = Arc::get_mut(&mut retired).unwrap();
    // A plugin does not count as one of the program's own instruments.
    assert!(last.take_instruments().is_empty());
    let mut plugins = last.take_plugins();
    plugins.sort_by_key(|(instance, _)| *instance);
    let (_, instrument) = plugins.remove(1);
    slot.close(instrument);
    effect_slot.close(plugins.remove(0).1);
}

/// Plugins with a latency everywhere, in both formats, so that every path has to wait for others. In the
/// meantime, automation moves their parameters, a track monitors the audio input, notes play, and the
/// limiter works. Latencies grow and shrink all the time, so there are delay lines that take over the memory
/// of old ones, copy from them, or are not needed any more, and paths that fade out and in again.
#[test]
fn waiting_for_plugins_does_not_make_the_callback_allocate() {
    let mut input = arrangement();
    let mixer = &mut input.0;
    for track_id in 4..=TRACKS {
        mixer.remove_track(track_id);
    }
    mixer.master.limiter = true;
    mixer.add_bus(1, "Reverb").unwrap();
    for track_id in 1..=3 {
        mixer.add_send(track_id, 1).unwrap();
    }
    let end = 2.0;
    mixer.set_loop_range(Some(TimeSelection { start: 0.0, end }));
    let track = &mut mixer.tracks[1];
    (track.armed, track.monitor) = (true, true);
    track.input_source = InputSource::Audio;

    let mut plugins = Vec::new();
    vst3_test_plugin::set_latency(300);
    for (index, place) in [
        StripId::Track(1),
        StripId::Track(2),
        StripId::Bus(1),
        StripId::Instrument(3),
    ]
    .into_iter()
    .enumerate()
    {
        let (slot, processor) = match index {
            0 => test_delay::slot(1_000, RATE, 1024),
            1 => vst3_test_plugin::slot(RATE, 1024),
            2 => test_delay::slot(5_000, RATE, 1024),
            _ => vst3_test_plugin::instrument_slot(RATE, 1024),
        };
        let descriptor = slot.descriptor().clone();
        if let StripId::Instrument(track_id) = place {
            mixer.set_instrument_plugin(track_id, descriptor);
        } else {
            mixer.add_effect(place, descriptor).unwrap();
            for beat in 0..32 {
                let add = EditCommand::AddAutomationPoint {
                    target: AutomationTarget::param(place, GAIN_ID),
                    beat: f64::from(beat) / 16.0,
                    value: f64::from(beat % 2) / 2.0 + 0.5,
                };
                add.apply(mixer).unwrap();
            }
        }
        plugins.push((place, index as u64 + 10, slot, Some(processor)));
    }
    let clips = vec![MidiClip {
        id: mixer.new_clip_id(),
        track_id: 3,
        start_beat: 0.0,
        length_beats: end,
        name: "Notes".into(),
        notes: vec![MidiNote {
            pitch: 60,
            velocity: 50,
            start_beat: 0.0,
            length_beats: end,
            channel: 0,
        }],
    }];
    EditCommand::AddMidiClips { clips }.apply(mixer).unwrap();

    type Plugin = (StripId, u64, PluginSlot, Option<Box<PluginProcessor>>);
    let snapshot = |input: &(Arrangement, ClipSamples), plugins: &mut [Plugin], bus: u32| {
        let mut snapshot = ArrangementSnapshot::new(&input.0, &input.1, RATE).unwrap();
        for (place, instance, _, processor) in plugins {
            snapshot.set_plugin(*place, *instance, processor.take());
        }
        snapshot.compensate(|place| match place.strip {
            StripId::Track(1) => 1_000,
            StripId::Bus(_) => bus,
            _ => 300,
        });
        snapshot
    };
    let first = snapshot(&input, &mut plugins, 5_000);
    assert_eq!(first.latency().total, 6_000);
    let (mut engine, mut callback, mut telemetry) = playing(first);
    let (mut microphone, receiver) = input_channel(FRAMES as u32, FRAMES as u32);
    engine.set_input(Some(receiver));
    engine.send(RtCommand::SetLoop(true)).unwrap();
    let buffer = [0.25_f32; FRAMES * 2];
    let mut out = [0.0_f32; FRAMES * 2];
    for call in 0..2 * CALLS {
        // What the plugins are said to do does not matter here, only that it changes.
        let bus = [5_000, 5_000, 9_000, 0, 30_000, 700][call / 7 % 6];
        input.0.tracks[0].set_gain(0.5 + (call % 10) as f32 / 20.0);
        let (_, _, slot, _) = &mut plugins[call % 4];
        slot.set_param(GAIN_ID, (call % 10) as f64 / 10.0).unwrap();
        engine.set_snapshot(snapshot(&input, &mut plugins, bus));
        assert_no_alloc(|| {
            for _ in 0..2 {
                microphone.send(&buffer, 2);
                callback(&mut out);
            }
        });
        assert!(engine.is_ready_for_snapshot());
        for mut retired in engine.take_retired() {
            let snapshot = Arc::get_mut(&mut retired).unwrap();
            assert!(snapshot.take_plugins().is_empty());
        }
        assert!(out.iter().all(|sample| sample.abs() <= LIMITER_CEILING));
        let now = *telemetry.read();
        assert_eq!(now.longest_latency, 1_000 + bus);
        assert_eq!(now.exceeds_compensation(), bus == 30_000);
    }
    assert_no_alloc(|| {
        for _ in 0..40 {
            callback(&mut out);
        }
    });
    assert!(telemetry.read().bus_levels.get(0)[0] > 0.1);

    engine.set_snapshot(ArrangementSnapshot::empty());
    assert_no_alloc(|| {
        callback(&mut out);
        callback(&mut out);
    });
    let mut retired = engine.take_retired().remove(0);
    let returned = Arc::get_mut(&mut retired).unwrap().take_plugins();
    assert_eq!(returned.len(), 4);
    for (instance, processor) in returned {
        let index = plugins.iter().position(|plugin| plugin.1 == instance);
        plugins.remove(index.unwrap()).2.close(processor);
    }
}

/// Edits happen on the control thread. All that the audio thread gets is another snapshot,
/// also when undoing and redoing, and it must be able to take that one over like any other.
#[test]
fn edits_during_playback_do_not_make_the_callback_allocate() {
    let mut input = arrangement();
    let (clap, clap_processor) = test_plugin::slot::<2>(RATE, 1024);
    let (vst3, vst3_processor) = vst3_test_plugin::slot(RATE, 1024);
    let processors = [Some(clap_processor), Some(vst3_processor)];
    let (mut engine, mut callback, mut telemetry) = playing(with_plugins(&input, processors));
    engine.send(RtCommand::SetLoop(true)).unwrap();
    let mut out = [0.0_f32; FRAMES * 2];
    let mut show = |input: &(Arrangement, ClipSamples)| {
        engine.set_snapshot(with_plugins(input, [None, None]));
        assert_no_alloc(|| {
            callback(&mut out);
            callback(&mut out);
        });
        for mut retired in engine.take_retired() {
            let snapshot = Arc::get_mut(&mut retired).unwrap();
            assert!(snapshot.take_plugins().is_empty());
        }
        let now = *telemetry.read();
        assert!(now.playing && now.loaded_plugin.is_some());
        now.track_count
    };

    let clips = [0, 3].into();
    let clipboard = Clipboard::copy(&input.0, &clips);
    let mut history = UndoStack::default();
    let beat = |samples| samples_to_beats(samples, DEFAULT_BPM, RATE);
    let commands = [
        EditCommand::SplitClip {
            clip_id: 2,
            at_beat: beat(3_000),
        },
        EditCommand::MoveClip {
            clip_id: 2,
            track_id: TRACKS,
            start_beat: 0.0,
        },
        EditCommand::TrimClipLeft {
            clip_id: 5,
            new_start_beat: beat(1_800),
        },
        EditCommand::TrimClipRight {
            clip_id: 5,
            new_length_beats: beat(2_000),
        },
        EditCommand::DuplicateClips { ids: vec![1, 5] },
        EditCommand::PasteClips {
            clipboard,
            track_id: 3,
            start_beat: 0.5,
        },
        EditCommand::DeleteClips { ids: vec![0, 4] },
        EditCommand::SetLoopRange {
            start: 0.0,
            end: beat(1_777),
        },
        EditCommand::SetBpm { bpm: 60.0 },
        EditCommand::RemoveTrack { track_id: 4 },
    ];
    for command in &commands {
        history.push(command, &mut input.0).unwrap();
        show(&input);
    }
    assert_eq!(show(&input), TRACKS as usize - 1);
    while history.undo(&mut input.0).unwrap() {
        show(&input);
    }
    assert_eq!(input.0.clips, arrangement().0.clips);
    while history.redo(&mut input.0).unwrap() {
        show(&input);
    }

    engine.set_snapshot(snapshot(&input));
    assert_no_alloc(|| callback(&mut out));
    let mut retired = engine.take_retired().remove(0);
    let mut returned = Arc::get_mut(&mut retired).unwrap().take_plugins();
    vst3.close(returned.remove(1).1);
    clap.close(returned.remove(0).1);
}

/// If nobody collects old snapshots, the audio thread must not drop them for lack of room.
#[test]
fn a_busy_control_thread_does_not_make_the_callback_free_memory() {
    let input = arrangement();
    let (mut engine, mut callback, _telemetry) = playing(snapshot(&input));
    let mut out = [0.0_f32; FRAMES * 2];
    for _ in 0..5 {
        if engine.is_ready_for_snapshot() {
            engine.set_snapshot(snapshot(&input));
        }
        assert_no_alloc(|| callback(&mut out));
    }
    assert!(!engine.take_retired().is_empty());
}

/// Saves the states of a CLAP and a VST3 plugin again and again while the audio thread plays
/// notes and audio through them. The callback runs on a thread of its own, as in the program, so
/// this is also about the handshake between the two: the CLAP plugin refuses to save if it has to
/// process anything at the same time.
#[test]
fn saving_the_states_of_plugins_does_not_make_the_callback_allocate() {
    let mut input = arrangement();
    let mixer = &mut input.0;
    let notes = (0..64).map(|index| MidiNote {
        pitch: 48 + index as u8 % 24,
        velocity: 100,
        start_beat: f64::from(index) / 16.0,
        length_beats: 0.25,
        channel: 0,
    });
    let clips = vec![MidiClip {
        id: mixer.new_clip_id(),
        track_id: 1,
        start_beat: 0.0,
        length_beats: 4.0,
        name: "Notes".into(),
        notes: notes.collect(),
    }];
    EditCommand::AddMidiClips { clips }.apply(mixer).unwrap();
    mixer.set_loop_range(Some(TimeSelection {
        start: 0.0,
        end: 4.0,
    }));
    mixer.tracks[0].instrument = Some(InstrumentKind::Synth);
    mixer
        .add_effect(StripId::Track(1), test_plugin::descriptor::<2>())
        .unwrap();
    let target = AutomationTarget::param(StripId::Track(1), GAIN_ID);
    for (beat, value) in [(0.0, 0.5), (2.0, 1.5)] {
        let add = EditCommand::AddAutomationPoint {
            target,
            beat,
            value,
        };
        add.apply(mixer).unwrap();
    }
    let (mut clap, clap_processor) = test_plugin::slot::<2>(RATE, 1024);
    let (mut vst3, vst3_processor) = vst3_test_plugin::slot(RATE, 1024);
    clap.set_param(GAIN_ID, 0.75).unwrap();
    let mut first = with_plugins(&input, [Some(clap_processor), Some(vst3_processor)]);
    let params = SynthParams::default();
    let (_control, synth) = InstrumentProcessor::new(&params.into(), RATE);
    first.set_instrument(1, 8, Some(synth), false);
    let (mut engine, mut callback, mut telemetry) = playing(first);
    engine.send(RtCommand::SetLoop(true)).unwrap();

    /// Ends the audio thread, also if something fails.
    struct StopOnDrop<'a>(&'a AtomicBool);
    impl Drop for StopOnDrop<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let _stop = StopOnDrop(&stop);
        scope.spawn(|| {
            let mut out = [0.0_f32; FRAMES * 2];
            while !stop.load(Ordering::Relaxed) {
                assert_no_alloc(|| callback(&mut out));
                std::thread::yield_now();
            }
        });
        for _ in 0..20 {
            for (slot, manual) in [(&mut clap, vec![(GAIN_ID, 0.75)]), (&mut vst3, vec![])] {
                slot.suspend();
                let start = Instant::now();
                while !slot.is_suspended() {
                    assert!(start.elapsed() < Duration::from_secs(5), "no answer");
                    std::thread::yield_now();
                }
                let state = slot.save_state(true);
                slot.resume();
                assert!(matches!(state.data, PluginStateData::Native(_)));
                assert_eq!(state.manual, manual);
            }
        }
    });

    // Both of them are heard again, and nothing has stopped.
    let mut out = [0.0_f32; FRAMES * 2];
    engine.send(RtCommand::Seek(0)).unwrap();
    for _ in 0..3 {
        assert_no_alloc(|| callback(&mut out));
    }
    let now = *telemetry.read();
    assert!(now.playing && now.levels.get(0)[0] > 0.1 && now.levels.get(1)[0] > 0.1);
    drop(callback);
    engine.stop().unwrap();
    let mut processors = engine.take_plugins();
    processors.sort_by_key(|(instance, _)| *instance);
    for (slot, (_, processor)) in [clap, vst3].into_iter().zip(processors) {
        slot.close(processor);
    }
}

#[test]
fn plugin_processor_does_not_allocate() {
    let (mut slot, mut processor) = test_plugin::slot::<2>(RATE, FRAMES);
    let input = [0.5_f32; FRAMES];
    let mut out = [0.0_f32; FRAMES * 2];

    for call in 0..CALLS {
        // More changes than fit into one block.
        for step in 0..200 {
            let value = if call == CALLS - 1 {
                0.5
            } else {
                f64::from(step) / 200.0
            };
            slot.set_param(GAIN_ID, value).unwrap();
        }
        assert_no_alloc(|| {
            processor.process(&input, &mut out);
            processor.process(&input, &mut out);
        });
    }

    assert_eq!(out[..2], [0.25, 0.125]);
    slot.close(processor);
}

/// The same as for CLAP: more changes than fit into one block, in both directions, with
/// values that the plugin outputs.
#[test]
fn vst3_processor_does_not_allocate() {
    let (mut slot, mut processor) = vst3_test_plugin::slot(48_000, FRAMES);
    let input = [0.5_f32; FRAMES];
    let mut out = [0.0_f32; FRAMES * 2];

    for call in 0..CALLS {
        for step in 0..200 {
            let value = if call == CALLS - 1 {
                0.5
            } else {
                f64::from(step) / 200.0
            };
            slot.set_param(vst3_test_plugin::GAIN_ID, value).unwrap();
            slot.set_param(vst3_test_plugin::MODE_ID, 3.0 * value)
                .unwrap();
        }
        // The control thread is too busy to take the plugin's output values.
        assert_no_alloc(|| {
            for _ in 0..20 {
                processor.process(&input, &mut out);
            }
        });
    }

    assert_eq!(out[..2], [0.25, 0.125]);
    slot.close(processor);
}
