//! Plugins with a latency in the whole mixer. They really delay their sound, see
//! [`test_delay`](crate::plugin::test_delay).

use super::*;
use crate::automation::AutomationMode;
use crate::automation::AutomationTarget;
use crate::edit::EditCommand;
use crate::plugin::PluginSlot;
use crate::plugin::test_delay;
use crate::plugin::vst3_test_plugin;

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
