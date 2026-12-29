//! Instruments, which turn the notes of a track into sound.
//!
//! There is only one so far, the [TrackRust Synth](synth). A sampler, and instruments that are
//! plugins, are planned for the second part of milestone M7.
//!
//! An [`InstrumentProcessor`] takes the same way as the processor of a plugin, see the
//! [`mixer`](crate::mixer): the control thread creates it and puts it into a snapshot, it moves
//! along from one snapshot to the next, and it comes back to the control thread to be dropped.
//!
//! # Parameters
//!
//! The values that the user has set are in the [`Track`](crate::arrangement::Track), as
//! [`SynthParams`]. Like its gain and pan, they are saved with the project, and changing them
//! cannot be undone. The audio thread gets them in the same way as those of plugins:
//!
//! - The processor is created with all values. After that, the control thread sends every change
//!   through the lock-free queue of the [`InstrumentControl`]. No snapshot is involved, so a
//!   change of a parameter has no way to interrupt a note.
//! - Automation is evaluated on the audio thread. While it has a parameter, the same
//!   [`ParamTable`] as for plugins remembers what the user has set, and returns to that
//!   afterwards.
//!
//! Both end up as the value to reach with the end of the next block. The synthesizer gets there
//! on a straight line, so there are no steps to hear.

pub mod synth;

use serde_derive::{Deserialize, Serialize};

use crate::midi::{MidiEvent, MidiEventKind};
use crate::plugin::ParamInfo;
use crate::plugin::params::ParamTable;

use synth::Synth;
pub use synth::{SynthParams, Waveform};

/// Far more changes than a user can make between two blocks.
const PARAM_QUEUE_CAPACITY: usize = 1024;

/// The instrument of a track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstrumentRef {
    /// Has had another name in project files from the beginning.
    #[serde(rename = "TestSynth")]
    Synth,
}

impl InstrumentRef {
    /// Everything there is to choose from.
    pub const ALL: [Self; 1] = [Self::Synth];

    pub fn name(self) -> &'static str {
        match self {
            Self::Synth => "TrackRust Synth",
        }
    }

    /// For places without much room.
    pub fn short_name(self) -> &'static str {
        match self {
            Self::Synth => "Synth",
        }
    }

    /// The parameters that the user can change, in the order to show them.
    pub fn params(self) -> &'static [InstrumentParamInfo] {
        match self {
            Self::Synth => &SynthParams::INFO,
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
    /// Whether equal ratios are equally far apart, as with frequencies, instead of equal
    /// differences. This is for sliders, and for what is between two points of automation.
    pub logarithmic: bool,
}

impl InstrumentParamInfo {
    /// The nearest valid value.
    pub fn limited(&self, value: f64) -> f64 {
        let value = value.max(self.min).min(self.max);
        if self.choices.is_empty() {
            value
        } else {
            value.round()
        }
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
    sent: SynthParams,
}

impl InstrumentControl {
    /// Sends all values that the processor does not know yet. What does not fit into the queue
    /// follows with the next call, so this has to be called regularly.
    pub fn send(&mut self, params: &SynthParams) {
        if self.sent == *params {
            return;
        }
        for InstrumentParamInfo { id, .. } in SynthParams::INFO {
            let (Some(value), Some(sent)) = (params.get(id), self.sent.get(id)) else {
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
    synth: Synth,
    changes: rtrb::Consumer<ParamChange>,
    params: ParamTable<()>,
}

impl InstrumentProcessor {
    /// Creates both halves of an instrument.
    pub fn new(
        instrument: InstrumentRef,
        params: &SynthParams,
        sample_rate: u32,
    ) -> (InstrumentControl, Box<Self>) {
        let (sender, changes) = rtrb::RingBuffer::new(PARAM_QUEUE_CAPACITY);
        let infos = instrument.params().iter().map(|info| {
            let info = ParamInfo {
                id: info.id,
                name: info.name.into(),
                min: info.min,
                max: info.max,
                default: info.default,
                current: params.get(info.id).unwrap_or(info.default),
                stepped: !info.choices.is_empty(),
            };
            (info, ())
        });
        let processor = Self {
            synth: Synth::new(params, sample_rate),
            changes,
            params: ParamTable::new(infos),
        };
        let control = InstrumentControl {
            changes: sender,
            sent: *params,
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
            self.synth.jump(param_id, start);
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
        for (param_id, value) in self.params.values() {
            self.synth.set_target(param_id, value);
        }
        self.synth.begin_ramps(frames);
    }

    pub fn note_on(&mut self, pitch: u8, velocity: u8) {
        self.synth.note_on(pitch, velocity);
    }

    pub fn note_off(&mut self, pitch: u8) {
        self.synth.note_off(pitch);
    }

    /// Lets go of all notes, which then fade out as usual.
    pub fn all_notes_off(&mut self) {
        self.synth.all_notes_off();
    }

    /// Falls silent at once. Only for when nobody can hear it.
    pub fn reset(&mut self) {
        self.synth.reset();
    }

    pub fn is_silent(&self) -> bool {
        self.synth.active_voices() == 0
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
        self.synth.process(block);
    }

    #[cfg(test)]
    pub(crate) fn synth(&self) -> &Synth {
        &self.synth
    }
}

#[cfg(test)]
mod tests;
