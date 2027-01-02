//! Edits and the history, and what they mean for plugins, instruments and the mixer.
//!
//! Every change that can be undone is an [`EditCommand`], and takes the same way whether it is carried
//! out, undone or repeated, see [`Player::transition`]. The commands only change the arrangement. What is
//! not a part of it follows afterwards:
//!
//! - **Plugins** stay loaded as long as the history can bring them back. One that the arrangement does not
//!   mention any more is parked. When it is back, the same instance goes on with everything that it had,
//!   also with what it does not save. Its window is closed in the meantime.
//! - If there are more than [`MAX_PARKED`] of these, the states of the oldest ones are saved, and they are
//!   shut down. Undoing loads them again, which takes as long as at first.
//! - **The values of a plugin's parameters** are in the command and go to the plugin's queue. While the user
//!   drags a control, the plugin gets there gradually.
//! - **Buses, sends and instruments** that are gone fade out first, see [`Leaving`](super::leaving).
//! - **A recording** ends the notes of tracks that do not get MIDI any more.
//!
//! # Dragging
//!
//! While the user holds a fader or a slider, every movement changes the arrangement and is heard, but none
//! of them is a step of the history. All of them together become one when the user lets go. Whatever needs
//! the history before that, such as undoing or another edit, makes a step of what has happened so far. If
//! automation is being written in the meantime, all of that is a part of the same step, see
//! [`writing`](super::writing).
//!
//! # The audio thread
//!
//! It gets a snapshot, as after any other change. If nothing but parameters of
//! instruments or plugins have changed, it does not even get that. Either way, only the notes of
//! tracks end whose clips or instrument have changed, see [`mixer`](rustystudio_core::mixer).

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use rustystudio_core::arrangement::{Clip, Track, samples_to_beats};
use rustystudio_core::automation::AutomationTarget;
use rustystudio_core::edit::{EditCommand, EditError, MixerEdit, TrackInstrument};
use rustystudio_core::error::RustyStudioError;
use rustystudio_core::input::InputSource;
use rustystudio_core::instrument::{InstrumentKind, Sample, plugin_param_id};
use rustystudio_core::mixer::{
    Bus, Effect, MAX_BLOCK_FRAMES, MixerError, PluginPlace, Send, StripId, check_sample_rate,
};
use rustystudio_core::plugin::{PluginDescriptor, PluginError, PluginProcessor, PluginSlot};
use rustystudio_core::project::SavedPluginState;

use super::{LoadedPlugin, Player};
use crate::audio::{AudioError, load_sample};

/// How many plugins stay loaded only because undoing could bring them back. Some of them take
/// hundreds of megabytes.
pub(super) const MAX_PARKED: usize = 16;

/// A control that the user holds.
pub(super) struct Touch {
    target: AutomationTarget,
    /// What undoes everything that the user has done with it. `None` as long as that is nothing.
    before: Option<EditCommand>,
    /// Whether the user has moved it. Only then does it count for automation.
    has_moved: bool,
}

/// A plugin that was shut down although undoing can bring it back.
pub(super) struct PutAway {
    descriptor: PluginDescriptor,
    state: SavedPluginState,
}

/// What has to fade out, or end its notes, if it is gone after a change.
struct Before {
    buses: Vec<Bus>,
    /// With the IDs of their tracks.
    sends: Vec<(u64, Send)>,
    /// The tracks that get MIDI.
    midi: Vec<u64>,
}

impl Player {
    /// Carries out a command and makes it a step that can be undone, unless it is a part of a longer
    /// movement.
    pub fn edit(&mut self, command: &EditCommand) -> Result<(), AudioError> {
        if let Some(target) = self.target_of(command)
            && (self.touched_target() == Some(target) || self.is_written_by(target))
        {
            return self.drag(target, command);
        }
        self.settle();
        self.make_way_for(command);
        self.transition(is_only_about_params(command), |player| {
            player.history.push(command, &mut player.arrangement)?;
            if let Err(error) = player.check_clips(&player.arrangement.clips) {
                player.history.cancel(&mut player.arrangement)?;
                return Err(error);
            }
            Ok(())
        })?;
        self.send_params(&command.plugin_params(), false)
    }

    /// The parameter that a command sets, if that is all it does.
    fn target_of(&mut self, command: &EditCommand) -> Option<AutomationTarget> {
        match command {
            EditCommand::Mixer(MixerEdit::SetPluginParam {
                plugin, param_id, ..
            }) => {
                let place = self.arrangement.place_of(*plugin)?;
                self.param_target(place, *param_id)
            }
            // Turning a send on or off is not about its level.
            EditCommand::Mixer(MixerEdit::SetSend {
                track_id,
                bus_id,
                enabled,
                ..
            }) => {
                let send = self.arrangement.track(*track_id)?.send(*bus_id)?;
                command.target().filter(|_| send.enabled == *enabled)
            }
            _ => command.target(),
        }
    }

    /// The user takes hold of the control of a parameter. `again` is whether this goes on with what the last
    /// step was about.
    pub fn touch(&mut self, target: AutomationTarget, again: bool) {
        self.release();
        self.begin_movement();
        // Only these have a target, apart from parameters of plugins, which no double click resets.
        let is_same = |command: &EditCommand| command.target() == Some(target);
        let before = match again {
            true => self.history.take_last(is_same),
            false => None,
        };
        self.touch = Some(Touch {
            target,
            before,
            has_moved: false,
        });
    }

    /// The user lets go of the control, so what has happened to the parameter becomes a step.
    pub fn release(&mut self) {
        // Up to here, it may have been written.
        self.update_writing();
        self.settle();
        self.touch = None;
        self.update_writing();
    }

    fn touched_target(&self) -> Option<AutomationTarget> {
        self.touch.as_ref().map(|touch| touch.target)
    }

    /// The parameter that the user holds the control of, once it was moved.
    pub(super) fn moved_target(&self) -> Option<AutomationTarget> {
        let touch = self.touch.as_ref().filter(|touch| touch.has_moved);
        touch.map(|touch| touch.target)
    }

    /// Nothing counts as moved until the user moves it again.
    pub(super) fn forget_movement(&mut self) {
        if let Some(touch) = &mut self.touch {
            touch.has_moved = false;
        }
    }

    /// Hands over what undoes the movement of a control so far, because it becomes a part of something else.
    pub(super) fn take_movement(&mut self, target: AutomationTarget) -> Option<EditCommand> {
        let touch = self.touch.as_mut();
        touch.filter(|touch| touch.target == target)?.before.take()
    }

    /// Carries out a command that is a part of a longer movement, or of automation that is being written.
    fn drag(&mut self, target: AutomationTarget, command: &EditCommand) -> Result<(), AudioError> {
        self.update_writing();
        let inverse = command.inverse(&self.arrangement)?;
        if let Some(touch) = self.touch.as_mut().filter(|touch| touch.target == target) {
            touch.has_moved = true;
        }
        self.transition(is_only_about_params(command), |player| {
            Ok(command.apply(&mut player.arrangement)?)
        })?;
        let is_held = self.touched_target() == Some(target);
        self.send_params(&command.plugin_params(), is_held)?;
        let Some(inverse) = self.write_change(target, command, inverse) else {
            return Ok(());
        };
        match self.touch.as_mut().filter(|touch| touch.target == target) {
            Some(touch) => goes_on(touch.before.get_or_insert(inverse), command),
            // It could not be written after all.
            None => self.history.push_done(inverse, &self.arrangement)?,
        }
        Ok(())
    }

    /// Makes a step of what the user has done with a control so far.
    fn settle(&mut self) {
        let before = self.touch.as_mut().and_then(|touch| touch.before.take());
        if let Some(before) = before {
            // What it is about may have been removed in the meantime. Then there is nothing to undo.
            let _ = self.history.push_done(before, &self.arrangement);
            self.forget_plugins();
        }
    }

    /// The same, but does nothing if what the command is about has been removed in the meantime, or if the
    /// value is no number.
    pub fn change(&mut self, command: &EditCommand) -> Result<(), AudioError> {
        match self.edit(command) {
            Err(AudioError::EditError(
                EditError::TrackNotFound
                | EditError::InvalidValue
                | EditError::Mixer(
                    MixerError::BusNotFound
                    | MixerError::SendNotFound
                    | MixerError::PluginNotFound
                    | MixerError::InstrumentNotFound,
                ),
            )) => Ok(()),
            result => result,
        }
    }

    /// Takes back the last edit, if there is one.
    pub fn undo(&mut self) -> Result<(), AudioError> {
        self.stop_writing();
        self.settle();
        let Some(command) = self.history.next_undo() else {
            return Ok(());
        };
        let (is_small, params) = (is_only_about_params(command), command.plugin_params());
        self.transition(is_small, |player| {
            player.history.undo(&mut player.arrangement)?;
            if let Err(error) = player.check_clips(&player.arrangement.clips) {
                player.history.redo(&mut player.arrangement)?;
                return Err(error);
            }
            Ok(())
        })?;
        self.changed_params.extend(&params);
        self.send_params(&params, false)
    }

    /// Repeats the edit that was undone last, if there is one.
    pub fn redo(&mut self) -> Result<(), AudioError> {
        self.stop_writing();
        self.settle();
        let Some(command) = self.history.next_redo() else {
            return Ok(());
        };
        let (is_small, params) = (is_only_about_params(command), command.plugin_params());
        self.transition(is_small, |player| {
            player.history.redo(&mut player.arrangement)?;
            if let Err(error) = player.check_clips(&player.arrangement.clips) {
                player.history.undo(&mut player.arrangement)?;
                return Err(error);
            }
            Ok(())
        })?;
        self.changed_params.extend(&params);
        self.send_params(&params, false)
    }

    /// Whether there is something to undo and to redo.
    pub fn history(&self) -> (bool, bool) {
        let touch = self.touch.as_ref();
        if self.is_writing() || touch.is_some_and(|touch| touch.before.is_some()) {
            return (true, false);
        }
        (self.history.can_undo(), self.history.can_redo())
    }

    pub fn clear_history(&mut self) {
        if let Some(touch) = &mut self.touch {
            touch.before = None;
        }
        self.history.clear();
        self.finish_edit(false);
    }

    /// Checks that the device can play these clips. An edit can bring back some that were
    /// deleted or copied while another device was in use.
    pub(super) fn check_clips(&self, clips: &[Clip]) -> Result<(), AudioError> {
        if self.backend.is_some() {
            check_sample_rate(clips, self.engine.device_info().sample_rate)?;
        }
        Ok(())
    }

    /// Changes the arrangement through the history, and lets everything else follow. `is_small` is whether
    /// the audio thread needs no snapshot for it. If the change fails, nothing may have happened.
    fn transition(
        &mut self,
        is_small: bool,
        change: impl FnOnce(&mut Self) -> Result<(), AudioError>,
    ) -> Result<(), AudioError> {
        // What was played before still goes to the tracks that got it then.
        if self.take.is_some()
            && let Err(error) = self.update_recording()
        {
            self.problem = Some(error.into());
        }
        let before = Before {
            buses: self.arrangement.buses.clone(),
            sends: all_sends(&self.arrangement.tracks),
            midi: self.midi_tracks(),
        };
        change(self)?;
        self.end_notes_of(&before.midi);
        self.let_fade(before);
        self.finish_edit(is_small);
        Ok(())
    }

    fn midi_tracks(&self) -> Vec<u64> {
        let tracks = self.arrangement.tracks.iter();
        let tracks = tracks.filter(|track| track.takes_midi());
        tracks.map(|track| track.id).collect()
    }

    /// Ends the notes that are being recorded to those of these tracks that do not get MIDI any more.
    fn end_notes_of(&mut self, before: &[u64]) {
        let now = self.midi_tracks();
        let sample_rate = self.engine.device_info().sample_rate;
        let position = self.engine.position();
        let beat = samples_to_beats(position, self.arrangement.bpm, sample_rate);
        if let Some(take) = &mut self.take {
            for track_id in before.iter().filter(|id| !now.contains(id)) {
                take.disarm(*track_id, beat);
            }
        }
    }

    /// Makes a change that is no edit, after which a track may not get any MIDI any more.
    pub(super) fn change_source(
        &mut self,
        change: impl FnOnce(&mut Self),
    ) -> Result<(), AudioError> {
        let result = self.update_recording();
        let before = self.midi_tracks();
        change(self);
        self.end_notes_of(&before);
        result
    }

    /// Lets the buses and sends fade out that are gone after a change.
    fn let_fade(&mut self, before: Before) {
        let arrangement = &self.arrangement;
        let Before { buses, sends, .. } = before;
        for bus in buses {
            if arrangement.bus(bus.id).is_some() {
                continue;
            }
            let bus_id = bus.id;
            let to_bus = sends.iter().filter(|(_, send)| send.bus_id == bus_id);
            let plugins = self.plugins.iter();
            // The others have never been heard.
            let plugins = plugins
                .filter(|(place, _)| place.strip == StripId::Bus(bus_id))
                .filter(|(_, plugin)| plugin.processor.is_none())
                .map(|(place, plugin)| (*place, plugin.instance, plugin.latency));
            self.leaving.add_bus(bus, to_bus.copied(), plugins);
        }
        for (track_id, send) in sends {
            if arrangement.bus(send.bus_id).is_some()
                && let Some(track) = arrangement.track(track_id)
                && track.send(send.bus_id).is_none()
            {
                self.leaving.add_send(track_id, send);
            }
        }
    }

    /// Lets the plugins follow the arrangement after an edit, and sends the result to the audio
    /// thread.
    fn finish_edit(&mut self, is_small: bool) {
        self.park_plugins();
        self.bring_plugins_back();
        self.forget_plugins();
        self.send_instrument_params();
        if is_small {
            self.project.touch();
            self.arrangement_changed = true;
        } else {
            self.changed();
        }
    }

    /// Takes the plugins out that the arrangement does not mention any more, but keeps them.
    fn park_plugins(&mut self) {
        let arrangement = &self.arrangement;
        let is_gone = |place: &PluginPlace, plugin: &mut LoadedPlugin| {
            arrangement.plugin_identity(*place) != Some(plugin.identity)
        };
        for (place, mut plugin) in self.plugins.extract_if(.., is_gone) {
            plugin.slot.close_editor();
            // If the audio thread has an instrument, it fades out. Without its track, there is nothing that
            // it could do so in.
            if let Some(track_id) = place.instrument_of()
                && plugin.processor.is_none()
                && arrangement.track(track_id).is_some()
            {
                self.leaving
                    .add_instrument(track_id, plugin.instance, plugin.latency);
            }
            plugin.parked_as = self.next_parked;
            self.next_parked += 1;
            self.parked.insert(plugin.identity, plugin);
            self.changed_plugins.push(place);
        }
    }

    /// Puts the plugins in that the arrangement mentions again.
    fn bring_plugins_back(&mut self) {
        let places: Vec<PluginPlace> = self.arrangement.plugin_places().collect();
        for place in places {
            let identity = self.arrangement.plugin_identity(place);
            let Some(identity) = identity.filter(|_| !self.plugins.contains_key(&place)) else {
                continue;
            };
            let plugin = match self.parked.remove(&identity) {
                Some(plugin) => Some(plugin),
                None => self.load_again(identity),
            };
            self.changed_plugins.push(place);
            match plugin {
                Some(plugin) => {
                    self.leaving.keep_instrument(plugin.instance);
                    self.plugins.insert(place, plugin);
                }
                // It may have failed since it was parked.
                None => self.clear_place(place),
            }
        }
    }

    /// Loads a plugin again that was shut down in the meantime.
    fn load_again(&mut self, identity: PluginPlace) -> Option<LoadedPlugin> {
        let PutAway { descriptor, state } = self.put_away.remove(&identity)?;
        let about = &descriptor.name;
        let mut warnings = Vec::new();
        let result =
            self.load_with_state(identity, &descriptor, Some(&state), about, &mut warnings);
        let problem = match &result {
            Ok(_) => warnings.into_iter().next(),
            Err(error) => Some(error.to_string()),
        };
        if let Some(reason) = problem {
            let name = about.clone();
            let error = AudioError::PluginNotRestored { name, reason };
            self.problem = Some(RustyStudioError::Audio(error));
        }
        result.ok()
    }

    /// Shuts the plugins down that cannot come back any more.
    pub(super) fn forget_plugins(&mut self) {
        if self.parked.is_empty() && self.put_away.is_empty() {
            return;
        }
        let known = self.history.plugins();
        self.put_away.retain(|identity, _| known.contains(identity));
        let forgotten = self
            .parked
            .extract_if(.., |identity, _| !known.contains(identity));
        let forgotten: Vec<LoadedPlugin> = forgotten.map(|(_, plugin)| plugin).collect();
        for plugin in forgotten {
            self.close_plugin(plugin);
        }
    }

    /// Saves the states of parked plugins and shuts them down, if there are too many of them. To be called
    /// regularly, because the audio thread has to give them back first.
    pub(super) fn put_plugins_away(&mut self) {
        while self.parked.len() > MAX_PARKED {
            let here = self.parked.iter().filter(|(_, p)| p.processor.is_some());
            let oldest = here.min_by_key(|(_, plugin)| plugin.parked_as);
            let Some(identity) = oldest.map(|(identity, _)| *identity) else {
                return;
            };
            if let Some(mut plugin) = self.parked.remove(&identity) {
                let state = SavedPluginState::new(identity, &plugin.slot.save_state(true));
                let descriptor = plugin.slot.descriptor().clone();
                let params = plugin.slot.params();
                let state = state.with_param_ids(&params, &[]);
                self.put_away
                    .insert(identity, PutAway { descriptor, state });
                self.close_plugin(plugin);
            }
        }
    }

    /// Forgets that there was a plugin, together with the automation of its parameters, because it cannot
    /// be brought back.
    pub(super) fn clear_place(&mut self, place: PluginPlace) {
        let identity = self.arrangement.plugin_identity(place);
        match place.instrument_of() {
            Some(track_id) => {
                self.arrangement.set_instrument(track_id, None);
            }
            None => {
                self.arrangement.remove_effect(place);
            }
        }
        // Instruments of the same track that are no plugins may still come back with theirs.
        let is_of_plugin = |target: AutomationTarget| match place.instrument_of() {
            Some(instrument) => target
                .instrument_plugin_param()
                .is_some_and(|(track_id, _)| track_id == instrument),
            None => target.is_param_of(place),
        };
        self.arrangement.remove_automation(is_of_plugin);
        self.history.forget_automation(is_of_plugin);
        if let Some(identity) = identity {
            self.history.forget_plugin(identity);
        }
    }

    /// Sends new values to plugins. Those that are gone do not matter. `glides` is whether the user holds the
    /// control, so that the next value is not far away in time. Then there should be no step to hear.
    fn send_params(
        &mut self,
        params: &[(PluginPlace, u32, f64)],
        glides: bool,
    ) -> Result<(), AudioError> {
        let mut result = Ok(());
        for (identity, param_id, value) in params {
            if let Some(place) = self.arrangement.place_of(*identity)
                && let Some(plugin) = self.plugins.get_mut(&place)
            {
                let before = plugin.slot.param_value(*param_id);
                let sent = match glides {
                    true => plugin.slot.glide_param(*param_id, *value),
                    false => plugin.slot.set_param(*param_id, *value),
                };
                if sent.is_ok() {
                    plugin.sent.insert(*param_id, (before, *value));
                    if let Some(target) = self.param_target(place, *param_id)
                        && let Some(manual) = self.manual_params.get_mut(&target)
                    {
                        *manual = *value;
                    }
                }
                result = result.and(sent.map_err(AudioError::from));
            }
        }
        result
    }

    /// What automation calls a parameter of a plugin.
    pub(super) fn param_target(
        &mut self,
        place: PluginPlace,
        param_id: u32,
    ) -> Option<AutomationTarget> {
        let Some(track_id) = place.instrument_of() else {
            return Some(AutomationTarget::param(place, param_id));
        };
        let mut ids = self.param_ids(place)?.iter();
        let param_id = plugin_param_id(ids.position(|id| *id == param_id)?)?;
        Some(AutomationTarget::InstrumentParam { track_id, param_id })
    }

    /// The plugin and the ID of its parameter that automation is about, if it is about one.
    pub(super) fn automated_param(
        &mut self,
        target: AutomationTarget,
    ) -> Option<(PluginPlace, u32)> {
        if let Some((track_id, index)) = target.instrument_plugin_param() {
            let place = StripId::Instrument(track_id).into();
            let id = self.param_ids(place)?.get(index).copied();
            return Some((place, id?));
        }
        target.plugin_param()
    }

    /// The IDs of all parameters of a plugin in its own order.
    fn param_ids(&mut self, place: PluginPlace) -> Option<&[u32]> {
        let LoadedPlugin {
            slot, param_ids, ..
        } = self.plugins.get_mut(&place)?;
        Some(param_ids.get_or_insert_with(|| {
            let params = slot.params().into_iter();
            params.map(|param| param.id).collect()
        }))
    }

    /// Takes note of what the user has set for parameters that are about to follow automation. To be called
    /// before the audio thread gets to know about that.
    pub(super) fn remember_manual_params(&mut self) {
        let lanes = self.arrangement.automation.iter();
        let active: BTreeSet<AutomationTarget> = lanes
            .filter(|lane| lane.is_active())
            .map(|lane| lane.target)
            .collect();
        self.manual_params
            .retain(|target, _| active.contains(target));
        for target in active {
            if !self.manual_params.contains_key(&target)
                && let Some((place, param_id)) = self.automated_param(target)
                && let Some(value) = self.param_value(place, param_id)
            {
                self.manual_params.insert(target, value);
            }
        }
    }

    /// The value of a parameter that the user has set. A plugin may take a moment to get to know it, and does
    /// not know it at all while the parameter follows automation.
    pub(super) fn param_value(&mut self, place: PluginPlace, param_id: u32) -> Option<f64> {
        let target = self.param_target(place, param_id)?;
        if let Some(manual) = self.manual_params.get(&target) {
            return Some(*manual);
        }
        let plugin = self.plugins.get_mut(&place)?;
        let now = plugin.slot.param_value(param_id);
        match plugin.sent.get(&param_id) {
            Some((before, sent)) if *before == now => Some(*sent),
            _ => {
                plugin.sent.remove(&param_id);
                now
            }
        }
    }

    /// Changes a parameter of a plugin. Does nothing if that has been unloaded in the meantime.
    pub fn set_plugin_param(
        &mut self,
        place: impl Into<PluginPlace>,
        param_id: u32,
        value: f64,
    ) -> Result<(), AudioError> {
        let place = place.into();
        let Some(plugin) = self.arrangement.plugin_identity(place) else {
            return Ok(());
        };
        let from = self.param_value(place, param_id);
        self.change(&EditCommand::from(MixerEdit::SetPluginParam {
            plugin,
            param_id,
            from: from.ok_or(PluginError::UnknownParameter(param_id))?,
            to: value,
        }))
    }

    /// The parameters of plugins that undoing and repeating has changed since the last call, with their new
    /// values. Some plugins do not know them yet.
    pub fn take_changed_params(&mut self) -> Vec<(PluginPlace, u32, f64)> {
        let changed = std::mem::take(&mut self.changed_params).into_iter();
        let places = changed.filter_map(|(identity, param_id, value)| {
            let place = self.arrangement.place_of(identity)?;
            Some((place, param_id, value))
        });
        places.collect()
    }

    pub fn add_track(&mut self) -> Result<(), AudioError> {
        let track = self.arrangement.new_track(self.next_track_id);
        self.next_track_id += 1;
        self.edit(&EditCommand::InsertTrack {
            index: self.arrangement.tracks.len(),
            track: Box::new(track),
            clips: Vec::new(),
            automation: Vec::new(),
        })
    }

    /// Adds a bus at the end and returns its ID. Without a name, it gets a number.
    pub fn add_bus(&mut self, name: &str) -> Result<u64, AudioError> {
        let id = self.next_bus_id;
        let mut bus = Bus::new(id, self.arrangement.new_bus_name());
        bus.set_name(name);
        self.edit(&EditCommand::from(MixerEdit::InsertBus {
            index: self.arrangement.buses.len(),
            bus: Box::new(bus),
            sends: Vec::new(),
            automation: Vec::new(),
        }))?;
        self.next_bus_id += 1;
        Ok(id)
    }

    /// Lets a track send to a bus, at 0 dB.
    pub fn add_send(&mut self, track_id: u64, bus_id: u64) -> Result<(), AudioError> {
        self.edit(&EditCommand::from(MixerEdit::AddSend { track_id, bus_id }))
    }

    /// Changes what arming a track means. If it is armed for audio then, the input can be heard.
    pub fn set_input_source(
        &mut self,
        track_id: u64,
        source: InputSource,
    ) -> Result<(), AudioError> {
        let track = self.arrangement.track(track_id);
        if track.is_none_or(|track| track.input_source == source) {
            return Ok(());
        }
        self.change(&EditCommand::from(MixerEdit::SetTrackInputSource {
            track_id,
            source,
            monitor: true,
        }))
    }

    /// Gives a track another instrument, or takes it away. It may also change the source of the track,
    /// see [`Arrangement::set_instrument`](rustystudio_core::arrangement::Arrangement::set_instrument).
    pub fn set_instrument(
        &mut self,
        track_id: u64,
        instrument: Option<InstrumentKind>,
    ) -> Result<(), AudioError> {
        let track = self.arrangement.track(track_id);
        if track.is_none_or(|track| track.instrument == instrument) {
            return Ok(());
        }
        self.change(&EditCommand::from(MixerEdit::SetInstrument {
            track_id,
            instrument,
        }))
    }

    /// Changes a parameter of the instrument of a track, if it has one with such a parameter.
    ///
    /// The audio thread does not get a new snapshot for this. All that it gets is the new value,
    /// through the queue of the instrument.
    pub fn set_instrument_param(
        &mut self,
        track_id: u64,
        param_id: u32,
        value: f64,
    ) -> Result<(), AudioError> {
        self.change(&EditCommand::from(MixerEdit::SetInstrumentParam {
            track_id,
            param_id,
            value,
        }))
    }

    /// Loads a WAV file into the sampler of a track, unless that has another instrument by now. If
    /// the file cannot be read, the sampler keeps the one that it has.
    ///
    /// The sampler ends all notes, and plays the next ones with the new sample. The audio thread gets
    /// a new instrument for that, see [`send_snapshot`](Self::send_snapshot).
    pub fn load_sample(&mut self, track_id: u64, path: &Path) -> Result<(), AudioError> {
        let has_sampler = |track: &Track| track.instrument == Some(InstrumentKind::Sampler);
        if !self.arrangement.track(track_id).is_some_and(has_sampler) {
            return Ok(());
        }
        // The project may be opened from another folder.
        let path = std::path::absolute(path).unwrap_or(path.to_owned());
        let audio = Some(Arc::new(load_sample(&path)?));
        self.change(&EditCommand::from(MixerEdit::SetSample {
            track_id,
            sample: Some(Sample { path, audio }),
        }))
    }

    /// Loads a plugin and returns where it is now. An effect comes after those that the track or bus has
    /// already. An instrument takes the place of the current one, which is kept if this fails. The
    /// automation of its parameters stays if it is the same plugin.
    pub fn load_plugin(
        &mut self,
        strip: StripId,
        descriptor: &PluginDescriptor,
    ) -> Result<PluginPlace, AudioError> {
        if self.backend.is_none() {
            return Err(AudioError::DeviceNotFound);
        }
        match (strip, self.arrangement.strip_name(strip)) {
            (StripId::Track(_) | StripId::Instrument(_), None) => {
                return Err(AudioError::TrackNotFound);
            }
            (StripId::Instrument(_), Some(_)) => {}
            // Before it is loaded, which may take a while.
            _ => self.arrangement.check_new_effect(strip)?,
        }
        let sample_rate = self.engine.device_info().sample_rate;
        let (slot, processor) = (self.load_plugin)(descriptor, sample_rate, MAX_BLOCK_FRAMES)?;
        let is_instrument = slot.descriptor().is_instrument;
        if is_instrument != matches!(strip, StripId::Instrument(_)) {
            slot.close(processor);
            return Err(PluginError::WrongKind { is_instrument }.into());
        }
        match strip {
            StripId::Instrument(track_id) => self.install_instrument(track_id, slot, processor),
            _ => self.install_effect(strip, slot, processor),
        }
    }

    /// Loads a plugin as the instrument of a track, which keeps what it has if this fails. The same
    /// rules apply as for [`set_instrument`](Self::set_instrument).
    pub fn set_instrument_plugin(
        &mut self,
        track_id: u64,
        descriptor: &PluginDescriptor,
    ) -> Result<(), AudioError> {
        self.load_plugin(StripId::Instrument(track_id), descriptor)
            .map(|_| ())
    }

    pub(in crate::audio) fn install_effect(
        &mut self,
        strip: StripId,
        slot: PluginSlot,
        processor: Box<PluginProcessor>,
    ) -> Result<PluginPlace, AudioError> {
        let place = PluginPlace::new(strip, self.new_slot(strip));
        let effect = Effect {
            slot: place.slot,
            plugin: slot.descriptor().clone(),
            bypass: false,
        };
        let insert = MixerEdit::InsertEffect {
            strip,
            index: self.arrangement.effects(strip).len(),
            effect: Box::new(effect),
            automation: Vec::new(),
        };
        self.install(place, slot, processor, &insert.into())?;
        Ok(place)
    }

    fn install_instrument(
        &mut self,
        track_id: u64,
        slot: PluginSlot,
        processor: Box<PluginProcessor>,
    ) -> Result<PluginPlace, AudioError> {
        let place = StripId::Instrument(track_id).into();
        let new = slot.descriptor().clone();
        let old = self.arrangement.plugin_at(place);
        let is_same = old.is_some_and(|old| (old.format, &old.id) == (new.format, &new.id));
        let mut changed = self.arrangement.clone();
        if is_same {
            changed.update_plugin(place, new);
        } else {
            changed.set_instrument_plugin(track_id, new);
        }
        let Some(mut instrument) = TrackInstrument::of(&changed, track_id) else {
            slot.close(processor);
            return Err(AudioError::TrackNotFound);
        };
        instrument.slot = self.new_slot(place.strip);
        let identity = PluginPlace::new(place.strip, instrument.slot);
        let put = MixerEdit::PutInstrument {
            track_id,
            instrument: Box::new(instrument),
        };
        self.install(identity, slot, processor, &put.into())?;
        Ok(place)
    }

    /// Makes an edit that brings a new plugin, or closes the plugin if that fails.
    fn install(
        &mut self,
        identity: PluginPlace,
        slot: PluginSlot,
        processor: Box<PluginProcessor>,
        command: &EditCommand,
    ) -> Result<(), AudioError> {
        let plugin = LoadedPlugin::new(identity, self.next_instance, slot, processor);
        self.next_instance += 1;
        // As if it came back.
        self.parked.insert(identity, plugin);
        let result = self.edit(command);
        if let Some(plugin) = self.parked.remove(&identity) {
            self.close_plugin(plugin);
        }
        result
    }

    /// A slot that no plugin of a track or bus has had before, or no instrument of a track.
    fn new_slot(&mut self, strip: StripId) -> u32 {
        let (arrangement, history) = (&self.arrangement, &self.history);
        let next = self.next_slots.entry(strip).or_insert_with(|| {
            let places = arrangement.plugin_places();
            let known = places.filter_map(|place| arrangement.plugin_identity(place));
            // Some may have been unloaded since the project was opened.
            let known = known.chain(history.plugins());
            let on_strip = known.filter(|known| known.strip == strip);
            on_strip.map(|known| known.slot + 1).max().unwrap_or(0)
        });
        *next += 1;
        *next - 1
    }

    /// Takes a plugin out of the signal path, together with the automation of its parameters. The other
    /// effects stay as they are.
    pub fn unload_plugin(&mut self, place: impl Into<PluginPlace>) -> Result<(), AudioError> {
        let place = place.into();
        match place.instrument_of() {
            Some(track_id) => self.set_instrument(track_id, None),
            None => self.change(&EditCommand::from(MixerEdit::RemoveEffect { place })),
        }
    }
}

/// Adds another movement to what a command undoes. Only the values of plugins are not in the arrangement, so
/// the command has to know what the last one is.
pub(super) fn goes_on(before: &mut EditCommand, movement: &EditCommand) {
    if let (
        EditCommand::Mixer(MixerEdit::SetPluginParam { from, .. }),
        EditCommand::Mixer(MixerEdit::SetPluginParam { to, .. }),
    ) = (before, movement)
    {
        *from = *to;
    }
}

/// Whether the audio thread gets everything about a command through the queues of instruments and
/// plugins.
fn is_only_about_params(command: &EditCommand) -> bool {
    match command {
        EditCommand::Mixer(
            MixerEdit::SetInstrumentParam { .. } | MixerEdit::SetPluginParam { .. },
        ) => true,
        EditCommand::Batch { commands } => commands.iter().all(is_only_about_params),
        _ => false,
    }
}

fn all_sends(tracks: &[Track]) -> Vec<(u64, Send)> {
    let sends = tracks.iter().flat_map(|track| {
        let sends = track.sends.iter();
        sends.map(|send| (track.id, *send))
    });
    sends.collect()
}
