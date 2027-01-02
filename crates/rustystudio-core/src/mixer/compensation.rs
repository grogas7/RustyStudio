//! Compensation for the latency of plugins, so that everything arrives at the master at the same time.
//!
//! A plugin that looks ahead or works on blocks of its own gives its sound back later. Without doing anything
//! about it, a track with such a plugin would lag behind all others. So everything else has to wait for it.
//!
//! # The latency of each path
//!
//! All numbers are in samples. An effect that is bypassed counts like any other, see below.
//!
//! - `T(t)`, a track up to its fader: the latency of its instrument and of all of its effects, one after the
//!   other.
//! - `B(b)`, a bus: that of all of its effects.
//! - `A(b)`, when the sends arrive at a bus: the largest `T(t)` of all tracks that send to it. All of them wait for
//!   the last one, so the effects of a bus get a sum whose parts fit together.
//! - A track reaches the master after `T(t)`, and through a bus after `A(b) + B(b)`. The master itself adds nothing.
//! - `L`, the total: the largest of all of these. At most [`max_compensation`].
//!
//! Whether a track is muted or a send is turned off does not matter, or turning it on would interrupt the
//! sound. A bus that nothing leads to does not count.
//!
//! # Where the sound waits
//!
//! ```text
//!                      ┌─ wait L − T(t) ───────────────────────────────────────────▶ master
//!  track, after fader ─┤
//!                      └─ wait A(b) − T(t) ─▶ send level ─▶ bus ─ wait L − A(b) − B(b) ─▶ master
//! ```
//!
//! The sums are the same on both ways: `T(t) + (L − T(t)) = L`, and
//! `T(t) + (A(b) − T(t)) + B(b) + (L − A(b) − B(b)) = L`. None of the waits is negative, because `A(b)` and `L` are
//! the largest ones. If `L` had to be limited, the paths that take longer than that do not wait at all and
//! arrive too late, but all others still fit together.
//!
//! Sends are taken after the fader and the pan, as ever. Their own wait is another place in the same
//! [`DelayLine`]: a track writes its sound to a single one, and each of its [`Tap`]s reads it with a delay of its
//! own. A bus has a line with one tap.
//!
//! **A bypassed effect** lets its input through, with the same delay that it has itself. So turning it on and
//! off changes no latency, and both sounds fit together while one fades into the other.
//!
//! # What outlives a snapshot
//!
//! The sound that waits belongs to the audio thread, like the processors of plugins. Each snapshot brings empty
//! lines with enough room, and when it is swapped in, [`DelayLine::take_over`] moves the memory of the old ones
//! over. So faders, edits and all other changes interrupt nothing, and nothing is allocated. Only if `L` has
//! grown so much that the old memory is too small, what is in it is copied.
//!
//! # When latencies change
//!
//! Loading or unloading a plugin, or a plugin itself, can change them while playing. Each way would click in its
//! own manner: the track because its sound goes on somewhere else, and all others because they
//! have to wait longer or shorter. So this takes a moment:
//!
//! 1. The paths whose own plugins are about to change [fade out](Tap::close) within one block, still with the old
//!    snapshot. That one is replaced after that.
//! 2. All others go on with their old delays until everything new has reached the lines, which is after `L`. So
//!    there is no gap in them.
//! 3. All taps change to their new delays at the same time, with a fade of [`FADE_SECONDS`]. What was silent
//!    fades in.
//!
//! Until a bus has worked off what was sent to it before, which takes `L` at most, its sound does not fit
//! exactly.

use super::MAX_BLOCK_FRAMES;

/// The most that is made up for. Further delays would make the program feel broken, and take a lot of memory.
pub const MAX_COMPENSATION_MS: u32 = 250;

/// How long the change from one delay to another takes.
pub(super) const FADE_SECONDS: f32 = 0.01;

/// The same in samples.
pub fn max_compensation(sample_rate: u32) -> usize {
    (u64::from(sample_rate) * u64::from(MAX_COMPENSATION_MS) / 1_000) as usize
}

/// The latencies of all paths, see the [module](self).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Paths {
    /// `L`.
    pub total: usize,
    /// What `L` would be without the limit.
    pub longest: usize,
    /// `A(b)` for each bus, limited in the same way.
    pub arrivals: Vec<usize>,
}

impl Paths {
    /// `tracks` have their `T(t)` and the buses that they send to, and `buses` are the `B(b)`.
    pub fn new(tracks: &[(usize, Vec<usize>)], buses: &[usize], max: usize) -> Self {
        let mut arrivals: Vec<Option<usize>> = vec![None; buses.len()];
        let mut longest = 0;
        for (latency, sends) in tracks {
            longest = longest.max(*latency);
            for bus in sends {
                if let Some(arrival) = arrivals.get_mut(*bus) {
                    *arrival = (*arrival).max(Some(*latency));
                }
            }
        }
        for (arrival, latency) in arrivals.iter().zip(buses) {
            if let Some(arrival) = arrival {
                longest = longest.max(arrival.saturating_add(*latency));
            }
        }
        let limited = |arrival: Option<usize>| arrival.unwrap_or(0).min(max);
        Self {
            total: longest.min(max),
            longest,
            arrivals: arrivals.into_iter().map(limited).collect(),
        }
    }
}

/// The last moments of a sound in stereo. Except for [`new`](Self::new), all of this is for the audio thread: it
/// does not allocate, free, lock or panic.
#[derive(Default)]
pub(super) struct DelayLine {
    /// Goes around. The length is a power of two, or zero if nothing has to wait.
    frames: Vec<[f32; 2]>,
    /// Where the current block begins, and where the next one does.
    start: usize,
    next: usize,
}

impl DelayLine {
    /// Has room for a delay of up to `max` in addition to a block. This takes up to 128 KB at 48 kHz.
    pub fn new(max: usize) -> Self {
        let length = match max {
            0 => 0,
            max => (max + MAX_BLOCK_FRAMES).next_power_of_two(),
        };
        Self {
            frames: vec![[0.0; 2]; length],
            ..Self::default()
        }
    }

    /// Goes on by a block.
    pub fn write(&mut self, block: &[[f32; 2]]) {
        self.start = self.next;
        let Some(mask) = self.frames.len().checked_sub(1) else {
            return;
        };
        for frame in block {
            if let Some(place) = self.frames.get_mut(self.next) {
                *place = *frame;
            }
            self.next = (self.next + 1) & mask;
        }
    }

    /// The longest delay that there is room for.
    pub fn max_delay(&self) -> usize {
        self.frames.len().saturating_sub(MAX_BLOCK_FRAMES)
    }

    /// The sound that belongs to a frame of the current `block`, with a delay.
    pub fn at(&self, block: &[[f32; 2]], frame: usize, delay: usize) -> [f32; 2] {
        let found = match self.frames.len().checked_sub(1) {
            None => block.get(frame),
            Some(mask) => {
                let place = self.start.wrapping_add(frame).wrapping_sub(delay) & mask;
                self.frames.get(place)
            }
        };
        found.copied().unwrap_or_default()
    }

    /// Goes on with what is in `old`. If this one needs no memory, it only keeps that while there still is a
    /// tap that `reads` it.
    pub fn take_over(&mut self, old: &mut Self, reads: bool) {
        let Some(old_mask) = old.frames.len().checked_sub(1) else {
            return;
        };
        if old.frames.len() >= self.frames.len() {
            if reads || !self.frames.is_empty() {
                std::mem::swap(self, old);
            }
            return;
        }
        let mask = self.frames.len().saturating_sub(1);
        for back in 1..=old.frames.len() {
            let from = old.frames.get(old.next.wrapping_sub(back) & old_mask);
            let to = self.frames.get_mut(self.next.wrapping_sub(back) & mask);
            if let (Some(to), Some(from)) = (to, from) {
                *to = *from;
            }
        }
    }

    #[cfg(test)]
    pub fn capacity(&self) -> usize {
        self.frames.len()
    }

    /// Where the memory is.
    #[cfg(test)]
    pub fn frames(&self) -> *const [f32; 2] {
        self.frames.as_ptr()
    }
}

/// When taps may change their delays. See the [module](self).
#[derive(Debug, Clone, Copy)]
pub(super) struct Timing {
    /// The frame of the block from which on everything is there, or beyond its end.
    pub ready: usize,
    /// The length of a fade in frames.
    pub fade: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Silence,
    Delayed(usize),
}

/// A place where a [`DelayLine`] is read. Like that, it is for the audio thread.
#[derive(Debug, Clone, Copy)]
pub(super) struct Tap {
    from: Source,
    /// The delay to change to, or the same one.
    to: usize,
    /// The delay after that. Only another one if it has changed again in the meantime.
    target: usize,
    /// How much of the change is done, in frames.
    faded: usize,
    closing: Closing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Closing {
    Open,
    /// Fades out within the next block.
    Now,
    Closed,
}

impl Tap {
    pub fn new(delay: usize) -> Self {
        Self {
            from: Source::Delayed(delay),
            to: delay,
            target: delay,
            faded: 0,
            closing: Closing::Open,
        }
    }

    /// Whether it goes on without a change.
    pub fn is_settled(&self) -> bool {
        self.from == Source::Delayed(self.to) && self.to == self.target
    }

    /// Whether anything waits, or is about to.
    pub fn waits(&self) -> bool {
        !self.is_settled() || self.to > 0
    }

    /// Begins in silence, and fades in as soon as everything is there.
    pub fn hold(&mut self) {
        self.from = Source::Silence;
        self.faded = 0;
    }

    /// Fades out within the next block, and is silent from then on. Returns whether it is already.
    pub fn close(&mut self) -> bool {
        if self.closing == Closing::Open {
            self.closing = Closing::Now;
        }
        self.closing == Closing::Closed
    }

    /// Goes on where `old` is, and changes to its own delay from there. If the sound is a `new` one, it
    /// begins in silence. Returns whether there is anything to change.
    pub fn take_over(&mut self, old: &Self, new: bool) -> bool {
        let has_changed = new || self.target != old.target;
        *self = Self {
            target: self.target,
            closing: Closing::Open,
            ..*old
        };
        if new || old.closing == Closing::Closed {
            self.hold();
        }
        if self.faded == 0 {
            self.to = self.target;
        }
        has_changed
    }

    /// Calls `put` with the sound for each frame of the current `block`, which is already in the `line`. It is
    /// not called where nothing can be heard.
    pub fn read(
        &mut self,
        line: &DelayLine,
        block: &[[f32; 2]],
        timing: Timing,
        mut put: impl FnMut(usize, [f32; 2]),
    ) {
        let frames = block.len();
        if self.closing == Closing::Closed {
            return;
        }
        if self.closing == Closing::Open && self.is_settled() {
            for frame in 0..frames {
                put(frame, line.at(block, frame, self.to));
            }
            return;
        }
        // What has begun goes on, even if something new has to get ready.
        let ready = if self.faded > 0 { 0 } else { timing.ready };
        let step = 1.0 / timing.fade.max(1) as f32;
        for frame in 0..frames {
            let done = match frame.checked_sub(ready) {
                Some(passed) => ((self.faded + passed + 1) as f32 * step).min(1.0),
                None => 0.0,
            };
            let level = match self.closing {
                Closing::Now => 1.0 - (frame + 1) as f32 / frames as f32,
                _ => 1.0,
            };
            let mut sides = [0.0; 2];
            if let Source::Delayed(delay) = self.from {
                sides = line.at(block, frame, delay);
            }
            let next = line.at(block, frame, self.to);
            for (side, next) in sides.iter_mut().zip(next) {
                *side = (*side + (next - *side) * done) * level;
            }
            put(frame, sides);
        }
        self.faded += frames.saturating_sub(ready);
        if self.faded >= timing.fade.max(1) {
            self.from = Source::Delayed(self.to);
            self.to = self.target;
            self.faded = 0;
        }
        if self.closing == Closing::Now && frames > 0 {
            self.closing = Closing::Closed;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Timing = Timing { ready: 0, fade: 4 };

    #[test]
    fn the_longest_path_decides() {
        // The second track sends to the bus, which has a latency itself.
        let tracks = [(10, vec![]), (30, vec![0]), (5, vec![0, 1]), (0, vec![1])];
        let paths = Paths::new(&tracks, &[25, 7, 1_000], 250);
        assert_eq!(paths.arrivals, [30, 5, 0]);
        // Nothing leads to the third bus, so its latency does not count.
        assert_eq!((paths.total, paths.longest), (55, 55));
        // Each way adds up to the same.
        for (latency, sends) in &tracks {
            assert_eq!(latency + (paths.total - latency), 55);
            for bus in sends {
                let arrival = paths.arrivals[*bus];
                let bus_latency = [25, 7][*bus];
                let waits = (arrival - latency) + (paths.total - arrival - bus_latency);
                assert_eq!(latency + bus_latency + waits, 55);
            }
        }
        assert_eq!(Paths::new(&[], &[], 250), Paths::default());
        assert_eq!(Paths::new(&[(0, vec![9])], &[], 250).total, 0);
    }

    #[test]
    fn the_total_is_limited() {
        let paths = Paths::new(&[(300, vec![0]), (100, vec![])], &[usize::MAX], 250);
        assert_eq!((paths.total, paths.longest), (250, usize::MAX));
        assert_eq!(paths.arrivals, [250]);
        assert_eq!(max_compensation(48_000), 12_000);
        assert_eq!(max_compensation(u32::MAX), 1_073_741_823);
    }

    /// Frames that count up from a number, with the negative one on the right.
    fn count(from: usize, frames: usize) -> Vec<[f32; 2]> {
        let frames = from..from + frames;
        frames.map(|n| [n as f32, -(n as f32)]).collect()
    }

    /// The left side of the next block.
    fn read(tap: &mut Tap, line: &mut DelayLine, block: &[[f32; 2]], timing: Timing) -> Vec<f32> {
        let mut out = vec![0.0; block.len()];
        line.write(block);
        tap.read(line, block, timing, |frame, [left, right]| {
            assert_eq!(left, -right);
            out[frame] = left;
        });
        out
    }

    #[test]
    fn sound_comes_back_after_the_delay() {
        for delay in [0, 1, 3, 700, 1_024] {
            let (mut line, mut tap) = (DelayLine::new(delay), Tap::new(delay));
            assert!(delay == 0 || line.capacity() >= delay + MAX_BLOCK_FRAMES);
            let mut from = 10_000;
            // Blocks of any length, often enough to go around.
            for frames in [1, 700, 0, 64, 1_024, 3].into_iter().cycle().take(40) {
                let out = read(&mut tap, &mut line, &count(from, frames), NOW);
                let expected = (from..from + frames).map(|n| match n - delay {
                    n if n >= 10_000 => n as f32,
                    _ => 0.0,
                });
                assert_eq!(out, expected.collect::<Vec<_>>(), "{delay} {frames}");
                from += frames;
            }
        }
        // Without a delay, it takes no memory.
        assert_eq!(DelayLine::new(0).capacity(), 0);
    }

    #[test]
    fn another_snapshot_goes_on_with_the_sound_that_waits() {
        for new_max in [5, 2_000, 9_000] {
            let (mut line, mut tap) = (DelayLine::new(5), Tap::new(5));
            read(&mut tap, &mut line, &count(100, 300), NOW);
            let (mut next_line, mut next) = (DelayLine::new(new_max), Tap::new(5));
            assert!(!next.take_over(&tap, false));
            next_line.take_over(&mut line, next.waits());
            assert!(next_line.capacity() > new_max);
            let out = read(&mut next, &mut next_line, &count(400, 3), NOW);
            assert_eq!(out, [395.0, 396.0, 397.0], "{new_max}");
        }
    }

    #[test]
    fn a_change_of_the_delay_is_a_fade_once_everything_is_there() {
        let (mut line, tap) = (DelayLine::default(), Tap::new(0));
        let (mut next_line, mut next) = (DelayLine::new(8), Tap::new(8));
        assert!(next.take_over(&tap, false));
        next_line.take_over(&mut line, next.waits());
        // Goes on as before until then.
        let timing = |ready| Timing { ready, fade: 4 };
        let out = read(&mut next, &mut next_line, &count(100, 8), timing(8));
        assert_eq!(out, (100..108).map(|n| n as f32).collect::<Vec<_>>());
        // From 8 later to 8 earlier, in steps of a quarter.
        let out = read(&mut next, &mut next_line, &count(108, 6), timing(2));
        assert_eq!(out, [108.0, 109.0, 108.0, 107.0, 106.0, 105.0]);
        assert!(next.is_settled());
        assert_eq!(
            read(&mut next, &mut next_line, &count(114, 2), timing(0)),
            [106.0, 107.0]
        );

        // Back again, when nobody needs the memory any more after the fade.
        let mut last = Tap::new(0);
        assert!(last.take_over(&next, false) && last.waits());
        let mut last_line = DelayLine::new(0);
        last_line.take_over(&mut next_line, last.waits());
        let out = read(&mut last, &mut last_line, &count(116, 5), timing(0));
        assert_eq!(out, [110.0, 113.0, 116.0, 119.0, 120.0]);
        let mut unused = DelayLine::new(0);
        unused.take_over(&mut last_line, last.waits());
        assert_eq!(unused.capacity(), 0);
    }

    /// It finishes what it has begun, and then does the next one.
    #[test]
    fn delays_can_change_again_in_the_middle_of_a_fade() {
        let mut line = DelayLine::new(16);
        let mut tap = Tap::new(0);
        read(&mut tap, &mut line, &[[1.0, -1.0]; 32], NOW);
        let mut next = Tap::new(8);
        next.take_over(&tap, false);
        read(&mut next, &mut line, &[[1.0, -1.0]; 2], NOW);
        let mut last = Tap::new(16);
        assert!(last.take_over(&next, false));
        assert_eq!((last.to, last.target, last.faded), (8, 16, 2));
        // The other half does not wait, but the next change does.
        let out = read(
            &mut last,
            &mut line,
            &[[1.0, -1.0]; 4],
            Timing { ready: 4, fade: 4 },
        );
        assert_eq!(out, [1.0; 4]);
        assert_eq!((last.from, last.to), (Source::Delayed(8), 16));
        read(&mut last, &mut line, &[[1.0, -1.0]; 4], NOW);
        assert!(last.is_settled() && last.to == 16);
    }

    #[test]
    fn a_path_can_be_closed_and_begins_in_silence() {
        let (mut line, mut tap) = (DelayLine::default(), Tap::new(0));
        let block = [[1.0, -1.0]; 4];
        assert!(!tap.close());
        assert!(read(&mut tap, &mut line, &[], NOW).is_empty());
        assert_eq!(
            read(&mut tap, &mut line, &block, NOW),
            [0.75, 0.5, 0.25, 0.0]
        );
        assert!(tap.close());
        assert_eq!(read(&mut tap, &mut line, &block, NOW), [0.0; 4]);

        let mut next = Tap::new(0);
        assert!(next.take_over(&tap, true));
        let timing = Timing { ready: 2, fade: 4 };
        assert_eq!(
            read(&mut next, &mut line, &block, timing),
            [0.0, 0.0, 0.25, 0.5]
        );
        assert_eq!(
            read(&mut next, &mut line, &block, NOW),
            [0.75, 1.0, 1.0, 1.0]
        );
        assert!(next.is_settled() && !next.waits());
    }
}
