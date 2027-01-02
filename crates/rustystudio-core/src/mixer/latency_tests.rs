//! Plugins with a latency in the whole mixer. They really delay their sound, see
//! [`test_delay`](crate::plugin::test_delay).

use super::*;
use crate::automation::AutomationMode;
use crate::automation::AutomationTarget;
use crate::edit::EditCommand;
use crate::plugin::test_delay;
use crate::plugin::vst3_test_plugin;
use crate::plugin::{PARAM_INTERVAL, PluginSlot};

const RATE: u32 = 48_000;
const BLOCK: usize = 480;
const ONE: StripId = StripId::Track(1);
const BUS: StripId = StripId::Bus(1);

/// A mixer that plays, together with what the control thread has of it.
struct Rig {
    arrangement: Arrangement,
    samples: ClipSamples,
    slots: Vec<(PluginPlace, u64, u32, PluginSlot)>,
    restarting: Vec<PluginPlace>,
    /// For the next snapshot.
    new: Vec<(u64, Box<PluginProcessor>)>,
    mixer: ArrangementSnapshot,
    position: usize,
    playing: bool,
}

impl Rig {
    /// Tracks that play the same sound, panned hard left, so that it gets to the master as it is.
    fn new(tracks: u64, sound: Vec<f32>) -> Self {
        let mut arrangement = Arrangement::default();
        arrangement.master.limiter = false;
        for id in 1..=tracks {
            arrangement.add_track(id);
            arrangement.track_mut(id).unwrap().pan = -1.0;
            arrangement.clips.push(Clip {
                id,
                track_id: id,
                start_beat: 0.0,
                length_beats: samples_to_beats(sound.len(), arrangement.bpm, RATE),
                source_path: "a.wav".into(),
                source_id: 1,
                source_samples: sound.len(),
                offset_samples: 0,
                sample_rate: RATE,
                peak: Arc::default(),
                missing: false,
            });
        }
        let mut rig = Self {
            arrangement,
            samples: ClipSamples::from([(1, Arc::new(sound))]),
            slots: Vec::new(),
            restarting: Vec::new(),
            new: Vec::new(),
            mixer: ArrangementSnapshot::empty(),
            position: 0,
            playing: true,
        };
        rig.mixer = rig.snapshot();
        rig
    }

    fn add_effect(&mut self, strip: StripId, delay: u32) -> PluginPlace {
        let (slot, processor) = test_delay::slot(delay, RATE, MAX_BLOCK_FRAMES);
        let descriptor = slot.descriptor().clone();
        let index = self.arrangement.add_effect(strip, descriptor).unwrap().slot;
        let place = PluginPlace::new(strip, index);
        self.add_plugin(place, delay, slot, processor);
        place
    }

    fn add_plugin(
        &mut self,
        place: PluginPlace,
        delay: u32,
        slot: PluginSlot,
        processor: Box<PluginProcessor>,
    ) {
        let instance = self.slots.len() as u64 + 1;
        self.slots.push((place, instance, delay, slot));
        self.new.push((instance, processor));
    }

    fn snapshot(&mut self) -> ArrangementSnapshot {
        let mut snapshot =
            ArrangementSnapshot::new(&self.arrangement, &self.samples, RATE).unwrap();
        for (place, instance, ..) in &self.slots {
            if self.restarting.contains(place) {
                snapshot.set_restarting(*place);
                continue;
            }
            let is_there = match place.instrument_of() {
                Some(_) => true,
                None => self.arrangement.effect(*place).is_some(),
            };
            if is_there {
                let index = self.new.iter().position(|(new, _)| new == instance);
                let processor = index.map(|index| self.new.remove(index).1);
                snapshot.set_plugin(*place, *instance, processor);
            }
        }
        snapshot.compensate(|place| {
            let mut slots = self.slots.iter();
            slots.find(|slot| slot.0 == place).map_or(0, |slot| slot.2)
        });
        snapshot
    }

    /// Begins with what is in the arrangement now, as if the audio device had just been opened.
    fn start(&mut self) {
        assert!(self.mixer.take_plugins().is_empty());
        self.mixer = self.snapshot();
        self.position = 0;
    }

    /// Plays so many blocks, and returns the left side of the master.
    fn play(&mut self, blocks: usize) -> Vec<f32> {
        let mut out = Vec::new();
        for _ in 0..blocks {
            let transport = Transport {
                position: self.position,
                playing: self.playing,
                looping: false,
            };
            let mut master = vec![9.0; BLOCK * 2];
            self.position = self.mixer.render(transport, &mut master);
            out.extend(master.chunks(2).map(|sides| sides[0]));
        }
        out
    }

    /// Lets the mixer follow the arrangement, in the same way as the audio callback. Returns what was played in
    /// the meantime.
    fn update(&mut self) -> Vec<f32> {
        let mut next = self.snapshot();
        let mut out = Vec::new();
        while !self.mixer.make_way_for(&next) {
            out.extend(self.play(1));
            assert_eq!(out.len(), BLOCK, "once has to be enough");
        }
        next.take_over(&mut self.mixer);
        for plugin in std::mem::replace(&mut self.mixer, next).take_plugins() {
            self.new.push(plugin);
        }
        out
    }

    fn close(mut self) {
        let mut processors = self.mixer.take_plugins();
        processors.append(&mut self.new);
        for (_, instance, _, slot) in self.slots {
            let index = processors.iter().position(|(known, _)| *known == instance);
            slot.close(processors.swap_remove(index.unwrap()).1);
        }
    }
}

/// A single sample that is not zero, a while after the beginning.
fn impulse() -> Vec<f32> {
    let mut sound = vec![0.0; 50_000];
    sound[1_000] = 1.0;
    sound
}

/// Every sample that is not zero.
fn peaks(sound: &[f32]) -> Vec<(usize, f32)> {
    let sound = sound.iter().copied().enumerate();
    sound.filter(|(_, sample)| sample.abs() > 1e-6).collect()
}

/// A steady tone of 100 Hz. Its steps from one sample to the next are small, unlike those of a click.
fn tone() -> Vec<f32> {
    let step = std::f32::consts::TAU * 100.0 / RATE as f32;
    (0..400_000)
        .map(|n| (n as f32 * step).sin() * 0.25)
        .collect()
}

/// The largest step between two samples.
fn largest_step(sound: &[f32]) -> f32 {
    let steps = sound.windows(2).map(|pair| (pair[1] - pair[0]).abs());
    steps.fold(0.0, f32::max)
}

#[test]
fn tracks_with_different_latencies_arrive_together() {
    let mut rig = Rig::new(3, impulse());
    rig.add_effect(ONE, 300);
    rig.add_effect(StripId::Track(2), 100);
    rig.add_effect(StripId::Track(2), 41);
    rig.start();
    assert_eq!(
        rig.mixer.latency(),
        Latency {
            total: 300,
            longest: 300
        }
    );
    // All three in one sample, which is as late as the slowest of them.
    assert_eq!(peaks(&rig.play(4)), [(1_300, 3.0)]);
    rig.close();
}

/// The same track goes to the master directly and through a bus. The bus gets sums that fit together as well,
/// which its own plugin needs.
#[test]
fn buses_arrive_together_with_tracks() {
    let mut rig = Rig::new(3, impulse());
    rig.arrangement.add_bus(1, "").unwrap();
    for track_id in [1, 3] {
        rig.arrangement.add_send(track_id, 1).unwrap();
    }
    rig.add_effect(ONE, 300);
    rig.add_effect(BUS, 77);
    rig.add_effect(StripId::Track(2), 350);
    rig.start();
    assert_eq!(rig.mixer.latency().total, 377);
    let found = peaks(&rig.play(4));
    // Three tracks, and two of them once more. The pan of the bus lets everything through on the left.
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, 1_377);
    assert!((found[0].1 - 5.0).abs() < 1e-3, "{found:?}");
    // It got them at the same time.
    let log = rig.mixer.buses[0].input.clone();
    assert_eq!(log.len(), MAX_BLOCK_FRAMES * 2);
    rig.close();
}

/// What goes into a bus is added up in time, not only what comes out of it.
#[test]
fn the_sends_to_a_bus_wait_for_each_other() {
    let mut rig = Rig::new(2, impulse());
    rig.arrangement.add_bus(1, "").unwrap();
    for track_id in [1, 2] {
        rig.arrangement.add_send(track_id, 1).unwrap();
    }
    rig.add_effect(ONE, 300);
    rig.start();
    rig.play(2);
    // The impulse is at 1300, which is in the third block.
    rig.play(1);
    let input = rig.mixer.buses[0].input.chunks(2).map(|sides| sides[0]);
    let input: Vec<f32> = input.take(BLOCK).collect();
    assert_eq!(peaks(&input), [(1_300 - 2 * BLOCK, 2.0)]);
    rig.close();
}

#[test]
fn instruments_count_as_well() {
    let mut rig = Rig::new(2, impulse());
    vst3_test_plugin::set_latency(200);
    let (slot, processor) = vst3_test_plugin::instrument_slot(RATE, MAX_BLOCK_FRAMES);
    let descriptor = slot.descriptor().clone();
    rig.arrangement.set_instrument_plugin(1, descriptor);
    let place = StripId::Instrument(1).into();
    rig.add_plugin(place, 200, slot, processor);
    rig.add_effect(ONE, 50);
    rig.start();
    assert_eq!(rig.mixer.latency().total, 250);
    // The clip of the track only has to go through the effect.
    assert_eq!(peaks(&rig.play(4)), [(1_050, 1.0), (1_250, 1.0)]);
    rig.close();
}

#[test]
fn without_any_latency_nothing_waits() {
    let mut rig = Rig::new(2, impulse());
    rig.arrangement.add_bus(1, "").unwrap();
    rig.arrangement.add_send(1, 1).unwrap();
    rig.add_effect(ONE, 0);
    rig.start();
    assert!(rig.update().is_empty());
    assert_eq!(rig.mixer.latency(), Latency::default());
    assert!(
        rig.mixer
            .tracks
            .iter()
            .all(|t| t.strip.line.capacity() == 0)
    );
    assert!(rig.mixer.buses.iter().all(|b| b.strip.line.capacity() == 0));
    assert_eq!(peaks(&rig.play(4))[0].0, 1_000);
    rig.close();
}

/// Nobody waits longer than that. What takes longer is too late, and all others still fit together.
#[test]
fn the_compensation_is_limited() {
    let mut rig = Rig::new(3, impulse());
    let max = max_compensation(RATE);
    rig.add_effect(ONE, 20_000);
    rig.add_effect(StripId::Track(2), 500);
    rig.start();
    let latency = rig.mixer.latency();
    assert_eq!((latency.total, latency.longest), (max, 20_000));
    let found = peaks(&rig.play(50));
    assert_eq!(found, [(1_000 + max, 2.0), (21_000, 1.0)]);
    rig.close();
}

/// Faders, other edits, and anything else that takes a new snapshot.
#[test]
fn new_snapshots_do_not_interrupt_what_waits() {
    let mut rig = Rig::new(3, tone());
    rig.arrangement.add_bus(1, "").unwrap();
    rig.arrangement.add_send(2, 1).unwrap();
    rig.add_effect(ONE, 2_500);
    rig.add_effect(BUS, 700);
    rig.start();
    let mut sound = rig.play(20);
    let capacity = |rig: &Rig| rig.mixer.tracks[1].strip.line.frames();
    let before = capacity(&rig);
    for round in 0..20 {
        // The same as with the faders where they were.
        rig.arrangement.tracks[2].gain = 1.0 + 0.001 * (round % 2) as f32;
        assert!(rig.update().is_empty());
        sound.extend(rig.play(1));
    }
    // It even is the same memory.
    assert_eq!(capacity(&rig), before);
    let steady = largest_step(&sound[8 * BLOCK..12 * BLOCK]);
    assert!(largest_step(&sound[12 * BLOCK..]) < steady * 1.05);
    let loudest = sound[12 * BLOCK..].iter().fold(0.0_f32, |a, b| a.max(*b));
    assert!((loudest - 1.0).abs() < 0.01, "{loudest}");
    rig.close();
}

/// Loading and unloading, with more and with less to wait for in the end.
#[test]
fn nothing_clicks_when_latencies_change() {
    let mut rig = Rig::new(3, tone());
    rig.arrangement.add_bus(1, "").unwrap();
    rig.arrangement.add_send(2, 1).unwrap();
    rig.start();
    let mut sound = rig.play(10);
    let steady = largest_step(&sound);
    let loud = |sound: &[f32]| sound.iter().fold(0.0_f32, |a, b| a.max(*b));
    let expected = loud(&sound);

    let first = rig.add_effect(ONE, 3_000);
    for step in 0..6 {
        match step {
            0 => {}
            1 => drop(rig.add_effect(BUS, 9_000)),
            // Too late for the first one to have settled.
            2 => drop(rig.add_effect(StripId::Track(3), 5)),
            3 => {
                rig.slots[0].2 = 1_000;
                rig.restarting.push(first);
            }
            4 => {
                let index = rig.new.iter().position(|(instance, _)| *instance == 1);
                let (_, processor) = rig.new.remove(index.unwrap());
                let slot = &mut rig.slots[0].3;
                slot.set_param(test_delay::DELAY_ID, 1_000.0).unwrap();
                let mut processor = processor;
                processor.process(&[0.0; 4], &mut [0.0; 8]);
                let processor = slot.restart(processor).unwrap();
                assert_eq!(processor.latency_samples(), 1_000);
                rig.new.push((1, processor));
                rig.restarting.clear();
            }
            _ => {
                rig.arrangement.remove_effect(first).unwrap();
            }
        }
        let fading = rig.update();
        assert_eq!(fading.len(), BLOCK);
        sound.extend(fading);
        sound.extend(rig.play(if step == 1 { 3 } else { 50 }));
        let end = &sound[sound.len() - 3 * BLOCK..];
        if step != 1 && step != 3 {
            // Everything is back.
            assert!((loud(end) - expected).abs() < 0.01, "{step}: {}", loud(end));
        }
        // All of them in time again: the tone adds up without any loss, which was just checked.
        let largest = largest_step(&sound);
        // A whole track fades within a block or 10 ms, which is a little more than the tone itself.
        assert!(largest < steady * 1.3, "{step}: {largest} {steady}");
    }
    assert_eq!(rig.mixer.latency().total, 9_000);
    rig.close();
}

/// Removing a track or a bus whose sound still waits.
#[test]
fn what_goes_away_fades_out_after_the_wait() {
    let mut rig = Rig::new(3, tone());
    rig.arrangement.add_bus(1, "").unwrap();
    rig.arrangement.add_send(2, 1).unwrap();
    rig.add_effect(StripId::Track(3), 2_000);
    rig.start();
    let mut sound = rig.play(20);
    let steady = largest_step(&sound[10 * BLOCK..]);
    rig.arrangement.remove_bus(1);
    sound.extend(rig.update());
    sound.extend(rig.play(3));
    rig.arrangement.remove_track(1);
    sound.extend(rig.update());
    sound.extend(rig.play(3));
    assert!(largest_step(&sound[10 * BLOCK..]) < steady * 1.3);
    rig.close();
}

/// The dry sound has the same delay, so that turning it on and off changes nothing but the sound of the plugin.
#[test]
fn a_bypassed_effect_keeps_its_delay() {
    let mut rig = Rig::new(2, tone());
    let place = rig.add_effect(ONE, 1_234);
    rig.start();
    let mut sound = rig.play(20);
    let steady = largest_step(&sound[10 * BLOCK..]);
    for bypass in [true, false, true] {
        let edit = EditCommand::from(crate::edit::MixerEdit::BypassEffect { place, bypass });
        edit.apply(&mut rig.arrangement).unwrap();
        assert!(rig.update().is_empty());
        assert_eq!(rig.mixer.latency().total, 1_234);
        sound.extend(rig.play(5));
    }
    let sound = &sound[10 * BLOCK..];
    assert!(largest_step(sound) < steady * 1.01);
    let (least, most) = sound
        .chunks(BLOCK)
        .map(|block| block.iter().fold(0.0_f32, |a, b| a.max(*b)))
        .fold((9.0_f32, 0.0_f32), |(a, b), loud| {
            (a.min(loud), b.max(loud))
        });
    assert!(least > 0.499 && most < 0.501, "{least} {most}");
    rig.close();
}

fn automate(rig: &mut Rig, target: AutomationTarget, points: &[(usize, f64)]) {
    let bpm = rig.arrangement.bpm;
    for (at, value) in points {
        let add = EditCommand::AddAutomationPoint {
            target,
            beat: samples_to_beats(*at, bpm, RATE),
            value: *value,
        };
        add.apply(&mut rig.arrangement).unwrap();
    }
    assert_eq!(
        rig.arrangement.lane(target).unwrap().mode,
        AutomationMode::Read
    );
}

/// Automation belongs to the sound that is played at a beat, wherever that is at the moment.
#[test]
fn automation_follows_the_sound() {
    for target in [
        AutomationTarget::TrackGain(1),
        AutomationTarget::BusGain(1),
        AutomationTarget::MasterGain,
        AutomationTarget::TrackSendLevel {
            track_id: 2,
            bus_id: 1,
        },
    ] {
        // Everything is at 1, and the automation turns it off at one of the blocks.
        let mut rig = Rig::new(2, vec![1.0; 100_000]);
        rig.arrangement.add_bus(1, "").unwrap();
        rig.arrangement.add_send(2, 1).unwrap();
        rig.add_effect(ONE, 2 * BLOCK as u32);
        rig.add_effect(StripId::Track(2), BLOCK as u32);
        rig.add_effect(BUS, 3 * BLOCK as u32);
        let at = 10 * BLOCK;
        let points = [(at, 0.0), (at, f64::from(SILENCE_DB))];
        automate(&mut rig, target, &points);
        rig.start();
        let total = rig.mixer.latency().total;
        assert_eq!(total, 4 * BLOCK);
        let sound = rig.play(20);
        let level = |block: usize| sound[block * BLOCK + BLOCK / 2];
        // The block that ends there is the fade, as for everything else that is automated.
        let (before, after) = (level(total / BLOCK + 8), level(total / BLOCK + 10));
        let gone = match target {
            AutomationTarget::MasterGain => 3.0,
            _ => 1.0,
        };
        assert!((before - 3.0).abs() < 1e-3, "{target:?}: {before}");
        assert!((after - (3.0 - gone)).abs() < 1e-2, "{target:?}: {after}");
        rig.close();
    }
}

/// A line from 0 to 1 within so many blocks, and its value at a sample.
fn ramp(rig: &mut Rig, target: AutomationTarget, blocks: usize) -> impl Fn(usize) -> f64 + use<> {
    let end = blocks * BLOCK;
    automate(rig, target, &[(0, 0.0), (end, 1.0)]);
    move |at| (at as f64 / end as f64).min(1.0)
}

#[track_caller]
fn assert_near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-6, "{a} is not {b}");
}

/// CLAP and VST3 plugins get the values of a curve together with the frames that they belong to.
#[test]
fn plugins_get_curves_with_sample_offsets() {
    for is_vst3 in [false, true] {
        let mut rig = Rig::new(1, vec![1.0; 20_000]);
        vst3_test_plugin::set_latency(0);
        let (slot, processor) = match is_vst3 {
            false => test_delay::slot(0, RATE, MAX_BLOCK_FRAMES),
            true => vst3_test_plugin::slot(RATE, MAX_BLOCK_FRAMES),
        };
        let log = test_delay::last_log();
        let descriptor = slot.descriptor().clone();
        let place = rig.arrangement.add_effect(ONE, descriptor).unwrap();
        rig.add_plugin(place, 0, slot, processor);
        let target = AutomationTarget::param(place, test_delay::GAIN_ID);
        let value_at = ramp(&mut rig, target, 10);
        rig.start();
        log.take();
        let sound = rig.play(12);

        let events = log.take();
        // One for every 32 frames, in each of the 10 blocks with 480, and the end of the line.
        assert_eq!(events.len(), 10 * 15 + 1, "{is_vst3}");
        for (index, event) in events.iter().enumerate() {
            let (block, offset) = (index / 15, index % 15 * PARAM_INTERVAL);
            assert_eq!((event.block, event.offset), (block, offset));
            assert_near(event.value, value_at(block * BLOCK + offset));
        }
        // That is what it sounds like: steps that are 15 times as small as with one per block.
        for (at, sample) in sound.iter().enumerate() {
            let step = at / BLOCK * BLOCK + at % BLOCK / PARAM_INTERVAL * PARAM_INTERVAL;
            assert_near(f64::from(*sample), value_at(step));
        }
        assert!(largest_step(&sound) < 1.01 / 150.0);
        rig.close();
    }
}

/// A curve that does not change costs nothing, and neither does the part of one.
#[test]
fn plugins_only_get_what_is_new() {
    let mut rig = Rig::new(1, vec![1.0; 20_000]);
    let place = rig.add_effect(ONE, 0);
    let log = test_delay::last_log();
    let target = AutomationTarget::param(place, test_delay::GAIN_ID);
    let points = [
        (0, 0.5),
        (BLOCK + 64, 0.5),
        (BLOCK + 128, 1.5),
        (9_000, 1.5),
    ];
    automate(&mut rig, target, &points);
    rig.start();
    rig.play(4);
    let events: Vec<_> = log
        .take()
        .iter()
        .map(|e| (e.block, e.offset, e.value))
        .collect();
    assert_eq!(events.len(), 3, "{events:?}");
    assert_eq!(events[0], (0, 0, 0.5));
    assert_eq!(
        (events[1].0, events[1].1, events[2].0, events[2].1),
        (1, 96, 1, 128)
    );
    assert_near(events[1].2, 1.0);
    assert_near(events[2].2, 1.5);

    // The user's value returns in the block after the end, and a block without a change has no events.
    rig.playing = false;
    rig.play(2);
    let events: Vec<_> = log
        .take()
        .iter()
        .map(|e| (e.block, e.offset, e.value))
        .collect();
    assert_eq!(events, [(0, 0, 1.0)]);
    rig.close();
}

/// So many curves that there is not enough room for all steps: all of them get fewer.
#[test]
fn the_number_of_events_is_limited() {
    let mut rig = Rig::new(1, vec![1.0; 20_000]);
    let mut places = Vec::new();
    for _ in 0..2 {
        places.push((rig.add_effect(ONE, 0), test_delay::last_log()));
    }
    for (place, _) in &places {
        let target = AutomationTarget::param(*place, test_delay::GAIN_ID);
        automate(&mut rig, target, &[(0, 0.0), (4 * BLOCK, 1.0)]);
    }
    rig.start();
    // As if the plugin had eight times as many parameters, all of them on the move.
    for lane in 0..7 {
        let mut strip_lanes = rig.mixer.tracks[0].strip.param_automation.clone();
        strip_lanes.truncate(1);
        strip_lanes[0].1 = 1_000 + lane;
        let lanes = &mut rig.mixer.tracks[0].strip.param_automation;
        lanes.extend(strip_lanes);
        lanes.sort_by_key(|(slot, ..)| *slot);
    }
    assert_eq!(event_interval(8, BLOCK), PARAM_INTERVAL);
    rig.play(1);
    assert_eq!(places[0].1.take().len(), 15);
    let lane = rig.mixer.tracks[0].strip.param_automation[0].2.clone();
    let lanes = &mut rig.mixer.tracks[0].strip.param_automation;
    lanes.extend((0..20).map(|id| (places[0].0.slot, 2_000 + id, lane.clone())));
    let interval = event_interval(28, BLOCK);
    assert_eq!(interval, 128);
    rig.play(1);
    let events = places[0].1.take();
    let offsets: Vec<usize> = events.iter().map(|event| event.offset).collect();
    assert_eq!(offsets, [0, 128, 256, 384]);
    // That of the other plugin is on its own.
    assert_eq!(places[1].1.take().len(), 2 * 15);
    rig.close();
}

/// The second effect gets the sound later, and so its curve as well.
#[test]
fn curves_follow_the_sound_through_plugins() {
    let mut rig = Rig::new(1, vec![1.0; 20_000]);
    rig.add_effect(ONE, 100);
    let place = rig.add_effect(ONE, 0);
    let target = AutomationTarget::param(place, test_delay::GAIN_ID);
    let value_at = ramp(&mut rig, target, 4);
    rig.start();
    let sound = rig.play(6);
    // Nothing has arrived before that, and then the line begins with the sound.
    assert!(sound[..100].iter().all(|sample| *sample == 0.0));
    for (at, sample) in sound.iter().enumerate().skip(128).take(4 * BLOCK) {
        let value = value_at(at - 100);
        let error = (f64::from(*sample) - value).abs();
        assert!(error < 33.0 / (4 * BLOCK) as f64, "{at}: {sample} {value}");
    }
    rig.close();
}

/// A loop that starts over in the middle of a block.
#[test]
fn curves_jump_with_the_loop() {
    let mut rig = Rig::new(1, vec![1.0; 20_000]);
    let place = rig.add_effect(ONE, 0);
    let target = AutomationTarget::param(place, test_delay::GAIN_ID);
    let value_at = ramp(&mut rig, target, 8);
    let beat = |samples| samples_to_beats(samples, 120.0, RATE);
    let (start, end) = (480, 480 + 1_504);
    let range = crate::arrangement::TimeSelection {
        start: beat(start),
        end: beat(end),
    };
    rig.arrangement.set_loop_range(Some(range));
    rig.start();
    let transport = Transport {
        position: end - 256,
        playing: true,
        looping: true,
    };
    let log = test_delay::last_log();
    let mut master = vec![0.0; 2 * 960];
    assert_eq!(rig.mixer.render(transport, &mut master), start + 704);
    let events = log.take();
    assert_eq!(events.len(), 30);
    for event in &events {
        let at = match event.offset {
            offset @ ..256 => end - 256 + offset,
            offset => start + offset - 256,
        };
        assert_near(event.value, value_at(at));
    }
    rig.close();
}

/// The synthesizer goes from one value to the next on straight lines, so that a peak within a block is not lost.
#[test]
fn instruments_follow_curves_within_a_block() {
    use crate::instrument::synth::GAIN;
    use crate::instrument::{InstrumentKind, SynthParams, Waveform};
    use crate::midi::{MidiClip, MidiNote};

    let mut rig = Rig::new(1, vec![0.0; 20_000]);
    rig.arrangement
        .set_instrument(1, Some(InstrumentKind::Synth));
    rig.arrangement.tracks[0].instrument_params = SynthParams {
        waveform: Waveform::Square,
        attack: 0.001,
        sustain: 1.0,
        gain: 0.0,
        ..SynthParams::default()
    };
    let clips = vec![MidiClip {
        id: rig.arrangement.new_clip_id(),
        track_id: 1,
        start_beat: 0.0,
        length_beats: 4.0,
        name: String::new(),
        notes: vec![MidiNote {
            // So low that the wave stays up all the time.
            pitch: 0,
            velocity: 127,
            start_beat: 0.0,
            length_beats: 4.0,
            channel: 0,
        }],
    }];
    EditCommand::AddMidiClips { clips }
        .apply(&mut rig.arrangement)
        .unwrap();
    let target = AutomationTarget::InstrumentParam {
        track_id: 1,
        param_id: GAIN,
    };
    // Up and down again between the beginning and the end of the second block.
    let points = [(BLOCK, 0.0), (BLOCK + 256, 1.0), (2 * BLOCK, 0.0)];
    automate(&mut rig, target, &points);
    rig.start();
    let settings = rig.arrangement.tracks[0].instrument_settings().unwrap();
    let (_control, synth) = InstrumentProcessor::new(&settings, RATE);
    rig.mixer.set_instrument(1, 99, Some(synth), false);
    let sound: Vec<f32> = rig.play(2).iter().map(|sample| sample.abs()).collect();
    let block = &sound[BLOCK..];
    let loudest = block.iter().fold(0.0_f32, |a, b| a.max(*b));
    assert!(loudest > 0.2);
    assert!((block[255] - loudest).abs() < 0.01 * loudest);
    for (at, expected) in [(127, 0.5), (367, 0.5), (479, 0.0)] {
        let level = block[at] / loudest;
        assert!((level - expected).abs() < 0.02, "{at}: {level}");
    }
    assert!(largest_step(block) < loudest / 200.0);
    rig.close();
}
