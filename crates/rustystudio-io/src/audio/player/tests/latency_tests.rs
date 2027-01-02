//! The latency of plugins: how the player gets to know it, and that the mixer makes up for it.

use rustystudio_core::plugin::test_delay::{self, DELAY_ID};
use rustystudio_core::plugin::vst3_test_plugin;

use rustystudio_core::mixer::max_compensation;

use super::project_tests::TestFolder;
use super::recording_tests::{ramp, recording_player};
use super::*;

const RATE: u32 = 8_000;

impl Fixture {
    fn install_delay(&mut self, strip: StripId, delay: u32) -> PluginPlace {
        let (slot, processor) = test_delay::slot(delay, RATE, MAX_BLOCK_FRAMES);
        self.player.install_effect(strip, slot, processor).unwrap()
    }

    /// The same sound on the first two tracks, which are panned to the left, without anything in the way.
    fn play_on_two_tracks(&mut self, sound: &[f32]) {
        for track_id in [1, 2] {
            self.player
                .add_clip(track_id, "a.wav".into(), sound.to_vec(), RATE, 0.0)
                .unwrap();
            self.player
                .edit_track(track_id, |track| track.set_pan(-1.0));
        }
        self.player.edit_master(|master| master.limiter = false);
        self.play();
        self.settle();
    }

    /// What is played during so many callbacks, while the control thread does its work.
    fn listen(&mut self, callbacks: usize) -> Vec<f32> {
        let mut sound = Vec::new();
        for _ in 0..callbacks {
            sound.extend(self.render());
            self.player.update();
        }
        sound
    }

    /// What the user gets to see, and what the audio thread is told.
    fn latency(&mut self, place: PluginPlace) -> (Option<u32>, u32) {
        let shown = self.player.plugin_status(place).unwrap().latency;
        (shown, self.player.plugins[&place].latency)
    }
}

#[test]
fn latencies_are_read_when_plugins_start() {
    let mut fixture = player(&[RATE, 16_000]);
    let place = fixture.install_delay(OnTrack(1), 50);
    fixture.install(OnTrack(2), RATE);
    assert_eq!(fixture.latency(place), (Some(50), 50));
    assert_eq!(fixture.latency(OnTrack(2).into()), (Some(0), 0));
    fixture.settle();
    // Nothing has changed since then.
    assert_eq!(fixture.player.update(), []);

    // It is not that of the device.
    let engine = fixture.player.engine().reported_latency();
    assert_eq!(fixture.run().latency_ms, engine.as_secs_f32() * 1_000.0);
    fixture.switch().unwrap();
    assert!(fixture.player.update().contains(&place));
    assert_eq!(fixture.latency(place), (Some(50), 50));
}

/// The way that CLAP prescribes: the plugin asks for a restart, and has another latency afterwards.
#[test]
fn a_plugin_can_change_its_latency() {
    let mut fixture = player(&[RATE]);
    fixture.add_clip(1, 0.5, RATE);
    let place = fixture.install_delay(OnTrack(1), 0);
    fixture.play();
    fixture.settle();
    assert_near(fixture.run().peak, centred(0.5));
    let instance = fixture.player.plugins[&place].instance;

    fixture
        .player
        .set_plugin_param(place, GAIN_ID, 0.5)
        .unwrap();
    fixture
        .player
        .set_plugin_param(place, DELAY_ID, 30.0)
        .unwrap();
    fixture.run();
    assert_eq!(fixture.latency(place), (Some(0), 0));
    let mut announced = Vec::new();
    for _ in 0..4 {
        announced.extend(fixture.player.update());
        fixture.run();
    }
    assert!(announced.contains(&place));
    assert_eq!(fixture.latency(place), (Some(30), 30));
    // It is the same one, with all of its settings, and only the plugin has changed.
    assert_eq!(fixture.player.plugins[&place].instance, instance);
    fixture.settle();
    assert_near(fixture.run().peak, centred(0.25));

    // Not again and again.
    fixture
        .player
        .set_plugin_param(place, DELAY_ID, 40.0)
        .unwrap();
    fixture.settle();
    assert_eq!(fixture.latency(place), (Some(30), 30));
    let plugin = fixture.player.plugins.get_mut(&place).unwrap();
    plugin.last_restart = Instant::now().checked_sub(Duration::from_secs(2));
    fixture.settle();
    fixture.settle();
    assert_eq!(fixture.latency(place), (Some(40), 40));
}

/// For plugins that say nothing about a change.
#[test]
fn the_user_can_refresh_the_latency() {
    let mut fixture = player(&[RATE]);
    vst3_test_plugin::set_latency(10);
    let bus = OnBus(fixture.add_bus());
    let (slot, processor) = vst3_test_plugin::slot(RATE, MAX_BLOCK_FRAMES);
    let place = fixture.player.install_effect(bus, slot, processor).unwrap();
    fixture.settle();
    fixture.player.set_unchanged();
    vst3_test_plugin::set_latency(20);
    fixture.settle();
    assert_eq!(fixture.player.plugins[&place].latency, 10);

    fixture.player.refresh_latency(place);
    assert!(fixture.player.is_restarting());
    fixture.settle();
    assert!(!fixture.player.is_restarting());
    assert_eq!(fixture.latency(place), (Some(20), 20));
    // That is no change of the project, and nothing to undo.
    assert!(!fixture.player.project_status().dirty);
    // Nobody is there any more.
    fixture.player.refresh_latency(OnTrack(77));
}

/// Saving waits for a plugin that is on its way, or its settings would be lost.
#[test]
fn saving_in_the_middle_of_a_restart_keeps_the_state() {
    let mut fixture = player(&[RATE]);
    fixture.install(OnTrack(1), RATE);
    fixture.play();
    fixture.settle();
    fixture.player.refresh_latency(OnTrack(1));
    let folder = TestFolder::new("restart");
    let path = folder.file("a.rustudio");
    fixture
        .with_audio(|player| player.save_project(&path))
        .unwrap();
    assert!(!fixture.player.is_restarting());
    let saved = std::fs::read_to_string(path).unwrap();
    assert!(saved.contains("NativeState"), "{saved}");
}

/// Every sample that can be heard.
fn peaks(sound: &[f32]) -> Vec<(usize, f32)> {
    let sound = sound.iter().copied().enumerate();
    sound.filter(|(_, sample)| sample.abs() > 1e-6).collect()
}

#[test]
fn parallel_tracks_stay_in_time() {
    let mut fixture = player(&[RATE]);
    let mut impulse = vec![0.0; 2_000];
    impulse[250] = 0.5;
    fixture.play_on_two_tracks(&impulse);
    let place = fixture.install_delay(OnTrack(1), 130);
    fixture.listen(10);
    fixture
        .player
        .engine_mut()
        .send(RtCommand::Seek(0))
        .unwrap();
    assert_eq!(peaks(&fixture.listen(10)), [(380, 1.0)]);
    let now = *fixture.telemetry.read();
    assert_eq!((now.plugin_latency, now.longest_latency), (130, 130));
    assert_eq!(now.latencies_ms(), (16.25, now.latency_ms + 16.25));
    assert!(!now.exceeds_compensation());

    // Without the plugin, nobody has to wait any more.
    fixture.player.unload_plugin(place).unwrap();
    fixture.listen(10);
    fixture
        .player
        .engine_mut()
        .send(RtCommand::Seek(0))
        .unwrap();
    assert_eq!(peaks(&fixture.listen(10)), [(250, 1.0)]);
    assert_eq!(fixture.telemetry.read().plugin_latency, 0);
    // The same one returns, with its delay.
    fixture.player.undo().unwrap();
    fixture.listen(10);
    assert_eq!(fixture.telemetry.read().plugin_latency, 130);
}

/// The whole way: a plugin gets another setting, asks for a restart, and everybody waits longer afterwards.
#[test]
fn a_change_of_the_latency_while_playing_does_not_click() {
    let mut fixture = player(&[RATE]);
    let step = std::f32::consts::TAU * 50.0 / RATE as f32;
    let tone: Vec<f32> = (0..60_000)
        .map(|n| (n as f32 * step).sin() * 0.25)
        .collect();
    fixture.play_on_two_tracks(&tone);
    let place = fixture.install_delay(OnTrack(1), 200);
    fixture.listen(20);
    let mut sound = fixture.listen(20);
    let largest_step = |sound: &[f32]| {
        let steps = sound.windows(2).map(|pair| (pair[1] - pair[0]).abs());
        steps.fold(0.0, f32::max)
    };
    let loudest = |sound: &[f32]| sound.iter().fold(0.0_f32, |a, b| a.max(*b));
    let steady = largest_step(&sound);
    for delay in [700.0, 50.0] {
        let plugin = fixture.player.plugins.get_mut(&place).unwrap();
        plugin.last_restart = None;
        fixture
            .player
            .set_plugin_param(place, DELAY_ID, delay)
            .unwrap();
        // Faders may move in the meantime.
        for n in 0..10 {
            fixture
                .player
                .edit_track(3, |track| track.set_gain(n as f32 / 10.0));
            sound.extend(fixture.listen(1));
        }
        sound.extend(fixture.listen(30));
        assert_eq!(fixture.telemetry.read().plugin_latency, delay as u32);
        assert!(largest_step(&sound) < steady * 1.5, "{delay}");
        assert!((loudest(&sound[sound.len() - 500..]) - 0.5).abs() < 0.01);
    }
}

#[test]
fn too_much_latency_is_limited_and_reported_once() {
    let mut fixture = player(&[RATE]);
    let max = max_compensation(RATE);
    assert_eq!(max, 2_000);
    let place = fixture.install_delay(OnTrack(1), 3_000);
    fixture.settle();
    let now = fixture.run();
    assert_eq!((now.plugin_latency, now.longest_latency), (2_000, 3_000));
    assert!(now.exceeds_compensation());
    let problem = fixture.player.take_problem().unwrap().to_string();
    assert!(
        problem.contains("375 ms") && problem.contains("250 ms"),
        "{problem}"
    );
    fixture.player.edit_track(2, |track| track.set_gain(0.5));
    fixture.settle();
    assert!(fixture.player.take_problem().is_none());
    // Not before it was over in the meantime.
    fixture.player.unload_plugin(place).unwrap();
    fixture.settle();
    fixture.player.undo().unwrap();
    fixture.settle();
    assert!(fixture.player.take_problem().is_some());
}

/// Recordings have what comes from the device, at the time of the playhead. Only what is heard is late.
#[test]
fn recordings_know_nothing_of_plugins() {
    let folder = TestFolder::new("record-compensated");
    let (mut fixture, input) = recording_player(&folder);
    fixture.arm(1, InputSource::Audio);
    fixture.player.edit_track(1, |track| track.set_pan(-1.0));
    fixture.install_delay(OnTrack(2), 500);
    fixture.install_delay(OnTrack(1), 100);
    for _ in 0..20 {
        fixture.settle();
    }
    fixture.player.start_recording().unwrap();
    let samples = ramp(2_000);
    let mut heard = Vec::new();
    for block in samples.chunks(100) {
        input.deliver(block);
        heard.extend(fixture.render());
        fixture.player.update();
        fixture.player.update_recording().unwrap();
    }
    fixture.stop_recording().unwrap();
    let wav = load_wav(&fixture.only_file()).unwrap();
    assert_eq!(wav.samples[..2_000], samples);
    assert_eq!(fixture.player.arrangement().clips[0].start_beat, 0.0);
    // Through the track, it takes as long as through any other.
    assert_near(heard[1_500], samples[1_000]);
    assert_near(heard[1_900], samples[1_400]);
}

/// The values of a slider that is dragged arrive in small steps, and one that was typed at once.
#[test]
fn only_dragging_a_control_is_gradual() {
    let mut fixture = player(&[RATE]);
    let place = fixture.install_delay(OnTrack(1), 0);
    let log = test_delay::last_log();
    fixture.settle();
    log.take();
    let values = |fixture: &mut Fixture, value: f64| {
        fixture
            .player
            .set_plugin_param(place, GAIN_ID, value)
            .unwrap();
        fixture.run();
        let events = log.take().into_iter();
        let events = events.map(|event| (event.block, event.offset, event.value));
        events.collect::<Vec<_>>()
    };
    assert_eq!(values(&mut fixture, 0.0), [(0, 0, 0.0)]);
    let target = AutomationTarget::param(place, GAIN_ID);
    fixture.player.touch(target, false);
    let expected = [(0, 0, 0.25), (0, 32, 0.5), (0, 64, 0.75), (0, 96, 1.0)];
    assert_eq!(values(&mut fixture, 1.0), expected);
    fixture.player.release();
    assert_eq!(values(&mut fixture, 0.5), [(0, 0, 0.5)]);
    // Undoing both of them is no movement either.
    fixture.player.undo().unwrap();
    fixture.run();
    assert_eq!(log.take().len(), 1);
}
