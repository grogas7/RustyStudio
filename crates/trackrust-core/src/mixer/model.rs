//! What the mixer adds to an [`Arrangement`]: buses, the sends of tracks to them, and the
//! limits to all of these.
//!
//! # What can be heard
//!
//! Mute and solo work in the same way for tracks and for buses, but separately:
//!
//! - A track is silent if it is muted. If any track is soloed, all others are silent, too.
//! - A bus is silent if it is muted. If any bus is soloed, all others are silent, too.
//!
//! Sends come after a track's fader, so a silent track does not feed any bus either. Soloing
//! a track therefore leaves the buses on, and it is heard together with its own reverb. A
//! soloed bus does not silence tracks: they keep going to the master and to their buses.

use std::fmt;

use serde_derive::{Deserialize, Serialize};

use crate::arrangement::{Arrangement, MAX_GAIN, PluginRef, Track};
use crate::automation::AutomationTarget;

/// The limits of the mixer. They keep the time that the audio thread needs within bounds, and
/// give everything that it reports a fixed size.
pub const MAX_TRACKS: usize = 64;
pub const MAX_BUSES: usize = 16;
pub const MAX_SENDS_PER_TRACK: usize = 4;
pub const MAX_SENDS_TOTAL: usize = 64;

/// The lowest gain in decibels, which stands for silence.
pub const SILENCE_DB: f32 = -60.0;
/// [`MAX_GAIN`] in decibels.
pub const MAX_DB: f32 = 6.020_6;

/// The longest name of a bus, in characters.
const MAX_NAME_LENGTH: usize = 64;

/// A place for a plugin. Tracks and buses, which have a strip in the mixer, count their IDs
/// separately.
///
/// The instrument of a track is a place of its own, next to that of its effect. It has no strip: as
/// far as the mixer is concerned, it stands for its track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum StripId {
    Track(u64),
    Bus(u64),
    /// The instrument of the track with this ID.
    Instrument(u64),
}

/// Adds up what tracks send to it, and goes to the master. Also known as a return.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bus {
    /// Unique among buses, and not used again after the bus is removed.
    pub id: u64,
    pub name: String,
    /// From [`SILENCE_DB`] to [`MAX_DB`].
    pub gain_db: f32,
    /// From -1 (left) to 1 (right).
    pub pan: f32,
    pub mute: bool,
    pub solo: bool,
    /// A single one for now, as on a track.
    pub plugin: Option<PluginRef>,
}

impl Bus {
    pub fn new(id: u64, name: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            gain_db: 0.0,
            pan: 0.0,
            mute: false,
            solo: false,
            plugin: None,
        }
    }

    /// Limits `gain_db` to the valid range.
    pub fn set_gain_db(&mut self, gain_db: f32) {
        self.gain_db = valid_db(gain_db).unwrap_or(self.gain_db);
    }

    /// Limits `pan` to the valid range.
    pub fn set_pan(&mut self, pan: f32) {
        if pan.is_finite() {
            self.pan = pan.clamp(-1.0, 1.0);
        }
    }

    /// Leaves the name as it is if the new one is empty.
    pub fn set_name(&mut self, name: &str) {
        let name = name.trim();
        if !name.is_empty() {
            self.name = name.chars().take(MAX_NAME_LENGTH).collect();
        }
    }
}

/// A copy of a track's sound, taken after its gain and pan, that goes to a bus.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Send {
    pub bus_id: u64,
    /// From [`SILENCE_DB`] to [`MAX_DB`].
    pub level_db: f32,
    pub enabled: bool,
}

impl Send {
    pub fn new(bus_id: u64) -> Self {
        Self {
            bus_id,
            level_db: 0.0,
            enabled: true,
        }
    }

    /// Limits `level_db` to the valid range.
    pub fn set_level_db(&mut self, level_db: f32) {
        self.level_db = valid_db(level_db).unwrap_or(self.level_db);
    }

    /// The factor by which the sound is multiplied.
    pub fn gain(&self) -> f32 {
        if self.enabled {
            db_to_gain(self.level_db)
        } else {
            0.0
        }
    }
}

fn valid_db(db: f32) -> Option<f32> {
    (!db.is_nan()).then(|| db.clamp(SILENCE_DB, MAX_DB))
}

/// Converts decibels to a factor from 0 to [`MAX_GAIN`].
pub fn db_to_gain(db: f32) -> f32 {
    if db <= SILENCE_DB {
        0.0
    } else {
        10.0_f32.powf(db / 20.0).min(MAX_GAIN)
    }
}

/// Converts a factor to decibels, from [`SILENCE_DB`] upwards.
pub fn gain_to_db(gain: f32) -> f32 {
    (20.0 * gain.max(1e-9).log10()).max(SILENCE_DB)
}

/// Why the mixer cannot be changed like that. Everything stays as it is then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MixerError {
    TooManyTracks,
    TooManyBuses,
    /// On a single track.
    TooManySends,
    TooManySendsInTotal,
    /// A track can only send to a bus once.
    SendExists,
    TrackNotFound,
    BusNotFound,
}

impl fmt::Display for MixerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManyTracks => write!(f, "there can be at most {MAX_TRACKS} tracks"),
            Self::TooManyBuses => write!(f, "there can be at most {MAX_BUSES} buses"),
            Self::TooManySends => {
                write!(f, "a track can have at most {MAX_SENDS_PER_TRACK} sends")
            }
            Self::TooManySendsInTotal => write!(
                f,
                "all tracks together can have at most {MAX_SENDS_TOTAL} sends"
            ),
            Self::SendExists => write!(f, "the track already sends to this bus"),
            Self::TrackNotFound => write!(f, "the track does not exist"),
            Self::BusNotFound => write!(f, "the bus does not exist"),
        }
    }
}

impl std::error::Error for MixerError {}

impl Track {
    pub fn send(&self, bus_id: u64) -> Option<&Send> {
        self.sends.iter().find(|send| send.bus_id == bus_id)
    }

    pub fn send_mut(&mut self, bus_id: u64) -> Option<&mut Send> {
        self.sends.iter_mut().find(|send| send.bus_id == bus_id)
    }
}

impl Arrangement {
    pub fn bus(&self, id: u64) -> Option<&Bus> {
        self.buses.iter().find(|bus| bus.id == id)
    }

    pub fn bus_mut(&mut self, id: u64) -> Option<&mut Bus> {
        self.buses.iter_mut().find(|bus| bus.id == id)
    }

    /// Adds a bus at the end. Without a name, it gets the first free number.
    pub fn add_bus(&mut self, id: u64, name: &str) -> Result<(), MixerError> {
        if self.buses.len() >= MAX_BUSES {
            return Err(MixerError::TooManyBuses);
        }
        let mut bus = Bus::new(id, self.new_bus_name());
        bus.set_name(name);
        self.buses.push(bus);
        Ok(())
    }

    /// The first of `Bus 1`, `Bus 2` and so on that no bus has.
    pub fn new_bus_name(&self) -> String {
        (self.buses.len() + 1..)
            .map(|number| format!("Bus {number}"))
            .find(|name| self.buses.iter().all(|bus| bus.name != *name))
            .unwrap_or_default()
    }

    /// Removes a bus together with all sends to it, and the automation of both. Returns the
    /// bus, and the sends with the IDs of their tracks.
    pub fn remove_bus(&mut self, id: u64) -> Option<(Bus, Vec<(u64, Send)>)> {
        let index = self.buses.iter().position(|bus| bus.id == id)?;
        let bus = self.buses.remove(index);
        let mut sends = Vec::new();
        for track in &mut self.tracks {
            let removed = track.sends.extract_if(.., |send| send.bus_id == id);
            sends.extend(removed.map(|send| (track.id, send)));
        }
        self.remove_automation(|target| target.needs_bus(id));
        Some((bus, sends))
    }

    /// Lets a track send to a bus, at 0 dB.
    pub fn add_send(&mut self, track_id: u64, bus_id: u64) -> Result<(), MixerError> {
        if self.bus(bus_id).is_none() {
            return Err(MixerError::BusNotFound);
        }
        let total = self.send_count();
        let track = self.track_mut(track_id).ok_or(MixerError::TrackNotFound)?;
        if track.send(bus_id).is_some() {
            return Err(MixerError::SendExists);
        }
        if track.sends.len() >= MAX_SENDS_PER_TRACK {
            return Err(MixerError::TooManySends);
        }
        if total >= MAX_SENDS_TOTAL {
            return Err(MixerError::TooManySendsInTotal);
        }
        track.sends.push(Send::new(bus_id));
        Ok(())
    }

    /// Changes a send, if there is one.
    pub fn set_send(&mut self, track_id: u64, bus_id: u64, level_db: f32, enabled: bool) {
        let track = self.track_mut(track_id);
        if let Some(send) = track.and_then(|track| track.send_mut(bus_id)) {
            send.set_level_db(level_db);
            send.enabled = enabled;
        }
    }

    pub fn remove_send(&mut self, track_id: u64, bus_id: u64) -> Option<Send> {
        let track = self.track_mut(track_id)?;
        let index = track.sends.iter().position(|send| send.bus_id == bus_id)?;
        let send = track.sends.remove(index);
        self.remove_automation(|target| {
            target == AutomationTarget::TrackSendLevel { track_id, bus_id }
        });
        Some(send)
    }

    /// The sends of all tracks.
    pub fn send_count(&self) -> usize {
        self.tracks.iter().map(|track| track.sends.len()).sum()
    }

    /// Checks that there is room for one more track, and for its sends.
    pub(crate) fn check_new_track(&self, track: &Track) -> Result<(), MixerError> {
        if self.tracks.len() >= MAX_TRACKS {
            Err(MixerError::TooManyTracks)
        } else if track.sends.len() > MAX_SENDS_PER_TRACK {
            Err(MixerError::TooManySends)
        } else if self.send_count() + track.sends.len() > MAX_SENDS_TOTAL {
            Err(MixerError::TooManySendsInTotal)
        } else {
            Ok(())
        }
    }

    /// Whether a bus can be heard: it is not muted, and is soloed if any bus is. See the
    /// [module](self) for how this goes together with tracks.
    pub fn is_bus_audible(&self, bus: &Bus) -> bool {
        let any_solo = self.buses.iter().any(|bus| bus.solo);
        !bus.mute && (bus.solo || !any_solo)
    }

    /// The name of a track or bus.
    pub fn strip_name(&self, strip: StripId) -> Option<&str> {
        match strip {
            StripId::Track(id) | StripId::Instrument(id) => {
                self.track(id).map(|track| &*track.name)
            }
            StripId::Bus(id) => self.bus(id).map(|bus| &*bus.name),
        }
    }

    /// The place for the plugin of a track or bus, or for that of an instrument. Use
    /// [`set_instrument_plugin`](Arrangement::set_instrument_plugin) to change the latter.
    pub fn strip_plugin_mut(&mut self, strip: StripId) -> Option<&mut Option<PluginRef>> {
        match strip {
            StripId::Track(id) => self.track_mut(id).map(|track| &mut track.plugin),
            StripId::Bus(id) => self.bus_mut(id).map(|bus| &mut bus.plugin),
            StripId::Instrument(id) => self.track_mut(id).map(|track| &mut track.instrument_plugin),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{EditCommand, EditError};
    use crate::undo::UndoStack;

    fn arrangement(tracks: u64, buses: u64) -> Arrangement {
        let mut arrangement = Arrangement::default();
        for id in 1..=tracks {
            arrangement.add_track(id);
        }
        for id in 1..=buses {
            arrangement.add_bus(id, "").unwrap();
        }
        arrangement
    }

    #[test]
    fn decibels_convert_to_factors_and_back() {
        assert_eq!((db_to_gain(0.0), gain_to_db(1.0)), (1.0, 0.0));
        assert!((db_to_gain(-6.0206) - 0.5).abs() < 1e-5);
        assert!((db_to_gain(-20.0) - 0.1).abs() < 1e-6);
        assert!((db_to_gain(MAX_DB) - MAX_GAIN).abs() < 1e-5);
        // The lowest value stands for silence.
        assert_eq!((db_to_gain(SILENCE_DB), gain_to_db(0.0)), (0.0, SILENCE_DB));
        assert_eq!(db_to_gain(f32::NEG_INFINITY), 0.0);
        for gain in [0.01, 0.3, 1.0, 1.7] {
            assert!((db_to_gain(gain_to_db(gain)) - gain).abs() < 1e-5);
        }
    }

    #[test]
    fn values_stay_within_their_range() {
        let mut bus = Bus::new(1, "Reverb");
        for (db, expected) in [
            (99.0, MAX_DB),
            (f32::NAN, MAX_DB),
            (f32::NEG_INFINITY, SILENCE_DB),
        ] {
            bus.set_gain_db(db);
            assert_eq!(bus.gain_db, expected);
        }
        bus.set_pan(-5.0);
        bus.set_pan(f32::NAN);
        assert_eq!(bus.pan, -1.0);
        bus.set_name("  ");
        assert_eq!(bus.name, "Reverb");
        bus.set_name(&format!(" {}", "\u{e9}".repeat(100)));
        assert_eq!(bus.name.chars().count(), MAX_NAME_LENGTH);

        let mut send = Send::new(1);
        assert_eq!(send.gain(), 1.0);
        send.set_level_db(99.0);
        assert_eq!(send.level_db, MAX_DB);
        send.enabled = false;
        assert_eq!(send.gain(), 0.0);
    }

    #[test]
    fn tracks_are_limited() {
        let mut arrangement = arrangement(MAX_TRACKS as u64 - 1, 0);
        let mut history = UndoStack::default();
        let insert = |arrangement: &Arrangement, id| EditCommand::InsertTrack {
            index: 0,
            track: Box::new(arrangement.new_track(id)),
            clips: Vec::new(),
            automation: Vec::new(),
        };
        let command = insert(&arrangement, 100);
        history.push(&command, &mut arrangement).unwrap();
        let full = arrangement.clone();
        let command = insert(&arrangement, 101);
        let result = history.push(&command, &mut arrangement);
        assert_eq!(result, Err(EditError::Mixer(MixerError::TooManyTracks)));
        assert_eq!(
            result.unwrap_err().to_string(),
            "there can be at most 64 tracks"
        );
        assert_eq!(arrangement, full);
        // There is room again after one is gone.
        arrangement.remove_track(1);
        history.push(&command, &mut arrangement).unwrap();
        assert_eq!(arrangement.tracks.len(), MAX_TRACKS);
    }

    #[test]
    fn buses_are_limited() {
        let mut arrangement = arrangement(0, MAX_BUSES as u64);
        assert_eq!(arrangement.buses[15].name, "Bus 16");
        let full = arrangement.clone();
        let refused = arrangement.add_bus(99, "Reverb");
        assert_eq!(refused, Err(MixerError::TooManyBuses));
        assert_eq!(arrangement, full);
        arrangement.remove_bus(3).unwrap();
        arrangement.add_bus(99, "Reverb").unwrap();
        assert_eq!(arrangement.buses[15].name, "Reverb");
    }

    #[test]
    fn sends_are_limited() {
        let sends = MAX_SENDS_PER_TRACK as u64;
        let mut arrangement = arrangement(MAX_TRACKS as u64, sends + 1);
        for bus_id in 1..=sends {
            arrangement.add_send(1, bus_id).unwrap();
        }
        let refused = arrangement.add_send(1, sends + 1);
        assert_eq!(refused, Err(MixerError::TooManySends));
        assert_eq!(arrangement.tracks[0].sends.len(), MAX_SENDS_PER_TRACK);

        let full_tracks = (MAX_SENDS_TOTAL / MAX_SENDS_PER_TRACK) as u64;
        for track_id in 2..=full_tracks {
            for bus_id in 1..=sends {
                arrangement.add_send(track_id, bus_id).unwrap();
            }
        }
        assert_eq!(arrangement.send_count(), MAX_SENDS_TOTAL);
        let refused = arrangement.add_send(full_tracks + 1, 1);
        assert_eq!(refused, Err(MixerError::TooManySendsInTotal));

        arrangement.remove_send(1, 1).unwrap();
        arrangement.add_send(full_tracks + 1, 1).unwrap();
        // The bus takes its sends along.
        arrangement.remove_bus(1).unwrap();
        assert_eq!(
            arrangement.send_count(),
            MAX_SENDS_TOTAL - full_tracks as usize
        );
    }

    #[test]
    fn sends_need_a_track_and_a_bus() {
        let mut arrangement = arrangement(1, 1);
        assert_eq!(arrangement.add_send(1, 2), Err(MixerError::BusNotFound));
        assert_eq!(arrangement.add_send(2, 1), Err(MixerError::TrackNotFound));
        arrangement.add_send(1, 1).unwrap();
        assert_eq!(arrangement.add_send(1, 1), Err(MixerError::SendExists));
        arrangement.set_send(1, 1, -12.0, false);
        // These are gone, which can happen if two changes cross each other.
        arrangement.set_send(1, 9, 0.0, true);
        arrangement.set_send(9, 1, 0.0, true);
        assert!(arrangement.remove_send(1, 9).is_none() && arrangement.remove_bus(9).is_none());
        let expected = Send {
            bus_id: 1,
            level_db: -12.0,
            enabled: false,
        };
        assert_eq!(arrangement.tracks[0].sends, [expected]);

        let (bus, sends) = arrangement.remove_bus(1).unwrap();
        assert_eq!((bus.id, sends), (1, vec![(1, expected)]));
        assert!(arrangement.buses.is_empty() && arrangement.tracks[0].sends.is_empty());
    }

    /// Buses and sends are not part of the history, so they may have changed since a track was
    /// removed.
    #[test]
    fn restored_tracks_fit_in() {
        let sends = MAX_SENDS_PER_TRACK as u64;
        let mut arrangement = arrangement(20, sends + 1);
        let mut history = UndoStack::default();
        arrangement.add_send(1, 1).unwrap();
        arrangement.add_send(1, 2).unwrap();
        let remove = EditCommand::RemoveTrack { track_id: 1 };
        history.push(&remove, &mut arrangement).unwrap();
        arrangement.remove_bus(1).unwrap();
        history.undo(&mut arrangement).unwrap();
        // The bus that is still there gets its send back.
        let bus_ids: Vec<u64> = arrangement.tracks[0]
            .sends
            .iter()
            .map(|s| s.bus_id)
            .collect();
        assert_eq!(bus_ids, [2]);

        history.redo(&mut arrangement).unwrap();
        for track_id in 2..=17 {
            for bus_id in 2..=sends + 1 {
                arrangement.add_send(track_id, bus_id).unwrap();
            }
        }
        let full = arrangement.clone();
        for _ in 0..2 {
            let result = history.undo(&mut arrangement);
            let expected = EditError::Mixer(MixerError::TooManySendsInTotal);
            assert_eq!(result, Err(expected));
            assert_eq!(arrangement, full);
        }
        // It works as soon as there is room.
        arrangement.remove_send(2, 2).unwrap();
        assert_eq!(history.undo(&mut arrangement), Ok(true));
        assert_eq!(arrangement.tracks.len(), 20);
        assert_eq!(arrangement.send_count(), MAX_SENDS_TOTAL);
    }

    #[test]
    fn buses_have_their_own_mute_and_solo() {
        let mut arrangement = arrangement(2, 3);
        let audible = |arrangement: &Arrangement| {
            let tracks = arrangement.tracks.iter();
            let tracks: Vec<bool> = tracks.map(|track| arrangement.is_audible(track)).collect();
            let buses = arrangement.buses.iter();
            let buses: Vec<bool> = buses.map(|bus| arrangement.is_bus_audible(bus)).collect();
            (tracks, buses)
        };
        arrangement.buses[0].mute = true;
        assert_eq!(audible(&arrangement).1, [false, true, true]);
        arrangement.buses[1].solo = true;
        // Tracks keep feeding all of them.
        assert_eq!(
            audible(&arrangement),
            (vec![true, true], vec![false, true, false])
        );
        // Muted and soloed at once.
        arrangement.buses[1].mute = true;
        assert_eq!(audible(&arrangement).1, [false; 3]);
        arrangement.tracks[0].solo = true;
        arrangement.buses[1].solo = false;
        assert_eq!(
            audible(&arrangement),
            (vec![true, false], vec![false, false, true])
        );
    }
}
