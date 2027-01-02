//! By how much plugins delay the sound.
//!
//! Only this thread may ask a plugin for its latency. It does so
//!
//! - whenever the plugin is started: when it is loaded, when its state is restored, and with another sample
//!   rate,
//! - when it reports a change, which VST3 plugins do with a flag, and CLAP plugins while they start, and
//! - when the user wants it, see [`Player::refresh_latency`].
//!
//! The audio thread gets the numbers with the next snapshot, where the
//! [`mixer`](rustystudio_core::mixer) makes up for them. They are neither a part of the project nor an edit.
//!
//! # Restarting
//!
//! A CLAP plugin may only change its latency while it is started. So it asks for a restart first. That takes its
//! audio half, which the audio thread has:
//!
//! 1. The next snapshot says that the plugin is being restarted instead of mentioning it. So the audio thread
//!    gives it back. The track or bus is silent at this place in the meantime.
//! 2. Once it is here, it is stopped and started again. It keeps its parameters, but forgets what it was
//!    playing.
//! 3. It returns with the snapshot after that.
//!
//! A plugin that asks again and again is restarted once in [`RESTART_INTERVAL`] at most.

use std::time::{Duration, Instant};

use rustystudio_core::error::RustyStudioError;
use rustystudio_core::mixer::{Latency, PluginPlace};

use super::{LoadedPlugin, Player};
use crate::audio::AudioError;

const RESTART_INTERVAL: Duration = Duration::from_secs(1);

impl LoadedPlugin {
    /// Asks the plugin for its latency. Returns whether that has changed.
    pub(super) fn read_latency(&mut self) -> bool {
        let latency = self.slot.latency().unwrap_or(0);
        std::mem::replace(&mut self.latency, latency) != latency
    }
}

impl Player {
    /// Restarts a plugin to find out its latency, for those that do not report a change.
    pub fn refresh_latency(&mut self, place: impl Into<PluginPlace>) {
        if let Some(plugin) = self.plugins.get_mut(&place.into()) {
            plugin.restarting = true;
            self.snapshot_outdated = true;
            self.sync();
        }
    }

    /// Begins to restart the plugins that have asked for it.
    pub(super) fn restart_on_request(&mut self) {
        let is_due = |plugin: &LoadedPlugin| {
            let last = plugin.last_restart;
            last.is_none_or(|last| last.elapsed() >= RESTART_INTERVAL)
        };
        for plugin in self.plugins.values_mut() {
            if is_due(plugin) && plugin.slot.take_restart_request() {
                plugin.restarting = true;
                self.snapshot_outdated = true;
            }
        }
    }

    /// Restarts the plugins that have come back from the audio thread for that. One that fails is removed.
    pub(super) fn restart_returned(&mut self) {
        let mut lost = Vec::new();
        for (place, plugin) in &mut self.plugins {
            if !plugin.restarting {
                continue;
            }
            let Some(processor) = plugin.processor.take() else {
                continue;
            };
            plugin.restarting = false;
            plugin.last_restart = Some(Instant::now());
            match plugin.slot.restart(processor) {
                Ok(processor) => {
                    plugin.processor = Some(processor);
                    plugin.read_latency();
                }
                Err(error) => lost.push((*place, error)),
            }
            self.changed_plugins.push(*place);
            self.snapshot_outdated = true;
        }
        for (place, error) in lost {
            self.plugins.remove(&place);
            self.clear_place(place);
            self.arrangement_changed = true;
            self.project.touch();
            self.problem = Some(RustyStudioError::Audio(AudioError::from(error)));
        }
    }

    /// Tells the user once if plugins take longer than the mixer makes up for, and again after that was over.
    pub(super) fn check_latency(&mut self, latency: Latency, sample_rate: u32) {
        let exceeds = latency.longest > latency.total;
        if exceeds && !self.warned_of_latency {
            let milliseconds = latency.longest as f64 * 1_000.0 / f64::from(sample_rate.max(1));
            self.problem = Some(RustyStudioError::Audio(AudioError::TooMuchLatency {
                milliseconds: milliseconds.round() as u64,
            }));
        }
        self.warned_of_latency = exceeds;
    }

    /// Whether the audio thread still has to give a plugin back that is to be restarted.
    pub(super) fn is_restarting(&self) -> bool {
        self.plugins.values().any(|plugin| plugin.restarting)
    }
}
