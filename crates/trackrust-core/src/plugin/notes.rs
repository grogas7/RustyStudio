//! The notes for an instrument plugin, on their way through a block.
//!
//! A plugin gets all notes of a block at once, each with the frame that it belongs to. So they are
//! collected here first, in the same way as [`InstrumentProcessor`](crate::instrument::InstrumentProcessor)
//! plays its own instruments: a note, a few frames, another note.
//!
//! ```text
//!  note_on ─▶ advance(10) ─▶ note_off ─▶ advance(118)      the events have the offsets 0 and 10
//! ```
//!
//! What a plugin has begun has to be ended, or it goes on forever. This keeps track of the notes that
//! it plays, and there always is room for the ends of all of them. If a block is so full that this
//! would not be the case any more, further notes are left out.

/// The most notes of a block, together with the ends of all notes that are held.
pub(super) const MAX_NOTE_EVENTS: usize = 1024;

/// The beginning or the end of a note.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct NoteEvent {
    /// The frame of the block.
    pub offset: usize,
    pub pitch: u8,
    /// Tells notes with the same pitch apart. Never negative.
    pub id: i32,
    pub change: NoteChange,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum NoteChange {
    /// The velocity is from 0 to 1.
    On {
        velocity: f32,
    },
    Off,
}

/// See the [module](self). None of its methods but [`new`](Self::new) allocate, lock or panic.
pub(super) struct NoteQueue {
    /// Neither of these ever grows beyond its capacity.
    events: Vec<NoteEvent>,
    /// The pitches and IDs of the notes that are held, from the oldest to the newest.
    held: Vec<(u8, i32)>,
    capacity: usize,
    next_id: i32,
    /// How much of the block has passed.
    offset: usize,
}

impl NoteQueue {
    pub fn new(capacity: usize) -> Self {
        Self {
            events: Vec::with_capacity(capacity),
            held: Vec::with_capacity(capacity),
            capacity,
            next_id: 0,
            offset: 0,
        }
    }

    pub fn events(&self) -> &[NoteEvent] {
        &self.events
    }

    /// Begins a note. `velocity` is from 0 to 127.
    pub fn note_on(&mut self, pitch: u8, velocity: u8) {
        // One for the note, and one for each end that may still follow, including its own.
        if self.events.len() + self.held.len() + 2 > self.capacity {
            return;
        }
        let id = self.next_id;
        self.next_id = id.checked_add(1).unwrap_or(0);
        self.held.push((pitch, id));
        let velocity = f32::from(velocity.min(127)) / 127.0;
        self.push(pitch, id, NoteChange::On { velocity });
    }

    /// Lets go of a note. If there are several with this pitch, it is the one that began first.
    pub fn note_off(&mut self, pitch: u8) {
        let mut found = None;
        self.held.retain(|(held, id)| {
            let is_it = found.is_none() && *held == pitch;
            if is_it {
                found = Some(*id);
            }
            !is_it
        });
        if let Some(id) = found {
            self.push(pitch, id, NoteChange::Off);
        }
    }

    pub fn all_notes_off(&mut self) {
        // Takes the last one each time, which costs nothing and makes no difference.
        while let Some((pitch, id)) = self.held.pop() {
            self.push(pitch, id, NoteChange::Off);
        }
    }

    fn push(&mut self, pitch: u8, id: i32, change: NoteChange) {
        if self.events.len() < self.capacity {
            self.events.push(NoteEvent {
                offset: self.offset,
                pitch,
                id,
                change,
            });
        }
    }

    /// Goes on by some frames of the block.
    pub fn advance(&mut self, frames: usize) {
        self.offset += frames;
    }

    /// To be called once the plugin has got everything.
    pub fn clear(&mut self) {
        self.events.clear();
        self.offset = 0;
    }

    /// To be called instead if the plugin was left alone in this block. Notes that would have begun
    /// are forgotten, because it is too late for them afterwards. The ends of older ones wait.
    pub fn postpone(&mut self) {
        let Self { events, held, .. } = self;
        for index in 0..events.len() {
            let Some(NoteEvent {
                id,
                change: NoteChange::On { .. },
                ..
            }) = events.get(index).copied()
            else {
                continue;
            };
            held.retain(|(_, held)| *held != id);
            // Marks its end as well, which is to be forgotten together with it.
            for event in events.iter_mut().filter(|event| event.id == id) {
                event.change = NoteChange::On { velocity: 0.0 };
            }
        }
        events.retain(|event| event.change == NoteChange::Off);
        for event in events {
            event.offset = 0;
        }
        self.offset = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue() -> NoteQueue {
        NoteQueue::new(MAX_NOTE_EVENTS)
    }

    /// The offsets and pitches, with the velocity of those that begin.
    fn events(queue: &NoteQueue) -> Vec<(usize, u8, Option<f32>)> {
        let events = queue.events().iter();
        events
            .map(|event| match event.change {
                NoteChange::On { velocity } => (event.offset, event.pitch, Some(velocity)),
                NoteChange::Off => (event.offset, event.pitch, None),
            })
            .collect()
    }

    #[test]
    fn notes_get_the_frame_that_they_belong_to() {
        let mut queue = queue();
        queue.note_on(60, 127);
        queue.advance(10);
        queue.note_on(64, 0);
        queue.advance(5);
        queue.note_off(60);
        queue.advance(100);
        let expected = [(0, 60, Some(1.0)), (10, 64, Some(0.0)), (15, 60, None)];
        assert_eq!(events(&queue), expected);
        queue.clear();
        // From live input, before the next block.
        queue.note_off(64);
        assert_eq!(events(&queue), [(0, 64, None)]);
        // Nobody has begun these.
        queue.note_off(64);
        queue.note_off(1);
        assert_eq!(queue.events().len(), 1);
    }

    #[test]
    fn the_same_pitch_can_be_held_twice() {
        let mut queue = queue();
        queue.note_on(60, 100);
        queue.note_on(60, 100);
        queue.note_off(60);
        let ids = |queue: &NoteQueue| -> Vec<i32> { queue.events().iter().map(|e| e.id).collect() };
        // The one that began first.
        assert_eq!(ids(&queue), [0, 1, 0]);
        queue.clear();
        queue.note_on(62, 100);
        queue.clear();
        queue.all_notes_off();
        assert_eq!(ids(&queue), [2, 1]);
        queue.all_notes_off();
        assert_eq!(queue.events().len(), 2);
        // Never negative, however long it takes.
        queue.next_id = i32::MAX;
        queue.note_on(1, 1);
        queue.note_on(2, 1);
        assert_eq!(ids(&queue)[2..], [i32::MAX, 0]);
    }

    #[test]
    fn there_is_always_room_for_the_ends() {
        let mut queue = NoteQueue::new(16);
        for pitch in 0..100 {
            queue.note_on(pitch, 100);
        }
        let begun = queue.events().len();
        assert_eq!(begun, 8);
        queue.all_notes_off();
        assert_eq!(queue.events().len(), 2 * begun);
        // Many blocks in which nothing ends.
        queue.clear();
        for pitch in 0..100 {
            queue.note_on(pitch, 100);
            queue.clear();
        }
        queue.all_notes_off();
        assert_eq!(queue.events().len(), 15);
        assert_eq!(queue.events.capacity(), 16);
    }

    #[test]
    fn a_plugin_that_was_left_alone_misses_beginnings_but_no_ends() {
        let mut queue = queue();
        queue.note_on(60, 100);
        queue.clear();
        queue.advance(3);
        // Begins and ends, begins only, and ends only.
        queue.note_on(62, 100);
        queue.note_on(64, 100);
        queue.note_off(62);
        queue.note_off(60);
        queue.postpone();
        assert_eq!(events(&queue), [(0, 60, None)]);
        queue.postpone();
        assert_eq!(events(&queue), [(0, 60, None)]);
        queue.clear();
        queue.all_notes_off();
        assert!(queue.events().is_empty());
    }
}
