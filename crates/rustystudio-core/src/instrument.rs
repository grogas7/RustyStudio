//! Instruments, which turn the notes of a track into sound.
//!
//! There are two that are a part of the program, the [RustyStudio Synth](synth) and the
//! [Sampler](sampler), and [plugins](crate::plugin).
//!
//! An [`InstrumentProcessor`] takes the same way as the processor of a plugin, see the
//! [`mixer`](crate::mixer): the control thread creates it and puts it into a snapshot, it moves
//! along from one snapshot to the next, and it comes back to the control thread to be dropped.
//!
//! # Parameters
//!
//! The values that the user has set are in the [`Track`](crate::arrangement::Track), as
//! [`SynthParams`] or [`SamplerSettings`]. Like its gain and pan, they are saved with the project, and changing them
//! is an edit. The audio thread gets them in the same way as those of plugins:
//!
//! - The processor is created with all values. After that, the control thread sends every change
//!   through the lock-free queue of the [`InstrumentControl`]. No snapshot is involved, so a
//!   change of a parameter has no way to interrupt a note.
//! - Automation is evaluated on the audio thread. While it has a parameter, the same
//!   [`ParamTable`] as for plugins remembers what the user has set, and returns to that
//!   afterwards.
//!
//! Both end up as the value to reach with the end of the next block. The instruments get there
//! on a straight line, so there are no steps to hear. Automation has further values in between, so that
//! its curve does not get lost in a long block, see [`InstrumentProcessor::bend`].
//!
//! Plugins have a queue and a table of their own for the same purpose, and the control thread changes
//! their parameters like those of effects. What they get from here is the notes and the automation.
//!
//! # The IDs of parameters
//!
//! Automation refers to a parameter of an instrument by a number, whatever the instrument is:
//!
//! | From | To | |
//! |---|---|---|
//! | 0 | 99 | the RustyStudio Synth |
//! | 100 | 199 | the Sampler |
//! | [`PLUGIN_PARAMS`] | `u32::MAX` | a plugin: that number, plus the place of the parameter in the plugin's own order |
//!
//! The IDs that a plugin has given to its parameters can be anything, so they would get in the way of
//! the others. As the order may change with another version of the plugin, project files have the
//! plugin's own IDs in addition, see [`SavedPluginState::param_ids`](crate::project::SavedPluginState::param_ids).
//!
//! # In project files
//!
//! A track has an [`InstrumentKind`], which is just a name, and a field for the settings of each kind.
//! Those that are the defaults are left out. So a further kind takes another name and another field,
//! and nothing about older files changes. For a plugin, that field says which one it is, like
//! [`Track::plugin`](crate::arrangement::Track::plugin) does for effects. Its state is where those of
//! all plugins are.

mod ramp;
pub mod sampler;
pub mod synth;

use serde_derive::{Deserialize, Serialize};

use crate::midi::{MidiEvent, MidiEventKind};
use crate::plugin::params::ParamTable;
use crate::plugin::{MAX_PARAM_EVENTS, ParamInfo, PluginProcessor};

use sampler::Sampler;
pub use sampler::{Sample, SampleAudio, SamplerSettings};
use synth::Synth;
pub use synth::{SynthParams, Waveform};

/// Far more changes than a user can make between two blocks.
const PARAM_QUEUE_CAPACITY: usize = 1024;

/// Where the IDs for the parameters of plugins begin, see the [module](self).
pub const PLUGIN_PARAMS: u32 = 1 << 31;

/// The ID for automation of a plugin's parameter, given its place in the plugin's own order.
pub fn plugin_param_id(place: usize) -> Option<u32> {
    let place = u32::try_from(place).ok()?;
    PLUGIN_PARAMS.checked_add(place)
}

/// The other way round. `None` if the parameter is not one of a plugin.
pub fn plugin_param_place(param_id: u32) -> Option<usize> {
    Some(param_id.checked_sub(PLUGIN_PARAMS)? as usize)
}

/// What kind of instrument a track has. See the [module](self) for how this gets into project files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstrumentKind {
    /// Has had another name in project files from the beginning.
    #[serde(rename = "TestSynth")]
    Synth,
    Sampler,
    /// Which one is in [`Track::instrument_plugin`](crate::arrangement::Track::instrument_plugin).
    Plugin,
}

impl InstrumentKind {
    /// Those that are a part of the program.
    pub const BUILT_IN: [Self; 2] = [Self::Synth, Self::Sampler];

    pub fn name(self) -> &'static str {
        match self {
            Self::Synth => "RustyStudio Synth",
            Self::Sampler => "Sampler",
            Self::Plugin => "Plugin",
        }
    }

    /// For places without much room.
    pub fn short_name(self) -> &'static str {
        match self {
            Self::Synth => "Synth",
            Self::Sampler => "Sampler",
            Self::Plugin => "Plugin",
        }
    }

    /// The parameters that the user can change, in the order to show them. For plugins, only the plugin
    /// knows them.
    pub fn params(self) -> &'static [InstrumentParamInfo] {
        match self {
            Self::Synth => &SynthParams::INFO,
            Self::Sampler => &SamplerSettings::INFO,
            Self::Plugin => &[],
        }
    }

    /// The kind, of those in the program, that has a parameter with this ID, and what is known about it. Every ID belongs to
    /// a single kind, so that automation needs nothing else to know its limits.
    ///
    /// The audio thread uses this: it does not allocate, lock or panic.
    pub fn of_param(param_id: u32) -> Option<(Self, &'static InstrumentParamInfo)> {
        Self::BUILT_IN.into_iter().find_map(|kind| {
            let info = kind.params().iter().find(|info| info.id == param_id)?;
            Some((kind, info))
        })
    }
}

/// Everything about an instrument of the program that the user can change.
#[derive(Debug, Clone, PartialEq)]
pub enum InstrumentSettings {
    Synth(SynthParams),
    Sampler(SamplerSettings),
}

impl From<SynthParams> for InstrumentSettings {
    fn from(params: SynthParams) -> Self {
        Self::Synth(params)
    }
}

impl From<SamplerSettings> for InstrumentSettings {
    fn from(settings: SamplerSettings) -> Self {
        Self::Sampler(settings)
    }
}

impl InstrumentSettings {
    pub fn kind(&self) -> InstrumentKind {
        match self {
            Self::Synth(_) => InstrumentKind::Synth,
            Self::Sampler(_) => InstrumentKind::Sampler,
        }
    }

    /// `None` if there is no such parameter.
    pub fn get(&self, param_id: u32) -> Option<f64> {
        match self {
            Self::Synth(params) => params.get(param_id),
            Self::Sampler(settings) => settings.get(param_id),
        }
    }

    /// Sets a parameter to the nearest valid value. Returns `false` and changes nothing if there
    /// is no such parameter, or if this is not a number.
    pub fn set(&mut self, param_id: u32, value: f64) -> bool {
        match self {
            Self::Synth(params) => params.set(param_id, value),
            Self::Sampler(settings) => settings.set(param_id, value),
        }
    }

    /// Whether an instrument with the one settings can get along with the others if it is sent the
    /// values of the parameters. Otherwise it takes a new instrument: one of another kind, or with
    /// another sample.
    pub fn is_same_sound(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Synth(_), Self::Synth(_)) => true,
            (Self::Sampler(one), Self::Sampler(other)) => {
                let [one, other] = [one, other].map(|settings| settings.sample.as_ref());
                sampler::is_same_audio(
                    one.and_then(|sample| sample.audio.as_ref()),
                    other.and_then(|sample| sample.audio.as_ref()),
                )
            }
            _ => false,
        }
    }
}

/// A parameter of an instrument.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InstrumentParamInfo {
    /// Stays the same in all versions of the program, because the automation in projects refers
    /// to it.
    pub id: u32,
    pub name: &'static str,
    pub min: f64,
    pub max: f64,
    /// Stays the same as well, because projects only contain other values.
    pub default: f64,
    /// Such as `Hz`, or empty.
    pub unit: &'static str,
    /// The names of the values, if there are only a few. These are 0, 1 and so on then.
    pub choices: &'static [&'static str],
    /// Whether only whole numbers are valid. Always the case with `choices`.
    pub stepped: bool,
    /// Whether equal ratios are equally far apart, as with frequencies, instead of equal
    /// differences. This is for sliders, and for what is between two points of automation.
    pub logarithmic: bool,
}

impl InstrumentParamInfo {
    /// The nearest valid value.
    pub fn limited(&self, value: f64) -> f64 {
        let value = value.max(self.min).min(self.max);
        if self.stepped { value.round() } else { value }
    }
}

/// A new value for a parameter, on its way to the audio thread.
#[derive(Debug, Clone, Copy)]
struct ParamChange {
    param_id: u32,
    value: f64,
}

/// The half of an instrument that is on the control thread. There is nothing to it but the queue.
pub struct InstrumentControl {
    changes: rtrb::Producer<ParamChange>,
    /// What the processor knows, or will know once it has emptied the queue.
    sent: InstrumentSettings,
}

impl InstrumentControl {
    /// Sends all values that the processor does not know yet. What does not fit into the queue
    /// follows with the next call, so this has to be called regularly. Nothing but the parameters is
    /// sent, see [`is_same_sound`](InstrumentSettings::is_same_sound).
    pub fn send(&mut self, settings: &InstrumentSettings) {
        for InstrumentParamInfo { id, .. } in self.sent.kind().params() {
            let id = *id;
            let (Some(value), Some(sent)) = (settings.get(id), self.sent.get(id)) else {
                continue;
            };
            let change = ParamChange {
                param_id: id,
                value,
            };
            if value != sent && self.changes.push(change).is_ok() {
                self.sent.set(id, value);
            }
        }
    }
}

/// The half of an instrument that is on the audio thread. None of its methods but
/// [`new`](Self::new) allocate, lock, perform I/O or panic.
pub struct InstrumentProcessor {
    sound: Sound,
    changes: rtrb::Consumer<ParamChange>,
    params: ParamTable<()>,
    /// The curves of automation within the next block, in the order of their beginning. Never grows beyond its
    /// capacity.
    bends: Vec<Bend>,
    /// The first of these that has not begun.
    next_bend: usize,
    /// How much of the block has been rendered.
    done: usize,
}

/// A part of a curve, see [`InstrumentProcessor::bend`].
#[derive(Debug, Clone, Copy)]
struct Bend {
    from: usize,
    frames: usize,
    param_id: u32,
    value: f64,
}

/// What makes the sound of a processor.
enum Sound {
    Synth(Synth),
    Sampler(Sampler),
    Plugin(Box<PluginProcessor>),
}

impl InstrumentProcessor {
    /// Creates both halves of an instrument.
    pub fn new(settings: &InstrumentSettings, sample_rate: u32) -> (InstrumentControl, Box<Self>) {
        let (sender, changes) = rtrb::RingBuffer::new(PARAM_QUEUE_CAPACITY);
        let infos = settings.kind().params().iter().map(|info| {
            let info = ParamInfo {
                id: info.id,
                name: info.name.into(),
                min: info.min,
                max: info.max,
                default: info.default,
                current: settings.get(info.id).unwrap_or(info.default),
                stepped: info.stepped,
            };
            (info, ())
        });
        let processor = Self {
            sound: match settings {
                InstrumentSettings::Synth(params) => Sound::Synth(Synth::new(params, sample_rate)),
                InstrumentSettings::Sampler(settings) => {
                    Sound::Sampler(Sampler::new(settings, sample_rate))
                }
            },
            changes,
            params: ParamTable::new(infos),
            bends: Vec::with_capacity(MAX_PARAM_EVENTS),
            next_bend: 0,
            done: 0,
        };
        let control = InstrumentControl {
            changes: sender,
            sent: settings.clone(),
        };
        (control, Box::new(processor))
    }

    /// Puts a plugin into the place of an instrument. It lets go of everything that it was playing
    /// before.
    pub fn for_plugin(mut plugin: Box<PluginProcessor>) -> Box<Self> {
        plugin.all_notes_off();
        Box::new(Self {
            sound: Sound::Plugin(plugin),
            // Plugins have their own.
            changes: rtrb::RingBuffer::new(0).1,
            params: ParamTable::new([]),
            bends: Vec::new(),
            next_bend: 0,
            done: 0,
        })
    }

    /// Takes the plugin out again, or returns the instrument if it is none.
    pub fn into_plugin(self: Box<Self>) -> Result<Box<PluginProcessor>, Box<Self>> {
        match *self {
            Self {
                sound: Sound::Plugin(plugin),
                ..
            } => Ok(plugin),
            other => Err(Box::new(other)),
        }
    }

    pub fn plugin(&self) -> Option<&PluginProcessor> {
        match &self.sound {
            Sound::Plugin(plugin) => Some(plugin),
            _ => None,
        }
    }

    pub fn plugin_mut(&mut self) -> Option<&mut PluginProcessor> {
        match &mut self.sound {
            Sound::Plugin(plugin) => Some(plugin),
            _ => None,
        }
    }

    /// By how many samples the sound comes later than the notes. Only plugins do that.
    pub fn latency_samples(&self) -> u32 {
        self.plugin().map_or(0, PluginProcessor::latency_samples)
    }

    /// Lets a parameter follow automation in the next block, and reach `value` at its end. To be
    /// called again before every block: in the first one without it, the parameter returns to what
    /// the user has set.
    ///
    /// Normally it goes on from where it is. If the block does not continue the previous one, it
    /// begins at `start` instead. For plugins, there is [`automate_plugin`](Self::automate_plugin).
    pub fn automate(&mut self, param_id: u32, value: f64, start: Option<f64>) {
        self.params.automate(param_id, 0, value);
        if let Some(start) = start {
            match &mut self.sound {
                Sound::Synth(synth) => synth.jump(param_id, start),
                Sound::Sampler(sampler) => sampler.jump(param_id, start),
                Sound::Plugin(_) => {}
            }
        }
    }

    /// Lets a parameter that follows automation reach a value within the next block: it goes there on a straight
    /// line from the frame `from` on, and arrives after `frames`. To be called in the order of these, after
    /// [`automate`](Self::automate). Only for parameters that change gradually.
    pub fn bend(&mut self, param_id: u32, from: usize, frames: usize, value: f64) {
        if self.bends.len() < self.bends.capacity() {
            self.bends.push(Bend {
                from,
                frames,
                param_id,
                value,
            });
        }
    }

    /// Gives a parameter of a plugin a value from the frame `offset` of the next block on, or lets it return to
    /// what the user has set. See [`PluginProcessor::automate`].
    pub fn automate_plugin(&mut self, param_id: u32, offset: usize, value: Option<f64>) {
        if let Sound::Plugin(plugin) = &mut self.sound
            && let Some(place) = plugin_param_place(param_id)
            && let Some(param_id) = plugin.param_at(place)
        {
            plugin.automate(param_id, offset, value);
        }
    }

    /// Picks up all changes of parameters for the next block, which is made of the next `frames`.
    pub fn begin_block(&mut self, frames: usize) {
        // No more than there were at the beginning, in case the control thread is very busy.
        for _ in 0..PARAM_QUEUE_CAPACITY {
            let Ok(ParamChange { param_id, value }) = self.changes.pop() else {
                break;
            };
            self.params.set_manual(param_id, (), value, None);
        }
        self.params.finish();
        self.params.clear();
        (self.next_bend, self.done) = (0, 0);
        match &mut self.sound {
            Sound::Synth(synth) => {
                for (param_id, value) in self.params.values() {
                    synth.set_target(param_id, value);
                }
                synth.begin_ramps(frames);
            }
            Sound::Sampler(sampler) => {
                for (param_id, value) in self.params.values() {
                    sampler.set_target(param_id, value);
                }
                sampler.begin_ramps(frames);
            }
            Sound::Plugin(_) => {}
        }
    }

    pub fn note_on(&mut self, pitch: u8, velocity: u8) {
        match &mut self.sound {
            Sound::Synth(synth) => synth.note_on(pitch, velocity),
            Sound::Sampler(sampler) => sampler.note_on(pitch, velocity),
            Sound::Plugin(plugin) => plugin.note_on(pitch, velocity),
        }
    }

    pub fn note_off(&mut self, pitch: u8) {
        match &mut self.sound {
            Sound::Synth(synth) => synth.note_off(pitch),
            Sound::Sampler(sampler) => sampler.note_off(pitch),
            Sound::Plugin(plugin) => plugin.note_off(pitch),
        }
    }

    /// Lets go of all notes, which then fade out as usual.
    pub fn all_notes_off(&mut self) {
        match &mut self.sound {
            Sound::Synth(synth) => synth.all_notes_off(),
            Sound::Sampler(sampler) => sampler.all_notes_off(),
            Sound::Plugin(plugin) => plugin.all_notes_off(),
        }
    }

    /// Falls silent at once, or lets go of all notes if it is a plugin. Only for when nobody can hear it.
    pub fn reset(&mut self) {
        match &mut self.sound {
            Sound::Synth(synth) => synth.reset(),
            Sound::Sampler(sampler) => sampler.reset(),
            Sound::Plugin(plugin) => plugin.all_notes_off(),
        }
    }

    /// Whether nothing sounds. Nobody knows that about a plugin.
    #[cfg(test)]
    pub(crate) fn is_silent(&self) -> bool {
        match &self.sound {
            Sound::Synth(synth) => synth.active_voices() == 0,
            Sound::Sampler(sampler) => sampler.is_silent(),
            Sound::Plugin(_) => false,
        }
    }

    /// Plays an event from a MIDI device.
    pub fn handle(&mut self, event: MidiEvent) {
        match event.kind {
            MidiEventKind::NoteOn { velocity } => self.note_on(event.pitch, velocity),
            MidiEventKind::NoteOff => self.note_off(event.pitch),
            MidiEventKind::Other => {}
        }
    }

    /// Adds the next frames to `block`, each of which has a left and a right side. They belong to
    /// the block that [`begin_block`](Self::begin_block) was called for, which can be rendered in
    /// several parts. A plugin only takes note of how much time has passed, and plays all of it in
    /// [`finish_block`](Self::finish_block).
    pub fn process(&mut self, mut block: &mut [[f32; 2]]) {
        if let Sound::Plugin(plugin) = &mut self.sound {
            return plugin.advance(block.len());
        }
        while !block.is_empty() {
            let frames = self.begin_bends().min(block.len());
            // Always succeeds, as this is no more than what is left.
            let Some((now, rest)) = std::mem::take(&mut block).split_at_mut_checked(frames) else {
                return;
            };
            match &mut self.sound {
                Sound::Synth(synth) => synth.process(now),
                Sound::Sampler(sampler) => sampler.process(now),
                Sound::Plugin(_) => {}
            }
            self.done += frames;
            block = rest;
        }
    }

    /// Begins with the parts of curves that are due, and returns the number of frames until the next one.
    fn begin_bends(&mut self) -> usize {
        while let Some(Bend {
            from,
            frames,
            param_id,
            value,
        }) = self.bends.get(self.next_bend).copied()
        {
            if let Some(rest @ 1..) = from.checked_sub(self.done) {
                return rest;
            }
            self.next_bend += 1;
            match &mut self.sound {
                Sound::Synth(synth) => synth.bend(param_id, value, frames),
                Sound::Sampler(sampler) => sampler.bend(param_id, value, frames),
                Sound::Plugin(_) => {}
            }
        }
        usize::MAX
    }

    /// To be called after all parts, with the whole block in interleaved stereo. Plugins write their
    /// sound to it.
    pub fn finish_block(&mut self, block: &mut [f32]) {
        self.bends.clear();
        if let Sound::Plugin(plugin) = &mut self.sound {
            plugin.play(block);
        }
    }

    #[cfg(test)]
    pub(crate) fn synth(&self) -> &Synth {
        match &self.sound {
            Sound::Synth(synth) => synth,
            _ => panic!("not a synthesizer"),
        }
    }
}

#[cfg(test)]
mod tests;
