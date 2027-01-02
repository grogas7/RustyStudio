//! How the notes of a track are played. See the [module](super) above for the rules.

use crate::arrangement::Arrangement;
use crate::automation::AutomationLane;
use crate::instrument::InstrumentProcessor;
use crate::midi::{MidiEvent, MidiEventKind};
use crate::plugin::{PluginProcessor, event_interval};

use super::{Clock, Exclusive, MAX_BLOCK_FRAMES, Segments};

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
    /// The keys of MIDI devices that are down, one bit for each pitch.
    live_keys: u128,
    /// Its sound together with that of the clips. Interleaved stereo, [`MAX_BLOCK_FRAMES`] long.
    sound: Vec<f32>,
}

impl InstrumentState {
    pub fn new(instance: u64, processor: Option<Box<InstrumentProcessor>>, leaving: bool) -> Self {
        Self {
            instance,
            processor: Exclusive(processor),
            leaving,
            live_keys: 0,
            sound: vec![0.0; MAX_BLOCK_FRAMES * 2],
        }
    }

    pub fn into_processor(self) -> Option<(u64, Box<InstrumentProcessor>)> {
        Some((self.instance, self.processor.0?))
    }

    /// Takes the processor out if it is a plugin, with its instance number.
    pub fn take_plugin(&mut self) -> Option<(u64, Box<PluginProcessor>)> {
        let processor = self.processor.get_mut();
        processor.as_ref()?.plugin()?;
        let plugin = processor.take()?.into_plugin().ok()?;
        Some((self.instance, plugin))
    }

    /// The plugin, if it is one.
    pub fn plugin_mut(&mut self) -> Option<&mut PluginProcessor> {
        self.processor.get_mut().as_mut()?.plugin_mut()
    }

    /// Takes the instrument over from the previous snapshot if it is the same one. The notes that
    /// sound go on, unless they are to be `released`, or belong to a MIDI device that is not heard
    /// any more because the track is `unplugged`.
    pub fn take_over(&mut self, old: &mut Self, released: bool, unplugged: bool) {
        if self.instance == old.instance && self.processor.get_mut().is_none() {
            std::mem::swap(self.processor.get_mut(), old.processor.get_mut());
            self.live_keys = old.live_keys;
            if released {
                self.release();
            } else if unplugged {
                self.release_live_keys();
            }
        }
    }

    /// Lets go of the notes that come from a MIDI device. Those of clips go on.
    fn release_live_keys(&mut self) {
        let keys = std::mem::take(&mut self.live_keys);
        if let Some(processor) = self.processor.get_mut() {
            for pitch in (0..128).filter(|pitch| keys & (1 << pitch) != 0) {
                processor.note_off(pitch);
            }
        }
    }

    /// Lets go of all notes.
    pub fn release(&mut self) {
        self.live_keys = 0;
        if let Some(processor) = self.processor.get_mut() {
            processor.all_notes_off();
        }
    }

    /// Plays an event from a MIDI device.
    pub fn play(&mut self, event: MidiEvent) {
        let key = 1_u128.checked_shl(event.pitch.into()).unwrap_or(0);
        match event.kind {
            MidiEventKind::NoteOn { .. } => self.live_keys |= key,
            MidiEventKind::NoteOff => self.live_keys &= !key,
            MidiEventKind::Other => {}
        }
        if let Some(processor) = self.processor.get_mut() {
            processor.handle(event);
        }
    }

    pub fn instance(&self) -> u64 {
        self.instance
    }

    /// Evaluates the automation for the next block. See the [module](super) above.
    pub fn automate(&mut self, clock: &Clock, frames: usize, lanes: &[(u32, AutomationLane)]) {
        let Some(processor) = self
            .processor
            .get_mut()
            .as_mut()
            .filter(|_| !lanes.is_empty())
        else {
            return;
        };
        let interval = event_interval(lanes.len(), frames);
        if processor.plugin().is_some() {
            let mut offset = 0;
            while offset < frames && clock.is_playing(0) {
                let beat = clock.beat_at(offset, 0);
                for (param_id, lane) in lanes {
                    let value = beat.and_then(|beat| lane.value_at(beat));
                    processor.automate_plugin(*param_id, offset, value);
                }
                offset += interval;
            }
            return;
        }
        let time = clock.block(0);
        let Some(end) = time.end else {
            return;
        };
        for (param_id, lane) in lanes {
            if let Some(value) = lane.value_at(end) {
                let start = time.start.filter(|_| time.jumped);
                let start = start.and_then(|start| lane.value_at(start));
                processor.automate(*param_id, value, start);
            }
        }
        // The way there.
        let mut from = 0;
        while from < frames {
            let length = interval.min(frames - from);
            if let Some(beat) = clock.beat_before(from + length, 0) {
                for (param_id, lane) in lanes {
                    if let Some(value) = lane.value_at(beat) {
                        processor.bend(*param_id, from, length, value);
                    }
                }
            }
            from += length;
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
        processor.finish_block(sound);
        let (block, _) = sound.as_chunks_mut::<2>();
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
