//! The edits of the mixer: the settings of tracks, buses, sends, the master, effects and instruments.
//!
//! What they remove takes its automation along, and the inverse brings it back.
//!
//! # Plugins
//!
//! An arrangement only knows which plugins there are. So [`MixerEdit::InsertEffect`] and the like say
//! where a plugin belongs, and whoever carries them out looks after the plugin itself: it stays loaded as
//! long as the history can bring it back, see [`UndoStack::plugins`](crate::undo::UndoStack::plugins). The values of its parameters are not
//! in the arrangement either, so [`MixerEdit::SetPluginParam`] has both, the old and the new one.
//!
//! # Hearing the audio input
//!
//! Nothing but the user turns that on. So an inverse that gives a track its source back never does, and
//! the track has to be armed again. Arming itself is no edit.

use std::collections::BTreeSet;

use serde_derive::{Deserialize, Serialize};

use super::{EditCommand, EditError, valid};
use crate::arrangement::{Arrangement, PluginRef, Track};
use crate::automation::{AutomationError, AutomationLane, AutomationTarget, MAX_AUTOMATION_LANES};
use crate::input::InputSource;
use crate::instrument::{InstrumentKind, Sample, SamplerSettings, SynthParams};
use crate::mixer::{Bus, Effect, MixerError, PluginPlace, Send, StripId};

/// A change to the mixer, as a part of an [`EditCommand`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MixerEdit {
    SetTrackGain {
        track_id: u64,
        gain: f32,
    },
    SetTrackPan {
        track_id: u64,
        pan: f32,
    },
    SetTrackMute {
        track_id: u64,
        mute: bool,
    },
    SetTrackSolo {
        track_id: u64,
        solo: bool,
    },
    SetTrackInputSource {
        track_id: u64,
        source: InputSource,
        /// Whether the audio input can be heard afterwards, if the track is armed for it.
        monitor: bool,
    },
    SetMasterGain {
        gain: f32,
    },
    SetLimiter {
        on: bool,
    },
    /// Adds a bus with sends to it.
    InsertBus {
        /// How many buses are before it.
        index: usize,
        bus: Box<Bus>,
        sends: Vec<PlacedSend>,
        automation: Vec<AutomationLane>,
    },
    /// Removes a bus with its effects and all sends to it.
    RemoveBus {
        bus_id: u64,
    },
    RenameBus {
        bus_id: u64,
        name: String,
    },
    SetBusGain {
        bus_id: u64,
        gain_db: f32,
    },
    SetBusPan {
        bus_id: u64,
        pan: f32,
    },
    SetBusMute {
        bus_id: u64,
        mute: bool,
    },
    SetBusSolo {
        bus_id: u64,
        solo: bool,
    },
    /// Lets a track send to a bus, at 0 dB.
    AddSend {
        track_id: u64,
        bus_id: u64,
    },
    /// Adds a send exactly as it is given.
    PutSend {
        send: PlacedSend,
        automation: Vec<AutomationLane>,
    },
    SetSend {
        track_id: u64,
        bus_id: u64,
        level_db: f32,
        enabled: bool,
    },
    RemoveSend {
        track_id: u64,
        bus_id: u64,
    },
    InsertEffect {
        strip: StripId,
        /// How many effects of the track or bus are before it.
        index: usize,
        effect: Box<Effect>,
        automation: Vec<AutomationLane>,
    },
    RemoveEffect {
        place: PluginPlace,
    },
    BypassEffect {
        place: PluginPlace,
        bypass: bool,
    },
    MoveEffect {
        place: PluginPlace,
        index: usize,
    },
    /// Gives a track an instrument of the program with its defaults, or takes away the one that it has. See
    /// [`Arrangement::set_instrument`].
    SetInstrument {
        track_id: u64,
        instrument: Option<InstrumentKind>,
    },
    /// Gives a track an instrument exactly as it is given. This is how plugins are chosen, and how the
    /// previous instrument comes back.
    PutInstrument {
        track_id: u64,
        instrument: Box<TrackInstrument>,
    },
    /// What the sampler of a track plays.
    SetSample {
        track_id: u64,
        sample: Option<Sample>,
    },
    SetInstrumentParam {
        track_id: u64,
        param_id: u32,
        value: f64,
    },
    /// Changes a parameter of an effect, or of a plugin that is an instrument.
    SetPluginParam {
        /// See [`Arrangement::plugin_identity`].
        plugin: PluginPlace,
        param_id: u32,
        /// The value until now.
        from: f64,
        to: f64,
    },
}

/// A send and where it belongs.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PlacedSend {
    pub track_id: u64,
    /// How many sends of the track are before it.
    pub index: usize,
    pub send: Send,
}

/// Everything about the instrument of a track, including none.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackInstrument {
    pub kind: Option<InstrumentKind>,
    pub synth: SynthParams,
    pub sampler: SamplerSettings,
    pub plugin: Option<PluginRef>,
    /// See [`Track::instrument_slot`].
    pub slot: u32,
    /// The choice of an instrument may change that of the track, see [`Arrangement::set_instrument`].
    pub input_source: InputSource,
    /// That of its parameters.
    pub automation: Vec<AutomationLane>,
}

impl TrackInstrument {
    pub fn of(arrangement: &Arrangement, track_id: u64) -> Option<Self> {
        let track = arrangement.track(track_id)?;
        Some(Self {
            kind: track.instrument,
            synth: track.instrument_params,
            sampler: track.sampler.clone(),
            plugin: track.instrument_plugin.clone(),
            slot: track.instrument_slot,
            input_source: track.input_source,
            automation: lanes(arrangement, |target| target.is_of_instrument(track_id)),
        })
    }

    fn give_to(&self, track: &mut Track) {
        track.instrument = self.kind;
        track.instrument_params = self.synth;
        track.sampler = self.sampler.clone();
        track.instrument_plugin.clone_from(&self.plugin);
        track.instrument_slot = self.slot;
        if track.input_source != self.input_source {
            track.input_source = self.input_source;
            track.monitor = false;
        }
    }
}

impl From<MixerEdit> for EditCommand {
    fn from(edit: MixerEdit) -> Self {
        Self::Mixer(edit)
    }
}

impl MixerEdit {
    /// The same as [`EditCommand::apply`].
    pub(super) fn apply(&self, arrangement: &mut Arrangement) -> Result<(), EditError> {
        match self {
            Self::SetTrackGain { track_id, gain } => {
                let gain = valid_value(*gain)?;
                track_mut(arrangement, *track_id)?.set_gain(gain);
            }
            Self::SetTrackPan { track_id, pan } => {
                let pan = valid_value(*pan)?;
                track_mut(arrangement, *track_id)?.set_pan(pan);
            }
            Self::SetTrackMute { track_id, mute } => {
                track_mut(arrangement, *track_id)?.mute = *mute;
            }
            Self::SetTrackSolo { track_id, solo } => {
                track_mut(arrangement, *track_id)?.solo = *solo;
            }
            Self::SetTrackInputSource {
                track_id,
                source,
                monitor,
            } => {
                let track = track_mut(arrangement, *track_id)?;
                track.set_input_source(*source);
                track.monitor &= *monitor;
            }
            Self::SetMasterGain { gain } => arrangement.master.set_gain(valid_value(*gain)?),
            Self::SetLimiter { on } => arrangement.master.limiter = *on,
            Self::InsertBus {
                index,
                bus,
                sends,
                automation,
            } => all_or_nothing(arrangement, |arrangement| {
                arrangement.insert_bus(*index, Bus::clone(bus))?;
                for PlacedSend {
                    track_id,
                    index,
                    send,
                } in sends
                {
                    arrangement.insert_send(*track_id, *index, *send)?;
                }
                put_lanes(arrangement, automation)
            })?,
            Self::RemoveBus { bus_id } => {
                let removed = arrangement.remove_bus(*bus_id);
                removed.ok_or(MixerError::BusNotFound)?;
            }
            Self::RenameBus { bus_id, name } => bus_mut(arrangement, *bus_id)?.set_name(name),
            Self::SetBusGain { bus_id, gain_db } => {
                let gain_db = valid_value(*gain_db)?;
                bus_mut(arrangement, *bus_id)?.set_gain_db(gain_db);
            }
            Self::SetBusPan { bus_id, pan } => {
                let pan = valid_value(*pan)?;
                bus_mut(arrangement, *bus_id)?.set_pan(pan);
            }
            Self::SetBusMute { bus_id, mute } => bus_mut(arrangement, *bus_id)?.mute = *mute,
            Self::SetBusSolo { bus_id, solo } => bus_mut(arrangement, *bus_id)?.solo = *solo,
            Self::AddSend { track_id, bus_id } => arrangement.add_send(*track_id, *bus_id)?,
            Self::PutSend { send, automation } => {
                all_or_nothing(arrangement, |arrangement| {
                    arrangement.insert_send(send.track_id, send.index, send.send)?;
                    put_lanes(arrangement, automation)
                })?;
            }
            Self::SetSend {
                track_id,
                bus_id,
                level_db,
                enabled,
            } => {
                let level_db = valid_value(*level_db)?;
                send(arrangement, *track_id, *bus_id)?;
                arrangement.set_send(*track_id, *bus_id, level_db, *enabled);
            }
            Self::RemoveSend { track_id, bus_id } => {
                let removed = arrangement.remove_send(*track_id, *bus_id);
                removed.ok_or(MixerError::SendNotFound)?;
            }
            Self::InsertEffect {
                strip,
                index,
                effect,
                automation,
            } => all_or_nothing(arrangement, |arrangement| {
                arrangement.insert_effect(*strip, *index, Effect::clone(effect))?;
                put_lanes(arrangement, automation)
            })?,
            Self::RemoveEffect { place } => {
                let removed = arrangement.remove_effect(*place);
                removed.ok_or(MixerError::PluginNotFound)?;
            }
            Self::BypassEffect { place, bypass } => {
                effect(arrangement, *place)?;
                arrangement.set_bypass(*place, *bypass);
            }
            Self::MoveEffect { place, index } => {
                effect(arrangement, *place)?;
                arrangement.move_effect(*place, *index);
            }
            Self::SetInstrument {
                track_id,
                instrument,
            } => {
                track_mut(arrangement, *track_id)?;
                if *instrument == Some(InstrumentKind::Plugin) {
                    return Err(MixerError::PluginNotFound.into());
                }
                arrangement.set_instrument(*track_id, *instrument);
            }
            Self::PutInstrument {
                track_id,
                instrument,
            } => all_or_nothing(arrangement, |arrangement| {
                instrument.give_to(track_mut(arrangement, *track_id)?);
                arrangement.remove_automation(|target| target.is_of_instrument(*track_id));
                put_lanes(arrangement, &instrument.automation)
            })?,
            Self::SetSample { track_id, sample } => {
                sampler(arrangement, *track_id)?;
                let track = track_mut(arrangement, *track_id)?;
                track.sampler.sample.clone_from(sample);
            }
            Self::SetInstrumentParam {
                track_id,
                param_id,
                value,
            } => {
                let value = valid(*value)?;
                let track = track_mut(arrangement, *track_id)?;
                let is_known = track.set_instrument_param(*param_id, value);
                is_known
                    .then_some(())
                    .ok_or(MixerError::InstrumentNotFound)?;
            }
            Self::SetPluginParam { plugin, to, .. } => {
                valid(*to)?;
                let place = arrangement.place_of(*plugin);
                place.ok_or(MixerError::PluginNotFound)?;
            }
        }
        Ok(())
    }

    /// The same as [`EditCommand::inverse`].
    pub(super) fn inverse(&self, before: &Arrangement) -> Result<Self, EditError> {
        let track = |id: u64| before.track(id).ok_or(EditError::TrackNotFound);
        let bus = |id: u64| {
            let bus = before.bus(id);
            bus.ok_or(EditError::Mixer(MixerError::BusNotFound))
        };
        Ok(match self {
            Self::SetTrackGain { track_id, .. } => Self::SetTrackGain {
                track_id: *track_id,
                gain: track(*track_id)?.gain,
            },
            Self::SetTrackPan { track_id, .. } => Self::SetTrackPan {
                track_id: *track_id,
                pan: track(*track_id)?.pan,
            },
            Self::SetTrackMute { track_id, .. } => Self::SetTrackMute {
                track_id: *track_id,
                mute: track(*track_id)?.mute,
            },
            Self::SetTrackSolo { track_id, .. } => Self::SetTrackSolo {
                track_id: *track_id,
                solo: track(*track_id)?.solo,
            },
            Self::SetTrackInputSource { track_id, .. } => Self::SetTrackInputSource {
                track_id: *track_id,
                source: track(*track_id)?.input_source,
                monitor: false,
            },
            Self::SetMasterGain { .. } => Self::SetMasterGain {
                gain: before.master.gain,
            },
            Self::SetLimiter { .. } => Self::SetLimiter {
                on: before.master.limiter,
            },
            Self::InsertBus { bus, .. } => Self::RemoveBus { bus_id: bus.id },
            Self::RemoveBus { bus_id } => Self::InsertBus {
                index: before
                    .buses
                    .iter()
                    .position(|bus| bus.id == *bus_id)
                    .unwrap_or_default(),
                bus: Box::new(bus(*bus_id)?.clone()),
                sends: before
                    .tracks
                    .iter()
                    .filter_map(|track| placed_send(track, *bus_id))
                    .collect(),
                automation: lanes(before, |target| target.needs_bus(*bus_id)),
            },
            Self::RenameBus { bus_id, .. } => Self::RenameBus {
                bus_id: *bus_id,
                name: bus(*bus_id)?.name.clone(),
            },
            Self::SetBusGain { bus_id, .. } => Self::SetBusGain {
                bus_id: *bus_id,
                gain_db: bus(*bus_id)?.gain_db,
            },
            Self::SetBusPan { bus_id, .. } => Self::SetBusPan {
                bus_id: *bus_id,
                pan: bus(*bus_id)?.pan,
            },
            Self::SetBusMute { bus_id, .. } => Self::SetBusMute {
                bus_id: *bus_id,
                mute: bus(*bus_id)?.mute,
            },
            Self::SetBusSolo { bus_id, .. } => Self::SetBusSolo {
                bus_id: *bus_id,
                solo: bus(*bus_id)?.solo,
            },
            Self::AddSend { track_id, bus_id } => Self::RemoveSend {
                track_id: *track_id,
                bus_id: *bus_id,
            },
            Self::PutSend { send, .. } => Self::RemoveSend {
                track_id: send.track_id,
                bus_id: send.send.bus_id,
            },
            Self::SetSend {
                track_id, bus_id, ..
            } => {
                let send = send(before, *track_id, *bus_id)?;
                Self::SetSend {
                    track_id: *track_id,
                    bus_id: *bus_id,
                    level_db: send.level_db,
                    enabled: send.enabled,
                }
            }
            Self::RemoveSend { track_id, bus_id } => {
                let send = placed_send(track(*track_id)?, *bus_id);
                let level = AutomationTarget::TrackSendLevel {
                    track_id: *track_id,
                    bus_id: *bus_id,
                };
                Self::PutSend {
                    send: send.ok_or(MixerError::SendNotFound)?,
                    automation: lanes(before, |target| target == level),
                }
            }
            Self::InsertEffect { strip, effect, .. } => Self::RemoveEffect {
                place: PluginPlace::new(*strip, effect.slot),
            },
            Self::RemoveEffect { place } => {
                let (index, effect) = effect(before, *place)?;
                Self::InsertEffect {
                    strip: place.strip,
                    index,
                    effect: Box::new(effect.clone()),
                    automation: lanes(before, |target| target.is_param_of(*place)),
                }
            }
            Self::BypassEffect { place, .. } => Self::BypassEffect {
                place: *place,
                bypass: effect(before, *place)?.1.bypass,
            },
            Self::MoveEffect { place, .. } => Self::MoveEffect {
                place: *place,
                index: effect(before, *place)?.0,
            },
            Self::SetInstrument { track_id, .. } | Self::PutInstrument { track_id, .. } => {
                let instrument = TrackInstrument::of(before, *track_id);
                Self::PutInstrument {
                    track_id: *track_id,
                    instrument: Box::new(instrument.ok_or(EditError::TrackNotFound)?),
                }
            }
            Self::SetSample { track_id, .. } => Self::SetSample {
                track_id: *track_id,
                sample: sampler(before, *track_id)?.sample.clone(),
            },
            Self::SetInstrumentParam {
                track_id, param_id, ..
            } => {
                let value = track(*track_id)?.instrument_param(*param_id);
                Self::SetInstrumentParam {
                    track_id: *track_id,
                    param_id: *param_id,
                    value: value.ok_or(MixerError::InstrumentNotFound)?,
                }
            }
            Self::SetPluginParam {
                plugin,
                param_id,
                from,
                to,
            } => Self::SetPluginParam {
                plugin: *plugin,
                param_id: *param_id,
                from: *to,
                to: *from,
            },
        })
    }

    /// See [`EditCommand::target`].
    pub(super) fn target(&self) -> Option<AutomationTarget> {
        Some(match *self {
            Self::SetTrackGain { track_id, .. } => AutomationTarget::TrackGain(track_id),
            Self::SetTrackPan { track_id, .. } => AutomationTarget::TrackPan(track_id),
            Self::SetMasterGain { .. } => AutomationTarget::MasterGain,
            Self::SetBusGain { bus_id, .. } => AutomationTarget::BusGain(bus_id),
            Self::SetBusPan { bus_id, .. } => AutomationTarget::BusPan(bus_id),
            Self::SetSend {
                track_id, bus_id, ..
            } => AutomationTarget::TrackSendLevel { track_id, bus_id },
            Self::SetInstrumentParam {
                track_id, param_id, ..
            } => AutomationTarget::InstrumentParam { track_id, param_id },
            _ => return None,
        })
    }

    /// The automation that the command brings along.
    pub(super) fn automation_mut(&mut self) -> Option<&mut Vec<AutomationLane>> {
        match self {
            Self::InsertBus { automation, .. }
            | Self::PutSend { automation, .. }
            | Self::InsertEffect { automation, .. } => Some(automation),
            Self::PutInstrument { instrument, .. } => Some(&mut instrument.automation),
            _ => None,
        }
    }

    /// Adds the plugins that the command can bring back.
    pub(super) fn add_plugins(&self, plugins: &mut BTreeSet<PluginPlace>) {
        match self {
            Self::InsertBus { bus, .. } => add_effects(StripId::Bus(bus.id), &bus.effects, plugins),
            Self::InsertEffect { strip, effect, .. } => {
                plugins.insert(PluginPlace::new(*strip, effect.slot));
            }
            Self::PutInstrument {
                track_id,
                instrument,
            } if instrument.plugin.is_some() => {
                let strip = StripId::Instrument(*track_id);
                plugins.insert(PluginPlace::new(strip, instrument.slot));
            }
            _ => {}
        }
    }

    /// Whether the command is about a plugin and nothing else.
    pub(super) fn is_about_plugin(&self, identity: PluginPlace) -> bool {
        match self {
            Self::InsertEffect { strip, effect, .. } => {
                PluginPlace::new(*strip, effect.slot) == identity
            }
            Self::RemoveEffect { place }
            | Self::BypassEffect { place, .. }
            | Self::MoveEffect { place, .. } => *place == identity,
            Self::SetPluginParam { plugin, .. } => *plugin == identity,
            _ => false,
        }
    }
}

pub(super) fn add_effects(strip: StripId, effects: &[Effect], plugins: &mut BTreeSet<PluginPlace>) {
    let slots = effects.iter().map(|effect| effect.slot);
    plugins.extend(slots.map(|slot| PluginPlace::new(strip, slot)));
}

/// Makes several changes of which a later one may fail.
fn all_or_nothing(
    arrangement: &mut Arrangement,
    change: impl FnOnce(&mut Arrangement) -> Result<(), EditError>,
) -> Result<(), EditError> {
    let mut changed = arrangement.clone();
    change(&mut changed)?;
    *arrangement = changed;
    Ok(())
}

fn put_lanes(arrangement: &mut Arrangement, lanes: &[AutomationLane]) -> Result<(), EditError> {
    if arrangement.automation.len() + lanes.len() > MAX_AUTOMATION_LANES {
        return Err(AutomationError::TooManyLanes.into());
    }
    for lane in lanes {
        arrangement.put_lane(lane.clone())?;
    }
    Ok(())
}

fn lanes(
    arrangement: &Arrangement,
    is_wanted: impl Fn(AutomationTarget) -> bool,
) -> Vec<AutomationLane> {
    let lanes = arrangement.automation.iter();
    lanes
        .filter(|lane| is_wanted(lane.target))
        .cloned()
        .collect()
}

fn valid_value(value: f32) -> Result<f32, EditError> {
    (!value.is_nan())
        .then_some(value)
        .ok_or(EditError::InvalidValue)
}

fn track_mut(arrangement: &mut Arrangement, id: u64) -> Result<&mut Track, EditError> {
    arrangement.track_mut(id).ok_or(EditError::TrackNotFound)
}

fn bus_mut(arrangement: &mut Arrangement, id: u64) -> Result<&mut Bus, EditError> {
    let bus = arrangement.bus_mut(id);
    bus.ok_or(EditError::Mixer(MixerError::BusNotFound))
}

fn send(arrangement: &Arrangement, track_id: u64, bus_id: u64) -> Result<&Send, EditError> {
    let track = arrangement.track(track_id);
    let send = track.and_then(|track| track.send(bus_id));
    send.ok_or(EditError::Mixer(MixerError::SendNotFound))
}

fn placed_send(track: &Track, bus_id: u64) -> Option<PlacedSend> {
    let index = track.sends.iter().position(|send| send.bus_id == bus_id)?;
    Some(PlacedSend {
        track_id: track.id,
        index,
        send: track.sends[index],
    })
}

/// An effect and its index among those of the same track or bus.
fn effect(arrangement: &Arrangement, place: PluginPlace) -> Result<(usize, &Effect), EditError> {
    let mut effects = arrangement.effects(place.strip).iter().enumerate();
    let effect = effects.find(|(_, effect)| effect.slot == place.slot);
    effect.ok_or(EditError::Mixer(MixerError::PluginNotFound))
}

fn sampler(arrangement: &Arrangement, track_id: u64) -> Result<&SamplerSettings, EditError> {
    let track = arrangement
        .track(track_id)
        .ok_or(EditError::TrackNotFound)?;
    match track.instrument {
        Some(InstrumentKind::Sampler) => Ok(&track.sampler),
        _ => Err(MixerError::InstrumentNotFound.into()),
    }
}

#[cfg(test)]
mod tests;
