//! The latency of plugins: how the player gets to know it, and that the mixer makes up for it.

use rustystudio_core::plugin::test_delay::{self, DELAY_ID};
use rustystudio_core::plugin::vst3_test_plugin;

use super::project_tests::TestFolder;
use super::*;

const RATE: u32 = 8_000;

impl Fixture {
    fn install_delay(&mut self, strip: StripId, delay: u32) -> PluginPlace {
        let (slot, processor) = test_delay::slot(delay, RATE, MAX_BLOCK_FRAMES);
        self.player.install_effect(strip, slot, processor).unwrap()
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
