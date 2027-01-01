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
/// On a track or a bus.
pub const MAX_EFFECTS_PER_STRIP: usize = 8;

/// The lowest gain in decibels, which stands for silence.
pub const SILENCE_DB: f32 = -60.0;
/// [`MAX_GAIN`] in decibels.
pub const MAX_DB: f32 = 6.020_6;

/// The longest name of a bus, in characters.
const MAX_NAME_LENGTH: usize = 64;

/// Something with plugins. Tracks and buses, which have a strip in the mixer, count their IDs
/// separately.
///
/// The instrument of a track is something of its own, next to the effects. It has no strip: as
/// far as the mixer is concerned, it stands for its track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum StripId {
    Track(u64),
    Bus(u64),
    /// The instrument of the track with this ID.
    Instrument(u64),
}

/// Where a plugin is. It stays the same as long as the plugin is loaded, whatever happens to the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PluginPlace {
    pub strip: StripId,
    /// The [`Effect::slot`]. Always 0 for an instrument, except where
    /// [`Arrangement::plugin_identity`] says otherwise.
    pub slot: u32,
}

impl PluginPlace {
    pub fn new(strip: StripId, slot: u32) -> Self {
        Self { strip, slot }
    }

    /// The track whose instrument it is, if it is one.
    pub fn instrument_of(self) -> Option<u64> {
        match self.strip {
            StripId::Instrument(track_id) => Some(track_id),
            StripId::Track(_) | StripId::Bus(_) => None,
        }
    }
}

/// The place of an instrument, or of the effect that comes to an empty track or bus.
impl From<StripId> for PluginPlace {
    fn from(strip: StripId) -> Self {
        Self::new(strip, 0)
    }
}

/// A plugin on a track or bus. The sound goes through all of them, one after the other.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Effect {
    /// Tells it apart from the others on the same track or bus, and says nothing about their order: it
    /// stays the same when they are moved, and is not used again when one is unloaded, because undoing can
    /// bring that back. Only files have them in order, see [`project`](crate::project).
    pub slot: u32,
    pub plugin: PluginRef,
    /// Whether the sound goes past it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bypass: bool,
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
    /// In the order that the sound goes through them. At most [`MAX_EFFECTS_PER_STRIP`].
    #[serde(default)]
    pub effects: Vec<Effect>,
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
            effects: Vec::new(),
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
    SendNotFound,
    /// On a single track or bus.
    TooManyEffects,
    /// An effect, or a plugin that is an instrument.
    PluginNotFound,
    /// The track has no instrument with this parameter, or none that plays samples.
    InstrumentNotFound,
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
            Self::SendNotFound => write!(f, "the track does not send to this bus"),
            Self::PluginNotFound => write!(f, "the plugin is not there any more"),
            Self::InstrumentNotFound => write!(f, "the track has another instrument by now"),
            Self::TooManyEffects => write!(
                f,
                "a track or bus can have at most {MAX_EFFECTS_PER_STRIP} effects. Unload one of them \
                 first"
            ),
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

    /// Puts a bus at an index among the others, or at the end.
    pub(crate) fn insert_bus(&mut self, index: usize, bus: Bus) -> Result<(), MixerError> {
        if self.buses.len() >= MAX_BUSES {
            return Err(MixerError::TooManyBuses);
        }
        self.buses.insert(index.min(self.buses.len()), bus);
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
        self.insert_send(track_id, usize::MAX, Send::new(bus_id))
    }

    /// Puts a send at an index among the others of the track, or at the end.
    pub(crate) fn insert_send(
        &mut self,
        track_id: u64,
        index: usize,
        send: Send,
    ) -> Result<(), MixerError> {
        let bus_id = send.bus_id;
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
        track.sends.insert(index.min(track.sends.len()), send);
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

    /// The effects of a track or bus, in the order that the sound goes through them. Instruments have none
    /// of their own.
    pub fn effects(&self, strip: StripId) -> &[Effect] {
        let effects = match strip {
            StripId::Track(id) => self.track(id).map(|track| &track.effects),
            StripId::Bus(id) => self.bus(id).map(|bus| &bus.effects),
            StripId::Instrument(_) => None,
        };
        effects.map_or(&[], Vec::as_slice)
    }

    fn effects_mut(&mut self, strip: StripId) -> Option<&mut Vec<Effect>> {
        match strip {
            StripId::Track(id) => self.track_mut(id).map(|track| &mut track.effects),
            StripId::Bus(id) => self.bus_mut(id).map(|bus| &mut bus.effects),
            StripId::Instrument(_) => None,
        }
    }

    pub fn effect(&self, place: PluginPlace) -> Option<&Effect> {
        let mut effects = self.effects(place.strip).iter();
        effects.find(|effect| effect.slot == place.slot)
    }

    fn effect_mut(&mut self, place: PluginPlace) -> Option<&mut Effect> {
        let mut effects = self.effects_mut(place.strip)?.iter_mut();
        effects.find(|effect| effect.slot == place.slot)
    }

    /// Checks that there is a track or bus with room for one more effect.
    pub fn check_new_effect(&self, strip: StripId) -> Result<(), MixerError> {
        if self.strip_name(strip).is_none() {
            return Err(match strip {
                StripId::Track(_) | StripId::Instrument(_) => MixerError::TrackNotFound,
                StripId::Bus(_) => MixerError::BusNotFound,
            });
        }
        if self.effects(strip).len() >= MAX_EFFECTS_PER_STRIP {
            return Err(MixerError::TooManyEffects);
        }
        Ok(())
    }

    /// Puts an effect at an index among those of a track or bus, or at the end. Its slot has to be a new one.
    pub(crate) fn insert_effect(
        &mut self,
        strip: StripId,
        index: usize,
        effect: Effect,
    ) -> Result<(), MixerError> {
        self.check_new_effect(strip)?;
        if let Some(effects) = self.effects_mut(strip) {
            effects.insert(index.min(effects.len()), effect);
        }
        Ok(())
    }

    /// Adds an effect after all others, and returns its place. Its slot is not that of any other one that is
    /// there now. Whoever keeps a history has to care about those of the past.
    pub fn add_effect(
        &mut self,
        strip: StripId,
        plugin: PluginRef,
    ) -> Result<PluginPlace, MixerError> {
        self.check_new_effect(strip)?;
        let highest = self.effects(strip).iter().map(|effect| effect.slot).max();
        let slot = highest.map_or(0, |slot| slot + 1);
        if let Some(effects) = self.effects_mut(strip) {
            effects.push(Effect {
                slot,
                plugin,
                bypass: false,
            });
        }
        Ok(PluginPlace::new(strip, slot))
    }

    /// Removes an effect together with the automation of its parameters.
    pub fn remove_effect(&mut self, place: PluginPlace) -> Option<Effect> {
        let effects = self.effects_mut(place.strip)?;
        let index = effects
            .iter()
            .position(|effect| effect.slot == place.slot)?;
        let effect = effects.remove(index);
        self.remove_automation(|target| target.is_param_of(place));
        Some(effect)
    }

    /// Moves an effect to another index among those of the same track or bus, or to the last one. Returns
    /// whether that changes anything.
    pub fn move_effect(&mut self, place: PluginPlace, index: usize) -> bool {
        let Some(effects) = self.effects_mut(place.strip) else {
            return false;
        };
        let old = effects.iter().position(|effect| effect.slot == place.slot);
        let index = index.min(effects.len().saturating_sub(1));
        let Some(old) = old.filter(|old| *old != index) else {
            return false;
        };
        let effect = effects.remove(old);
        effects.insert(index, effect);
        true
    }

    /// Returns whether that changes anything.
    pub fn set_bypass(&mut self, place: PluginPlace, bypass: bool) -> bool {
        match self.effect_mut(place) {
            Some(effect) => std::mem::replace(&mut effect.bypass, bypass) != bypass,
            None => false,
        }
    }

    /// The plugin at a place, whether it is an effect or an instrument.
    pub fn plugin_at(&self, place: PluginPlace) -> Option<&PluginRef> {
        match place.instrument_of() {
            Some(track_id) => self.track(track_id)?.instrument_plugin.as_ref(),
            None => self.effect(place).map(|effect| &effect.plugin),
        }
    }

    /// What tells the plugin at a place apart from all others that have ever been there. For an effect, that
    /// is the place itself. The instruments of a track come one after the other at the same place, so this
    /// has another slot for each of them, see [`Track::instrument_slot`].
    pub fn plugin_identity(&self, place: PluginPlace) -> Option<PluginPlace> {
        match place.instrument_of() {
            Some(track_id) => {
                let track = self.track(track_id)?;
                track.instrument_plugin.as_ref()?;
                Some(PluginPlace::new(place.strip, track.instrument_slot))
            }
            None => self.effect(place).map(|_| place),
        }
    }

    /// Where a plugin is now, given its [identity](Self::plugin_identity). `None` if it is not there.
    pub fn place_of(&self, identity: PluginPlace) -> Option<PluginPlace> {
        let place = match identity.instrument_of() {
            Some(_) => identity.strip.into(),
            None => identity,
        };
        (self.plugin_identity(place) == Some(identity)).then_some(place)
    }

    /// Replaces what is known about the plugin at a place, if there is one.
    pub fn update_plugin(&mut self, place: PluginPlace, plugin: PluginRef) {
        let old = match place.instrument_of() {
            Some(track_id) => self
                .track_mut(track_id)
                .and_then(|track| track.instrument_plugin.as_mut()),
            None => self.effect_mut(place).map(|effect| &mut effect.plugin),
        };
        if let Some(old) = old {
            *old = plugin;
        }
    }

    /// The places of all plugins: for each track its instrument and its effects, and then those of the
    /// buses, in the order that the sound goes through them.
    pub fn plugin_places(&self) -> impl Iterator<Item = PluginPlace> {
        let tracks = self.tracks.iter().flat_map(|track| {
            let instrument = StripId::Instrument(track.id).into();
            let instrument = track.instrument_plugin.is_some().then_some(instrument);
            instrument
                .into_iter()
                .chain(places(StripId::Track(track.id), &track.effects))
        });
        let buses = self.buses.iter();
        tracks.chain(buses.flat_map(|bus| places(StripId::Bus(bus.id), &bus.effects)))
    }
}

fn places(strip: StripId, effects: &[Effect]) -> impl Iterator<Item = PluginPlace> {
    let slots = effects.iter().map(|effect| effect.slot);
    slots.map(move |slot| PluginPlace::new(strip, slot))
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

    /// The history undoes one change after the other, so that everything is there again. If something has
    /// changed past it, a restored track still gets along with that.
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

    fn plugin(name: &str) -> PluginRef {
        PluginRef {
            format: crate::plugin::PluginFormat::Clap,
            id: name.into(),
            name: name.into(),
            vendor: String::new(),
            version: String::new(),
            path: "p".into(),
            is_instrument: false,
        }
    }

    #[test]
    fn effects_are_limited_and_keep_their_slots() {
        for strip in [StripId::Track(1), StripId::Bus(1)] {
            let mut arrangement = arrangement(1, 1);
            let names = |arrangement: &Arrangement| -> String {
                let effects = arrangement.effects(strip).iter();
                effects.map(|effect| &*effect.plugin.name).collect()
            };
            for (slot, name) in (0..).zip(["a", "b", "c"]) {
                let place = arrangement.add_effect(strip, plugin(name)).unwrap();
                assert_eq!(place, PluginPlace::new(strip, slot));
            }
            assert_eq!(names(&arrangement), "abc");
            let place = |slot| PluginPlace::new(strip, slot);
            // To a place among the others, and not beyond the last one.
            for (slot, index, moved, expected) in [
                (2, 0, true, "cab"),
                (0, 1, false, "cab"),
                (2, 99, true, "abc"),
                (9, 0, false, "abc"),
                (1, 0, true, "bac"),
            ] {
                assert_eq!(arrangement.move_effect(place(slot), index), moved);
                assert_eq!(names(&arrangement), expected);
            }
            assert_eq!(arrangement.plugin_at(place(1)), Some(&plugin("b")));
            assert_eq!(
                arrangement.remove_effect(place(0)).unwrap().plugin.name,
                "a"
            );
            assert!(arrangement.remove_effect(place(0)).is_none());
            // The new one is no other that is still there.
            assert_eq!(arrangement.add_effect(strip, plugin("d")), Ok(place(3)));
            assert_eq!(names(&arrangement), "bcd");
            assert_eq!(arrangement.plugin_places().count(), 3);

            while arrangement.effects(strip).len() < MAX_EFFECTS_PER_STRIP {
                arrangement.add_effect(strip, plugin("x")).unwrap();
            }
            let full = arrangement.clone();
            let refused = arrangement.add_effect(strip, plugin("y"));
            assert_eq!(refused, Err(MixerError::TooManyEffects));
            assert!(
                refused
                    .unwrap_err()
                    .to_string()
                    .contains("at most 8 effects")
            );
            assert_eq!(arrangement, full);
        }
        let mut arrangement = arrangement(1, 1);
        for (strip, error) in [
            (StripId::Track(9), MixerError::TrackNotFound),
            (StripId::Bus(9), MixerError::BusNotFound),
        ] {
            assert_eq!(arrangement.add_effect(strip, plugin("a")), Err(error));
        }
    }
}
