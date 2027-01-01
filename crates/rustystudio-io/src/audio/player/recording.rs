//! Turns what the audio callback reports about a recording into clips.
//!
//! All beats come from the audio callback, see [`Recorded`]. They are only as exact as one of
//! its buffers is long, so several notes can begin at the same beat, and one can even begin and
//! end at the same. Such a note gets the shortest length there is.
//!
//! [`Recorded`]: rustystudio_core::message::Recorded

use std::collections::BTreeMap;

use rustystudio_core::arrangement::{Arrangement, MIN_CLIP_BEATS};
use rustystudio_core::midi::{
    MAX_NOTES_PER_CLIP, MIN_NOTE_BEATS, MidiClip, MidiEvent, MidiEventKind, MidiNote,
};

/// A recording that has not ended yet.
pub(super) struct Take {
    start_beat: f64,
    /// By the ID of the track, for all that have got any notes.
    tracks: BTreeMap<u64, TrackTake>,
    /// Whether there were more notes than fit into a clip.
    is_full: bool,
}

#[derive(Default)]
struct TrackTake {
    /// They count from the start of the recording, as they will from that of the clip.
    notes: Vec<MidiNote>,
    /// The indices of the notes whose key is still down.
    held: Vec<usize>,
}

impl Take {
    pub fn new(start_beat: f64) -> Self {
        Self {
            start_beat,
            tracks: BTreeMap::new(),
            is_full: false,
        }
    }

    pub fn start_beat(&self) -> f64 {
        self.start_beat
    }

    /// What to tell the user if notes got lost because a clip cannot hold more.
    pub fn problem(&self) -> Option<String> {
        self.is_full.then(|| {
            format!("A clip can only have {MAX_NOTES_PER_CLIP} notes, the rest was not recorded")
        })
    }

    /// Records an event to all tracks that are `armed`.
    pub fn receive(&mut self, beat: f64, event: MidiEvent, armed: impl Iterator<Item = u64>) {
        let beat = (beat - self.start_beat).max(0.0);
        // Also when the key is hit again before it was let go of. A track that is not armed any
        // more still gets the end of its notes.
        if event.kind != MidiEventKind::Other {
            for track in self.tracks.values_mut() {
                track.end_notes(beat, |note| {
                    (note.channel, note.pitch) == (event.channel, event.pitch)
                });
            }
        }
        let MidiEventKind::NoteOn { velocity } = event.kind else {
            return;
        };
        for track_id in armed {
            let track = self.tracks.entry(track_id).or_default();
            if track.notes.len() >= MAX_NOTES_PER_CLIP {
                self.is_full = true;
                continue;
            }
            track.held.push(track.notes.len());
            track.notes.push(MidiNote {
                pitch: event.pitch,
                velocity,
                start_beat: beat,
                length_beats: MIN_NOTE_BEATS,
                channel: event.channel,
            });
        }
    }

    /// Ends the notes of a track that is not armed any more.
    pub fn disarm(&mut self, track_id: u64, beat: f64) {
        let beat = beat - self.start_beat;
        if let Some(track) = self.tracks.get_mut(&track_id) {
            track.end_notes(beat, |_| true);
        }
    }

    /// Ends the recording. Returns a clip for every track that has got notes and still exists.
    /// They go from the start of the recording to its end.
    pub fn finish(self, stop_beat: f64, arrangement: &mut Arrangement) -> Vec<MidiClip> {
        let length = stop_beat - self.start_beat;
        let name = arrangement.new_midi_clip_name();
        let mut clips = Vec::new();
        for (track_id, mut track) in self.tracks {
            if arrangement.track(track_id).is_none() {
                continue;
            }
            track.end_notes(length, |_| true);
            track.notes.sort_by(|a, b| {
                let by_start = a.start_beat.total_cmp(&b.start_beat);
                by_start.then(a.pitch.cmp(&b.pitch))
            });
            let last_end = track.notes.iter().map(MidiNote::end_beat);
            clips.push(MidiClip {
                id: arrangement.new_clip_id(),
                track_id,
                start_beat: self.start_beat,
                length_beats: last_end.fold(length.max(MIN_CLIP_BEATS), f64::max),
                name: name.clone(),
                notes: track.notes,
            });
        }
        clips
    }
}

impl TrackTake {
    /// Ends those of the held notes that `ends` applies to.
    fn end_notes(&mut self, beat: f64, ends: impl Fn(&MidiNote) -> bool) {
        let notes = &mut self.notes;
        self.held.retain(|index| {
            let Some(note) = notes.get_mut(*index).filter(|note| ends(note)) else {
                return true;
            };
            note.length_beats = (beat - note.start_beat).max(MIN_NOTE_BEATS);
            false
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arrangement() -> Arrangement {
        let mut arrangement = Arrangement::default();
        for id in 1..=3 {
            arrangement.add_track(id);
        }
        arrangement
    }

    fn on(pitch: u8, velocity: u8) -> MidiEvent {
        MidiEvent::note_on(0, pitch, velocity)
    }

    fn off(pitch: u8) -> MidiEvent {
        MidiEvent::note_off(0, pitch)
    }

    /// Pitch, velocity, start and length.
    fn notes(clip: &MidiClip) -> Vec<(u8, u8, f64, f64)> {
        let notes = clip.notes.iter();
        notes
            .map(|n| (n.pitch, n.velocity, n.start_beat, n.length_beats))
            .collect()
    }

    #[test]
    fn beats_count_from_the_start_of_the_recording() {
        let mut take = Take::new(8.0);
        for (beat, event) in [
            (9.0, on(64, 90)),
            // Before the other one has ended, and at the same time as the next.
            (9.5, on(67, 80)),
            (9.5, on(60, 70)),
            (10.0, off(64)),
            (10.25, off(67)),
            (11.0, off(60)),
        ] {
            take.receive(beat, event, [2].into_iter());
        }
        let clips = take.finish(14.0, &mut arrangement());
        assert_eq!(clips.len(), 1);
        let clip = &clips[0];
        assert_eq!((clip.track_id, clip.start_beat), (2, 8.0));
        assert_eq!((clip.length_beats, &*clip.name), (6.0, "MIDI 1"));
        // In the order of their start, and then of their pitch.
        let expected = [(64, 90, 1.0, 1.0), (60, 70, 1.5, 1.5), (67, 80, 1.5, 0.75)];
        assert_eq!(notes(clip), expected);
        assert!(clip.notes.iter().all(MidiNote::is_valid));
    }

    #[test]
    fn notes_always_end() {
        let mut take = Take::new(0.0);
        for (beat, event) in [
            // The end of a note from before the recording.
            (0.5, off(50)),
            // The same key twice without an end in between.
            (1.0, on(60, 100)),
            (2.0, on(60, 50)),
            // Within the same buffer.
            (3.0, on(72, 1)),
            (3.0, off(72)),
            // Still held at the end. On another channel, it is another note.
            (3.5, MidiEvent::note_on(5, 60, 9)),
            (3.75, off(60)),
        ] {
            take.receive(beat, event, [1].into_iter());
        }
        let clip = take.finish(4.0, &mut arrangement()).remove(0);
        let expected = [
            (60, 100, 1.0, 1.0),
            (60, 50, 2.0, 1.75),
            (72, 1, 3.0, MIN_NOTE_BEATS),
            (60, 9, 3.5, 0.5),
        ];
        assert_eq!(notes(&clip), expected);
        assert_eq!(clip.notes[3].channel, 5);

        // One that begins right at the end makes the clip a bit longer.
        let mut take = Take::new(2.0);
        take.receive(3.0, on(60, 100), [1].into_iter());
        let clip = take.finish(3.0, &mut arrangement()).remove(0);
        assert_eq!(clip.length_beats, 1.0 + MIN_NOTE_BEATS);
    }

    #[test]
    fn every_armed_track_gets_a_clip_of_its_own() {
        let mut take = Take::new(0.0);
        take.receive(1.0, on(60, 100), [1, 2].into_iter());
        // The second track is disarmed while the key is down.
        take.disarm(2, 1.5);
        take.receive(2.0, off(60), [1].into_iter());
        take.receive(3.0, on(62, 100), [1, 9].into_iter());
        let mut arrangement = arrangement();
        arrangement.new_clip_id();
        let clips = take.finish(4.0, &mut arrangement);
        let summary: Vec<_> = clips.iter().map(|c| (c.id, c.track_id)).collect();
        // Track 9 does not exist, and track 3 has got nothing.
        assert_eq!(summary, [(2, 1), (3, 2)]);
        let expected = [(60, 100, 1.0, 1.0), (62, 100, 3.0, 1.0)];
        assert_eq!(notes(&clips[0]), expected);
        assert_eq!(notes(&clips[1]), [(60, 100, 1.0, 0.5)]);
    }

    #[test]
    fn a_recording_without_notes_is_nothing() {
        let mut take = Take::new(0.0);
        take.receive(1.0, off(60), [1].into_iter());
        assert!(take.finish(8.0, &mut arrangement()).is_empty());
    }

    #[test]
    fn a_clip_is_full_at_some_point() {
        let mut take = Take::new(0.0);
        for index in 0..MAX_NOTES_PER_CLIP {
            take.receive(index as f64, on(60, 100), [1].into_iter());
        }
        assert!(!take.problem().is_some());
        take.receive(1e4, on(61, 100), [1].into_iter());
        assert!(take.problem().is_some());
        let clip = take.finish(1e4, &mut arrangement()).remove(0);
        assert_eq!(clip.notes.len(), MAX_NOTES_PER_CLIP);
        assert!(clip.notes.iter().all(|note| note.pitch == 60));
    }
}
