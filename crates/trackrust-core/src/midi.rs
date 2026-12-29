//! MIDI: notes, the clips that they are in, and what arrives from a MIDI device.
//!
//! Only notes and their velocity count in 0.1. Controllers, pitch bend and the sustain pedal are
//! ignored.
//!
//! # Notes and their clip
//!
//! Notes count their time from the start of the clip, in beats. So they follow the tempo, unlike
//! audio. What is outside the clip is not heard, but it is kept: trimming a clip cuts nothing
//! off for good, and notes can even begin before the clip does. Only the part inside sounds.
//!
//! The order of the notes in a clip means nothing. New ones are added at the end, so that every
//! other note keeps its index while something is edited. The [`mixer`](crate::mixer) sorts them
//! for playing.

use serde_derive::{Deserialize, Serialize};

use crate::arrangement::{Arrangement, MIN_CLIP_BEATS};

/// How many notes fit into a clip.
pub const MAX_NOTES_PER_CLIP: usize = 4096;

/// How many events fit into each of the queues to and from the audio thread.
pub const MAX_MIDI_QUEUE: usize = 1024;

/// A shorter note could not be seen or heard.
pub const MIN_NOTE_BEATS: f64 = 1.0 / 64.0;

pub const MAX_PITCH: u8 = 127;
pub const MAX_VELOCITY: u8 = 127;
const MAX_CHANNEL: u8 = 15;

/// The longest name of a clip, in characters.
const MAX_NAME_LENGTH: usize = 64;

/// Differences in beats that are only due to rounding.
const ROUNDING: f64 = 1e-6;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MidiNote {
    /// From 0 to [`MAX_PITCH`]. 60 is C4, and 69 is the A at 440 Hz.
    pub pitch: u8,
    /// How hard the key was hit, from 1 to [`MAX_VELOCITY`].
    pub velocity: u8,
    /// Counted from the start of the clip.
    pub start_beat: f64,
    pub length_beats: f64,
    /// From 0 to 15.
    pub channel: u8,
}

impl MidiNote {
    pub fn end_beat(&self) -> f64 {
        self.start_beat + self.length_beats
    }

    /// Whether all values are within their limits.
    pub fn is_valid(&self) -> bool {
        self.pitch <= MAX_PITCH
            && (1..=MAX_VELOCITY).contains(&self.velocity)
            && self.channel <= MAX_CHANNEL
            && self.start_beat.is_finite()
            && self.length_beats.is_finite()
            && self.length_beats > 0.0
    }
}

/// A clip that consists of notes, for the instrument of its track.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MidiClip {
    /// Unique among all clips, also those with audio, and not used again.
    pub id: u64,
    pub track_id: u64,
    pub start_beat: f64,
    pub length_beats: f64,
    pub name: String,
    /// At most [`MAX_NOTES_PER_CLIP`], in no particular order. See the [module](self).
    pub notes: Vec<MidiNote>,
}

impl MidiClip {
    pub fn end_beat(&self) -> f64 {
        self.start_beat + self.length_beats
    }

    /// Leaves the name as it is if the new one is empty.
    pub fn set_name(&mut self, name: &str) {
        let name = name.trim();
        if !name.is_empty() {
            self.name = name.chars().take(MAX_NAME_LENGTH).collect();
        }
    }

    /// The part of a note that is inside the clip, from its start to its end. `None` if there is
    /// none, and so nothing to hear.
    pub fn audible_part(&self, note: &MidiNote) -> Option<(f64, f64)> {
        let start = note.start_beat.max(0.0);
        let end = note.end_beat().min(self.length_beats);
        (start < end).then_some((start, end))
    }

    /// Moves the beginning of the clip. The notes stay where they are in the arrangement.
    pub fn trim_left(&mut self, start_beat: f64) {
        let end_beat = self.end_beat();
        let latest = end_beat - MIN_CLIP_BEATS.min(self.length_beats);
        let new_beat = start_beat.min(latest).max(0.0);
        let shift = new_beat - self.start_beat;
        for note in &mut self.notes {
            note.start_beat -= shift;
        }
        self.start_beat = new_beat;
        self.length_beats = end_beat - new_beat;
    }

    /// Changes the length of the clip, which can be as long as one likes.
    pub fn trim_right(&mut self, length_beats: f64) {
        self.length_beats = length_beats.max(MIN_CLIP_BEATS.min(self.length_beats));
    }

    /// Ends the clip at a beat and returns the part after it as a clip with the ID `new_id`. A
    /// note that goes on across the beat becomes two notes. The beat has to be inside the clip.
    pub(crate) fn split_off(&mut self, at_beat: f64, new_id: u64) -> Self {
        let at = at_beat - self.start_beat;
        let mut right = Vec::new();
        self.notes.retain_mut(|note| {
            if note.start_beat >= at - ROUNDING {
                right.push(MidiNote {
                    start_beat: (note.start_beat - at).max(0.0),
                    ..*note
                });
                return false;
            }
            let rest = note.end_beat() - at;
            if rest > ROUNDING {
                note.length_beats = at - note.start_beat;
                right.push(MidiNote {
                    start_beat: 0.0,
                    length_beats: rest,
                    ..*note
                });
            }
            true
        });
        let right = Self {
            id: new_id,
            track_id: self.track_id,
            start_beat: at_beat,
            length_beats: self.end_beat() - at_beat,
            name: self.name.clone(),
            notes: right,
        };
        self.length_beats = at;
        right
    }
}

impl Arrangement {
    pub fn midi_clip(&self, id: u64) -> Option<&MidiClip> {
        self.midi_clips.iter().find(|clip| clip.id == id)
    }

    /// The first of `MIDI 1`, `MIDI 2` and so on that no clip has.
    pub fn new_midi_clip_name(&self) -> String {
        (1..)
            .map(|number| format!("MIDI {number}"))
            .find(|name| self.midi_clips.iter().all(|clip| clip.name != *name))
            .unwrap_or_default()
    }
}

/// What a MIDI device sends. `Copy`, so that it can go through the audio thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MidiEvent {
    /// From 0 to 15.
    pub channel: u8,
    pub kind: MidiEventKind,
    /// From 0 to [`MAX_PITCH`]. Zero if the event is not about a note.
    pub pitch: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidiEventKind {
    /// The velocity is never zero, because that stands for the end of the note.
    NoteOn {
        velocity: u8,
    },
    NoteOff,
    /// Everything that is ignored.
    Other,
}

impl MidiEvent {
    /// A note on with a velocity of zero is a note off.
    pub fn note_on(channel: u8, pitch: u8, velocity: u8) -> Self {
        let kind = match velocity {
            0 => MidiEventKind::NoteOff,
            velocity => MidiEventKind::NoteOn { velocity },
        };
        Self {
            channel,
            kind,
            pitch,
        }
    }

    pub fn note_off(channel: u8, pitch: u8) -> Self {
        Self {
            channel,
            kind: MidiEventKind::NoteOff,
            pitch,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(pitch: u8, start_beat: f64, length_beats: f64) -> MidiNote {
        MidiNote {
            pitch,
            velocity: 100,
            start_beat,
            length_beats,
            channel: 0,
        }
    }

    /// From beat 4 to 12, with notes at its beats 0 to 1, 2 to 5 and 6 to 8.
    fn clip() -> MidiClip {
        MidiClip {
            id: 1,
            track_id: 1,
            start_beat: 4.0,
            length_beats: 8.0,
            name: "Bass".into(),
            notes: vec![note(60, 0.0, 1.0), note(62, 2.0, 3.0), note(64, 6.0, 2.0)],
        }
    }

    /// The pitch, the start and the end of every note that is heard, in the arrangement.
    fn heard(clip: &MidiClip) -> Vec<(u8, f64, f64)> {
        let notes = clip.notes.iter();
        notes
            .filter_map(|note| {
                let (start, end) = clip.audible_part(note)?;
                Some((note.pitch, clip.start_beat + start, clip.start_beat + end))
            })
            .collect()
    }

    #[test]
    fn trimming_left_keeps_the_notes_in_place() {
        let mut clip = clip();
        let all = heard(&clip);
        assert_eq!(all, [(60, 4.0, 5.0), (62, 6.0, 9.0), (64, 10.0, 12.0)]);
        clip.trim_left(7.0);
        assert_eq!((clip.start_beat, clip.length_beats), (7.0, 5.0));
        // The first one is cut off, and the second one is heard from the start of the clip.
        assert_eq!(heard(&clip), [(62, 7.0, 9.0), (64, 10.0, 12.0)]);
        // They are still there.
        clip.trim_left(2.0);
        assert_eq!((clip.start_beat, clip.length_beats), (2.0, 10.0));
        assert_eq!(heard(&clip), all);
        // Not before the start of the arrangement, and something is always left.
        clip.trim_left(-5.0);
        assert_eq!((clip.start_beat, clip.end_beat()), (0.0, 12.0));
        clip.trim_left(99.0);
        assert_eq!((clip.length_beats, clip.end_beat()), (MIN_CLIP_BEATS, 12.0));
    }

    #[test]
    fn trimming_right_hides_notes() {
        let mut clip = clip();
        clip.trim_right(3.0);
        assert_eq!(heard(&clip), [(60, 4.0, 5.0), (62, 6.0, 7.0)]);
        assert_eq!(clip.notes, self::clip().notes);
        // There is no end like that of a file.
        clip.trim_right(500.0);
        assert_eq!((clip.length_beats, heard(&clip).len()), (500.0, 3));
        clip.trim_right(-1.0);
        assert_eq!(clip.length_beats, MIN_CLIP_BEATS);
    }

    #[test]
    fn splitting_divides_the_notes() {
        let mut left = clip();
        let right = left.split_off(8.0, 7);
        assert_eq!((left.id, left.start_beat, left.length_beats), (1, 4.0, 4.0));
        assert_eq!(
            (right.id, right.start_beat, right.length_beats),
            (7, 8.0, 4.0)
        );
        assert_eq!((right.track_id, &*right.name), (1, "Bass"));
        assert_eq!(left.notes, [note(60, 0.0, 1.0), note(62, 2.0, 2.0)]);
        assert_eq!(right.notes, [note(62, 0.0, 1.0), note(64, 2.0, 2.0)]);

        // Notes that only touch the beat are not divided, not even by a rounding error.
        for almost in [0.0, 1e-9, -1e-9] {
            let mut left = clip();
            left.notes = vec![note(60, 0.0, 4.0 + almost), note(62, 4.0 + almost, 1.0)];
            let right = left.split_off(8.0, 7);
            assert_eq!((left.notes.len(), right.notes.len()), (1, 1), "{almost}");
            assert!(right.notes[0].start_beat.abs() < 1e-8);
        }
    }

    /// Notes outside the clip go to the half that is on their side.
    #[test]
    fn splitting_keeps_notes_that_are_cut_off() {
        let mut left = clip();
        left.trim_left(5.5);
        left.trim_right(3.0);
        let right = left.split_off(7.0, 2);
        let pitches = |clip: &MidiClip| -> Vec<u8> { clip.notes.iter().map(|n| n.pitch).collect() };
        assert_eq!(pitches(&left), [60, 62]);
        assert_eq!(pitches(&right), [62, 64]);
        assert_eq!(heard(&left), [(62, 6.0, 7.0)]);
        assert_eq!(heard(&right), [(62, 7.0, 8.5)]);
    }

    #[test]
    fn notes_have_limits() {
        assert!(note(127, -3.0, 0.1).is_valid());
        for invalid in [
            note(128, 0.0, 1.0),
            note(60, f64::NAN, 1.0),
            note(60, 0.0, 0.0),
            note(60, 0.0, f64::INFINITY),
            MidiNote {
                velocity: 0,
                ..note(60, 0.0, 1.0)
            },
            MidiNote {
                velocity: 128,
                ..note(60, 0.0, 1.0)
            },
            MidiNote {
                channel: 16,
                ..note(60, 0.0, 1.0)
            },
        ] {
            assert!(!invalid.is_valid(), "{invalid:?}");
        }
    }

    #[test]
    fn a_velocity_of_zero_ends_a_note() {
        let on = MidiEvent::note_on(3, 60, 1);
        assert_eq!(on.kind, MidiEventKind::NoteOn { velocity: 1 });
        assert_eq!(MidiEvent::note_on(3, 60, 0), MidiEvent::note_off(3, 60));
    }

    #[test]
    fn clips_get_free_names() {
        let mut arrangement = Arrangement::default();
        assert_eq!(arrangement.new_midi_clip_name(), "MIDI 1");
        for name in ["MIDI 1", "MIDI 3"] {
            arrangement.midi_clips.push(MidiClip {
                name: name.into(),
                ..clip()
            });
        }
        assert_eq!(arrangement.new_midi_clip_name(), "MIDI 2");
        let mut clip = clip();
        clip.set_name("  ");
        assert_eq!(clip.name, "Bass");
        clip.set_name(&"é".repeat(100));
        assert_eq!(clip.name, "é".repeat(MAX_NAME_LENGTH));
    }
}
