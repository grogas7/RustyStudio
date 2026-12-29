//! What has been removed from the mixer but is still in use by the audio thread.
//!
//! If a bus or a send simply were missing from the next snapshot, its sound would break off
//! with a click. So it is part of one more snapshot, in which it fades to silence like
//! anything that is muted.

use std::borrow::Cow;

use trackrust_core::arrangement::Arrangement;
use trackrust_core::mixer::{Bus, Send, StripId};

use super::LoadedPlugin;

#[derive(Default)]
pub(super) struct Leaving {
    buses: Vec<Bus>,
    /// Those of `buses` that have one.
    plugins: Vec<(StripId, LoadedPlugin)>,
    /// With the IDs of their tracks.
    sends: Vec<(u64, Send)>,
}

impl Leaving {
    /// `sends` are those that lead to the bus, with the IDs of their tracks.
    pub fn add_bus(&mut self, bus: Bus, sends: Vec<(u64, Send)>, plugin: Option<LoadedPlugin>) {
        let strip = StripId::Bus(bus.id);
        self.plugins.extend(plugin.map(|plugin| (strip, plugin)));
        self.buses.push(bus);
        self.sends.extend(sends);
    }

    pub fn add_send(&mut self, track_id: u64, send: Send) {
        self.sends.push((track_id, send));
    }

    pub fn is_empty(&self) -> bool {
        self.buses.is_empty() && self.sends.is_empty()
    }

    pub fn plugins_mut(&mut self) -> impl Iterator<Item = (&StripId, &mut LoadedPlugin)> {
        self.plugins
            .iter_mut()
            .map(|(strip, plugin)| (&*strip, plugin))
    }

    /// Forgets everything, and returns the plugins, which have to be closed.
    pub fn clear(&mut self) -> Vec<LoadedPlugin> {
        self.buses.clear();
        self.sends.clear();
        let plugins = std::mem::take(&mut self.plugins).into_iter();
        plugins.map(|(_, plugin)| plugin).collect()
    }

    /// The arrangement together with everything that has been removed from it, but silent.
    pub fn with_what_fades<'a>(&self, arrangement: &'a Arrangement) -> Cow<'a, Arrangement> {
        if self.is_empty() {
            return Cow::Borrowed(arrangement);
        }
        let mut arrangement = arrangement.clone();
        for (track_id, send) in &self.sends {
            // What leads to a bus that fades goes on until then. Fading twice would be uneven.
            let bus_fades = self.buses.iter().any(|bus| bus.id == send.bus_id);
            if let Some(track) = arrangement.track_mut(*track_id)
                // The same send may have been added again in the meantime.
                && track.send(send.bus_id).is_none()
            {
                track.sends.push(Send {
                    enabled: send.enabled && bus_fades,
                    ..*send
                });
            }
        }
        // At the end, so that all others keep their places.
        arrangement.buses.extend(self.buses.iter().map(|bus| Bus {
            mute: true,
            solo: false,
            ..bus.clone()
        }));
        Cow::Owned(arrangement)
    }
}
