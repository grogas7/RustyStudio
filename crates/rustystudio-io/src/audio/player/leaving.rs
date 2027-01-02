//! What has been removed from the mixer but is still in use by the audio thread.
//!
//! If a bus, a send or an instrument simply were missing from the next snapshot, its sound would break off
//! with a click. So it is part of one more snapshot, in which it fades to silence like
//! anything that is muted.

use std::borrow::Cow;

use rustystudio_core::arrangement::Arrangement;
use rustystudio_core::mixer::{Bus, PluginPlace, Send};

#[derive(Default)]
pub(super) struct Leaving {
    buses: Vec<Bus>,
    /// The places, instance numbers and latencies of those on `buses`. The audio thread has them.
    plugins: Vec<(PluginPlace, u64, u32)>,
    /// With the IDs of their tracks.
    sends: Vec<(u64, Send)>,
    /// The tracks, the instance numbers and the latencies of instruments.
    instruments: Vec<(u64, u64, u32)>,
}

impl Leaving {
    /// `sends` are those that lead to the bus, with the IDs of their tracks.
    pub fn add_bus(
        &mut self,
        bus: Bus,
        sends: impl IntoIterator<Item = (u64, Send)>,
        plugins: impl IntoIterator<Item = (PluginPlace, u64, u32)>,
    ) {
        // It may have come back and gone again since the last snapshot.
        self.buses.retain(|other| other.id != bus.id);
        self.plugins.extend(plugins);
        self.buses.push(bus);
        self.sends.extend(sends);
    }

    pub fn add_send(&mut self, track_id: u64, send: Send) {
        self.sends.push((track_id, send));
    }

    pub fn add_instrument(&mut self, track_id: u64, instance: u64, latency: u32) {
        self.instruments.push((track_id, instance, latency));
    }

    /// An instrument has come back, so it does not fade out.
    pub fn keep_instrument(&mut self, instance: u64) {
        self.instruments
            .retain(|(_, leaving, _)| *leaving != instance);
    }

    /// The tracks, the instance numbers and the latencies of instruments.
    pub fn instruments(&self) -> impl Iterator<Item = (u64, u64, u32)> {
        self.instruments.iter().copied()
    }

    pub fn is_empty(&self) -> bool {
        self.buses.is_empty() && self.sends.is_empty() && self.instruments.is_empty()
    }

    /// The places, the instance numbers and the latencies of plugins on buses.
    pub fn plugins(&self) -> impl Iterator<Item = (PluginPlace, u64, u32)> {
        self.plugins.iter().copied()
    }

    /// Forgets everything.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// The arrangement together with everything that has been removed from it, but silent.
    pub fn with_what_fades<'a>(&self, arrangement: &'a Arrangement) -> Cow<'a, Arrangement> {
        if self.is_empty() {
            return Cow::Borrowed(arrangement);
        }
        let mut arrangement = arrangement.clone();
        // The others have come back in the meantime.
        let gone = |bus: &&Bus| arrangement.bus(bus.id).is_none();
        let buses: Vec<Bus> = self.buses.iter().filter(gone).cloned().collect();
        for (track_id, send) in &self.sends {
            // What leads to a bus that fades goes on until then. Fading twice would be uneven.
            let bus_fades = buses.iter().any(|bus| bus.id == send.bus_id);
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
        arrangement.buses.extend(buses.into_iter().map(|bus| Bus {
            mute: true,
            solo: false,
            ..bus
        }));
        Cow::Owned(arrangement)
    }
}
