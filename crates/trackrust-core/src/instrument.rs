//! Instruments, which turn the notes of a track into sound.
//!
//! There are two: the [TrackRust Synth](synth) and the [Sampler](sampler). Instruments that are
//! plugins are planned for the second part of milestone M7b.
//!
//! An [`InstrumentProcessor`] takes the same way as the processor of a plugin, see the
//! [`mixer`](crate::mixer): the control thread creates it and puts it into a snapshot, it moves
//! along from one snapshot to the next, and it comes back to the control thread to be dropped.
//!
//! # Parameters
//!
//! The values that the user has set are in the [`Track`](crate::arrangement::Track), as
//! [`SynthParams`] or [`SamplerSettings`]. Like its gain and pan, they are saved with the project, and changing them
//! cannot be undone. The audio thread gets them in the same way as those of plugins:
//!
//! - The processor is created with all values. After that, the control thread sends every change
//!   through the lock-free queue of the [`InstrumentControl`]. No snapshot is involved, so a
//!   change of a parameter has no way to interrupt a note.
//! - Automation is evaluated on the audio thread. While it has a parameter, the same
//!   [`ParamTable`] as for plugins remembers what the user has set, and returns to that
//!   afterwards.
//!
//! Both end up as the value to reach with the end of the next block. The instruments get there
//! on a straight line, so there are no steps to hear.
//!
//! # In project files
//!
//! A track has an [`InstrumentKind`], which is just a name, and a field for the settings of each kind.
//! Those that are the defaults are left out. So a further kind takes another name and another field,
//! and nothing about older files changes. For a plugin, that field would say which one it is, like
//! [`Track::plugin`](crate::arrangement::Track::plugin) does for effects.

mod ramp;
pub mod sampler;
pub mod synth;

use serde_derive::{Deserialize, Serialize};

use crate::midi::{MidiEvent, MidiEventKind};
use crate::plugin::ParamInfo;
use crate::plugin::params::ParamTable;

use sampler::Sampler;
pub use sampler::{Sample, SampleAudio, SamplerSettings};
use synth::Synth;
pub use synth::{SynthParams, Waveform};

/// Far more changes than a user can make between two blocks.
const PARAM_QUEUE_CAPACITY: usize = 1024;

/// What kind of instrument a track has. See the [module](self) for how this gets into project files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstrumentKind {
    /// Has had another name in project files from the beginning.
    #[serde(rename = "TestSynth")]
    Synth,
    Sampler,
}

impl InstrumentKind {
    /// Everything there is to choose from.
    pub const ALL: [Self; 2] = [Self::Synth, Self::Sampler];

    pub fn name(self) -> &'static str {
        match self {
            Self::Synth => "TrackRust Synth",
            Self::Sampler => "Sampler",
        }
    }

    /// For places without much room.
    pub fn short_name(self) -> &'static str {
        match self {
            Self::Synth => "Synth",
            Self::Sampler => "Sampler",
        }
    }

    /// The parameters that the user can change, in the order to show them.
    pub fn params(self) -> &'static [InstrumentParamInfo] {
        match self {
            Self::Synth => &SynthParams::INFO,
            Self::Sampler => &SamplerSettings::INFO,
        }
    }

    /// The kind that has a parameter with this ID, and what is known about it. Every ID belongs to
    /// a single kind, so that automation needs nothing else to know its limits.
    ///
    /// The audio thread uses this: it does not allocate, lock or panic.
    pub fn of_param(param_id: u32) -> Option<(Self, &'static InstrumentParamInfo)> {
        Self::ALL.into_iter().find_map(|kind| {
            let info = kind.params().iter().find(|info| info.id == param_id)?;
            Some((kind, info))
        })
    }
}

/// Everything about an instrument that the user can change.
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
}

/// What makes the sound of a processor.
enum Sound {
    Synth(Synth),
    Sampler(Sampler),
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
        };
        let control = InstrumentControl {
            changes: sender,
            sent: settings.clone(),
        };
        (control, Box::new(processor))
    }

    /// Lets a parameter follow automation in the next block, and reach `value` at its end. To be
    /// called again before every block: in the first one without it, the parameter returns to what
    /// the user has set.
    ///
    /// Normally it goes on from where it is. If the block does not continue the previous one, it
    /// begins at `start` instead.
    pub fn automate(&mut self, param_id: u32, value: f64, start: Option<f64>) {
        self.params.automate(param_id, value);
        if let Some(start) = start {
            match &mut self.sound {
                Sound::Synth(synth) => synth.jump(param_id, start),
                Sound::Sampler(sampler) => sampler.jump(param_id, start),
            }
        }
    }

    /// Picks up all changes of parameters for the next block, which is made of the next `frames`.
    pub fn begin_block(&mut self, frames: usize) {
        // No more than there were at the beginning, in case the control thread is very busy.
        for _ in 0..PARAM_QUEUE_CAPACITY {
            let Ok(ParamChange { param_id, value }) = self.changes.pop() else {
                break;
            };
            self.params.set_manual(param_id, value);
        }
        self.params.finish_automation(|_, (), _| {});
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
        }
    }

    pub fn note_on(&mut self, pitch: u8, velocity: u8) {
        match &mut self.sound {
            Sound::Synth(synth) => synth.note_on(pitch, velocity),
            Sound::Sampler(sampler) => sampler.note_on(pitch, velocity),
        }
    }

    pub fn note_off(&mut self, pitch: u8) {
        match &mut self.sound {
            Sound::Synth(synth) => synth.note_off(pitch),
            Sound::Sampler(sampler) => sampler.note_off(pitch),
        }
    }

    /// Lets go of all notes, which then fade out as usual.
    pub fn all_notes_off(&mut self) {
        match &mut self.sound {
            Sound::Synth(synth) => synth.all_notes_off(),
            Sound::Sampler(sampler) => sampler.all_notes_off(),
        }
    }

    /// Falls silent at once. Only for when nobody can hear it.
    pub fn reset(&mut self) {
        match &mut self.sound {
            Sound::Synth(synth) => synth.reset(),
            Sound::Sampler(sampler) => sampler.reset(),
        }
    }

    pub fn is_silent(&self) -> bool {
        match &self.sound {
            Sound::Synth(synth) => synth.active_voices() == 0,
            Sound::Sampler(sampler) => sampler.is_silent(),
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
    /// several parts.
    pub fn process(&mut self, block: &mut [[f32; 2]]) {
        match &mut self.sound {
            Sound::Synth(synth) => synth.process(block),
            Sound::Sampler(sampler) => sampler.process(block),
        }
    }

    #[cfg(test)]
    pub(crate) fn synth(&self) -> &Synth {
        match &self.sound {
            Sound::Synth(synth) => synth,
            Sound::Sampler(_) => panic!("not a synthesizer"),
        }
    }
}

#[cfg(test)]
mod tests;
