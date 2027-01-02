//! Which beat the sound belongs to that is somewhere on its way through the mixer.
//!
//! Plugins delay the sound, so behind them, it is not that of the playhead any more. Automation has to follow the
//! sound: a fade-out at a beat has to begin with what is played at that beat, no matter how late that gets to
//! the fader. So the clock remembers where the playhead was, including jumps and loops, for longer than anything
//! can be delayed by.
//!
//! Time is counted in frames here, and goes on whether playback runs or not.

use crate::arrangement::samples_to_beats;

use super::{Segments, Transport};

/// Enough for the shortest loop in the fastest tempo, if the delay is as long as it can be. Otherwise, automation
/// behind plugins with a latency would not be exact.
const MAX_STRETCHES: usize = 32;

/// A time in which the playhead did not jump.
#[derive(Debug, Clone, Copy, Default)]
struct Stretch {
    from: u64,
    position: usize,
    playing: bool,
    /// Whether playback has started here, or the playhead has been moved, as opposed to the loop.
    jumped: bool,
}

/// A block as seen from a place in the mixer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct BlockTime {
    /// The beats at the beginning and at the end. `None` where nothing was being played.
    pub start: Option<f64>,
    pub end: Option<f64>,
    /// Whether the block does not continue the previous one: playback has just started, or the
    /// playhead has been moved.
    pub jumped: bool,
}

#[derive(Debug, Clone)]
pub(super) struct Clock {
    bpm: f64,
    sample_rate: u32,
    /// When the current block begins, and how long it is.
    now: u64,
    frames: usize,
    /// Goes around. The newest one is at `newest`.
    stretches: [Stretch; MAX_STRETCHES],
    newest: usize,
}

/// None of this but [`new`](Self::new) allocates, and nothing panics.
impl Clock {
    pub fn new(bpm: f64, sample_rate: u32) -> Self {
        Self {
            bpm,
            sample_rate,
            // Nothing can be delayed to before zero.
            now: u64::from(u32::MAX),
            frames: 0,
            stretches: [Stretch::default(); MAX_STRETCHES],
            newest: 0,
        }
    }

    /// Goes on with the time of another one, but not with its tempo.
    pub fn take_over(&mut self, old: &Self) {
        *self = Self {
            bpm: self.bpm,
            sample_rate: self.sample_rate,
            ..*old
        };
    }

    /// To be called before each block, which consists of these `segments` if it is played.
    pub fn begin_block(&mut self, transport: Transport, segments: Segments, frames: usize) {
        self.now += self.frames as u64;
        self.frames = frames;
        let last = self.newest();
        if !transport.playing {
            if last.playing {
                self.push(Stretch {
                    from: self.now,
                    ..Stretch::default()
                });
            }
            return;
        }
        // At the end of a loop, that is one further than what is played.
        let mut jumped = last.position_at(self.now) != Some(transport.position);
        for segment in segments {
            let from = self.now + segment.offset as u64;
            if jumped || self.newest().position_at(from) != Some(segment.start) {
                self.push(Stretch {
                    from,
                    position: segment.start,
                    playing: true,
                    jumped,
                });
            }
            jumped = false;
        }
    }

    fn newest(&self) -> Stretch {
        self.stretches.get(self.newest).copied().unwrap_or_default()
    }

    fn push(&mut self, stretch: Stretch) {
        self.newest = (self.newest + 1) % MAX_STRETCHES;
        if let Some(place) = self.stretches.get_mut(self.newest) {
            *place = stretch;
        }
    }

    /// The stretch that a time belongs to, or the oldest one that is known.
    fn stretch_at(&self, time: u64) -> Stretch {
        let mut found = Stretch::default();
        for back in 0..MAX_STRETCHES {
            let index = (self.newest + MAX_STRETCHES - back) % MAX_STRETCHES;
            found = self.stretches.get(index).copied().unwrap_or_default();
            if found.from <= time {
                break;
            }
        }
        found
    }

    /// The current block where the sound is late by `delay` frames.
    pub fn block(&self, delay: usize) -> BlockTime {
        let start = self.now.saturating_sub(delay as u64);
        let first = self.stretch_at(start);
        // That of the last frame, and one further. The next one may be somewhere else.
        let last = (start + self.frames as u64).saturating_sub(1);
        let end = self.stretch_at(last).position_at(last);
        BlockTime {
            start: first.position_at(start).map(|at| self.beat(at)),
            end: end.map(|at| self.beat(at + 1)),
            jumped: first.jumped && first.from == start,
        }
    }

    /// Whether anything was being played in the current block, where the sound is late by `delay` frames.
    pub fn is_playing(&self, delay: usize) -> bool {
        let BlockTime { start, end, .. } = self.block(delay);
        start.is_some() || end.is_some()
    }

    /// The beat at a frame of the current block, where the sound is late by `delay` frames. `None` if nothing
    /// was being played.
    pub fn beat_at(&self, offset: usize, delay: usize) -> Option<f64> {
        let time = (self.now + offset as u64).saturating_sub(delay as u64);
        let position = self.stretch_at(time).position_at(time)?;
        Some(self.beat(position))
    }

    /// The same for the end of what comes before this frame. That is another beat if the loop starts over.
    pub fn beat_before(&self, offset: usize, delay: usize) -> Option<f64> {
        let time = (self.now + offset as u64).saturating_sub(delay as u64 + 1);
        let position = self.stretch_at(time).position_at(time)?;
        Some(self.beat(position + 1))
    }

    fn beat(&self, position: usize) -> f64 {
        samples_to_beats(position, self.bpm, self.sample_rate)
    }
}

impl Stretch {
    /// Where the playhead was, or `None` if it did not move.
    fn position_at(&self, time: u64) -> Option<usize> {
        let passed = usize::try_from(time.saturating_sub(self.from)).unwrap_or(usize::MAX);
        self.playing.then(|| self.position.saturating_add(passed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// At 120 bpm, a beat has 4 samples.
    const RATE: u32 = 8;

    fn play(clock: &mut Clock, position: usize, frames: usize, loop_range: Option<(usize, usize)>) {
        let transport = Transport {
            position,
            playing: true,
            looping: loop_range.is_some(),
        };
        let segments = Segments {
            position,
            offset: 0,
            remaining: frames,
            loop_range,
        };
        clock.begin_block(transport, segments, frames);
    }

    fn pause(clock: &mut Clock, position: usize, frames: usize) {
        let transport = Transport {
            position,
            playing: false,
            looping: false,
        };
        let segments = Segments {
            position,
            offset: 0,
            remaining: 0,
            loop_range: None,
        };
        clock.begin_block(transport, segments, frames);
    }

    /// The samples at the beginning and the end, and whether there was a jump.
    fn block(clock: &Clock, delay: usize) -> (Option<f64>, Option<f64>, bool) {
        let BlockTime { start, end, jumped } = clock.block(delay);
        let samples = |beat: Option<f64>| beat.map(|beat| (beat * 4.0).round());
        (samples(start), samples(end), jumped)
    }

    #[test]
    fn a_delay_looks_back() {
        let mut clock = Clock::new(120.0, RATE);
        pause(&mut clock, 100, 10);
        assert_eq!(block(&clock, 0), (None, None, false));
        assert!(!clock.is_playing(0) && clock.beat_at(3, 0).is_none());
        play(&mut clock, 100, 10, None);
        assert_eq!(block(&clock, 0), (Some(100.0), Some(110.0), true));
        // Further behind, nothing was played at first.
        assert_eq!(block(&clock, 4), (None, Some(106.0), false));
        assert_eq!(block(&clock, 10), (None, None, false));
        play(&mut clock, 110, 10, None);
        assert_eq!(block(&clock, 0), (Some(110.0), Some(120.0), false));
        assert_eq!(block(&clock, 4), (Some(106.0), Some(116.0), false));
        assert_eq!(block(&clock, 10), (Some(100.0), Some(110.0), true));
        // After a stop, the rest still comes.
        pause(&mut clock, 0, 10);
        assert_eq!(block(&clock, 0), (None, None, false));
        assert_eq!(block(&clock, 3), (Some(117.0), None, false));
        assert_eq!(block(&clock, 1_000_000), (None, None, false));
    }

    #[test]
    fn jumps_and_loops_are_remembered() {
        let mut clock = Clock::new(120.0, RATE);
        play(&mut clock, 0, 10, None);
        play(&mut clock, 500, 10, None);
        assert_eq!(block(&clock, 0), (Some(500.0), Some(510.0), true));
        assert_eq!(block(&clock, 5), (Some(5.0), Some(505.0), false));
        // At single frames, with the jump in the middle.
        let beats = |offset| [clock.beat_before(offset, 5), clock.beat_at(offset, 5)];
        let samples = |offset| beats(offset).map(|beat| (beat.unwrap() * 4.0).round());
        assert_eq!(samples(4), [9.0, 9.0]);
        assert_eq!(samples(5), [10.0, 500.0]);
        assert_eq!(samples(6), [501.0, 501.0]);
        // The loop is no jump, neither within a block nor between two.
        let looped = Some((500, 520));
        play(&mut clock, 510, 10, looped);
        assert_eq!(block(&clock, 0), (Some(510.0), Some(520.0), false));
        play(&mut clock, 520, 30, looped);
        assert_eq!(block(&clock, 0), (Some(500.0), Some(510.0), false));
        assert_eq!(block(&clock, 5), (Some(515.0), Some(505.0), false));
        // Starting again at the same place is one.
        pause(&mut clock, 510, 1);
        play(&mut clock, 510, 1, None);
        assert_eq!(block(&clock, 0), (Some(510.0), Some(511.0), true));
    }

    #[test]
    fn there_is_no_end_to_short_loops() {
        let mut clock = Clock::new(120.0, RATE);
        play(&mut clock, 0, 1_000, Some((0, 2)));
        assert_eq!(block(&clock, 0), (Some(0.0), Some(2.0), false));
        let mut next = Clock::new(60.0, RATE);
        next.take_over(&clock);
        // Goes on, but in another tempo.
        play(&mut next, 2, 2, Some((0, 2)));
        assert_eq!(next.block(0).end, Some(0.25));
    }

    #[test]
    fn blocks_without_frames_do_no_harm() {
        let mut clock = Clock::new(120.0, RATE);
        play(&mut clock, 7, 0, None);
        play(&mut clock, 7, 4, None);
        assert_eq!(block(&clock, 0).1, Some(11.0));
    }
}
