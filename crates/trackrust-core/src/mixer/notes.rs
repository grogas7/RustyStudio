//! How the notes of a track are played. See the [module](super) above for the rules.

use crate::arrangement::Arrangement;
use crate::automation::AutomationLane;
use crate::instrument::InstrumentProcessor;
use crate::midi::MidiEvent;

use super::{BlockTime, Exclusive, MAX_BLOCK_FRAMES, Segments};

/// The beginning or the end of a note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct NoteEvent {
    /// The sample of the arrangement.
    at: usize,
    // At the same sample, the end of a note comes before the beginning of the next one. That is
    // the order of these variants.
    change: NoteChange,
    pitch: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum NoteChange {
    Off,
    On { velocity: u8 },
}

/// Everything that happens in the MIDI clips of a track, in the order of samples.
pub(super) fn note_events(
    arrangement: &Arrangement,
    track_id: u64,
    to_samples: impl Fn(f64) -> usize,
) -> Vec<NoteEvent> {
    let clips = arrangement.midi_clips.iter();
    let clips = clips.filter(|clip| clip.track_id == track_id);
    let mut events: Vec<NoteEvent> = clips
        .flat_map(|clip| {
            let to_samples = &to_samples;
            clip.notes.iter().filter_map(move |note| {
                let (start, end) = clip.audible_part(note)?;
                let start = to_samples(clip.start_beat + start);
                // Otherwise the end could come before the beginning.
                let end = to_samples(clip.start_beat + end).max(start + 1);
                let event = |at, change| NoteEvent {
                    at,
                    change,
                    pitch: note.pitch,
                };
                let velocity = note.velocity;
                Some([
                    event(start, NoteChange::On { velocity }),
                    event(end, NoteChange::Off),
                ])
            })
        })
        .flatten()
        .collect();
    events.sort_unstable();
    events
}

/// The instrument of a track.
pub(super) struct InstrumentState {
    instance: u64,
    /// `None` until the snapshot has taken it over from the previous one.
    processor: Exclusive<Option<Box<InstrumentProcessor>>>,
    /// Whether it has been removed, and fades out within the next block.
    leaving: bool,
    /// Its sound together with that of the clips. Interleaved stereo, [`MAX_BLOCK_FRAMES`] long.
    sound: Vec<f32>,
}

impl InstrumentState {
    pub fn new(instance: u64, processor: Option<Box<InstrumentProcessor>>, leaving: bool) -> Self {
        Self {
            instance,
            processor: Exclusive(processor),
            leaving,
            sound: vec![0.0; MAX_BLOCK_FRAMES * 2],
        }
    }

    pub fn into_processor(self) -> Option<(u64, Box<InstrumentProcessor>)> {
        Some((self.instance, self.processor.0?))
    }

    /// Takes the instrument over from the previous snapshot if it is the same one. The notes that
    /// sound go on, unless they are to be `released`.
    pub fn take_over(&mut self, old: &mut Self, released: bool) {
        if self.instance == old.instance && self.processor.get_mut().is_none() {
            std::mem::swap(self.processor.get_mut(), old.processor.get_mut());
            if released {
                self.release();
            }
        }
    }

    /// Lets go of all notes.
    pub fn release(&mut self) {
        if let Some(processor) = self.processor.get_mut() {
            processor.all_notes_off();
        }
    }

    pub fn play(&mut self, event: MidiEvent) {
        if let Some(processor) = self.processor.get_mut() {
            processor.handle(event);
        }
    }

    /// Evaluates the automation for the next block. See the [module](super) above.
    pub fn automate(&mut self, time: Option<BlockTime>, lanes: &[(u32, AutomationLane)]) {
        let (Some(time), Some(processor)) = (time, self.processor.get_mut()) else {
            return;
        };
        for (param_id, lane) in lanes {
            if let Some(value) = lane.value_at(time.end) {
                let start = time.jumped.then(|| lane.value_at(time.start)).flatten();
                processor.automate(*param_id, value, start);
            }
        }
    }

    /// Plays the next block and adds it to that of the clips, which is mono. Returns the sum in
    /// interleaved stereo, or `None` if there is nothing to add.
    pub fn render(
        &mut self,
        clips: &[f32],
        segments: Segments,
        notes: &[NoteEvent],
    ) -> Option<&[f32]> {
        let processor = self.processor.get_mut().as_mut()?;
        let sound = self.sound.get_mut(..clips.len() * 2)?;
        sound.fill(0.0);
        let (block, _) = sound.as_chunks_mut::<2>();
        processor.begin_block(block.len());
        // New notes would only be cut off again.
        let notes = if self.leaving { &[] } else { notes };
        play(processor, segments, notes, block);
        if self.leaving {
            let step = 1.0 / block.len().max(1) as f32;
            let mut gain = 1.0;
            for frame in block.iter_mut() {
                gain -= step;
                for side in frame {
                    *side *= gain.max(0.0);
                }
            }
            processor.reset();
        }
        for (sides, clip) in block.iter_mut().zip(clips) {
            for side in sides {
                *side += clip;
            }
        }
        Some(sound)
    }
}

/// Lets an instrument play the notes of a block. The segments tell where it is.
fn play(
    processor: &mut InstrumentProcessor,
    segments: Segments,
    notes: &[NoteEvent],
    mut block: &mut [[f32; 2]],
) {
    // How much of the block is done, and which sample would follow without a jump.
    let mut done = 0;
    let mut next = segments.position;
    // Plays up to an offset in the block.
    let mut play_to = |processor: &mut InstrumentProcessor, offset: usize| {
        let frames = offset.saturating_sub(done).min(block.len());
        // Always succeeds, as this is no more than what is left.
        if let Some((now, rest)) = std::mem::take(&mut block).split_at_mut_checked(frames) {
            processor.process(now);
            block = rest;
        }
        done += frames;
    };
    for segment in segments {
        let end = segment.start.saturating_add(segment.frames);
        if segment.start != next {
            play_to(processor, segment.offset);
            processor.all_notes_off();
        }
        next = end;
        let first = notes.partition_point(|note| note.at < segment.start);
        let notes = notes.get(first..).unwrap_or_default().iter();
        for note in notes.take_while(|note| note.at < end) {
            play_to(processor, segment.offset + (note.at - segment.start));
            match note.change {
                NoteChange::On { velocity } => processor.note_on(note.pitch, velocity),
                NoteChange::Off => processor.note_off(note.pitch),
            }
        }
    }
    play_to(processor, usize::MAX);
}

#[cfg(test)]
mod tests;
