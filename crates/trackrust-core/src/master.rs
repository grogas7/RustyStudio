//! The end of the signal path: what all tracks add up to goes through the master gain and a
//! limiter.
//!
//! The limiter is there for safety only. It keeps loud mixes from clipping and does nothing
//! below its ceiling. It reacts in the very same sample, without looking ahead, so strong
//! peaks are distorted a little. That makes it no tool for mastering, which would take a
//! limiter with lookahead. That one is out of scope for 0.1.

use serde_derive::{Deserialize, Serialize};

use crate::arrangement::MAX_GAIN;

/// The loudest sample that the limiter lets through: -0.5 dBFS.
pub const LIMITER_CEILING: f32 = 0.944_060_9;

/// The time constant with which the limiter returns to normal after a peak.
const RELEASE_SECONDS: f32 = 0.05;

/// The settings of the master, which are part of the arrangement.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Master {
    /// A factor: 1 leaves the level unchanged. From 0 to [`MAX_GAIN`].
    pub gain: f32,
    pub limiter: bool,
}

impl Default for Master {
    fn default() -> Self {
        Self {
            gain: 1.0,
            limiter: false,
        }
    }
}

impl Master {
    /// Limits `gain` to the valid range.
    pub fn set_gain(&mut self, gain: f32) {
        if gain.is_finite() {
            self.gain = gain.clamp(0.0, MAX_GAIN);
        }
    }
}

/// Applies the [`Master`] settings on the audio thread.
///
/// It is a plain value without any heap memory, and part of the snapshot that is rendered.
/// What has to go on without a break when a new snapshot arrives is carried over with
/// [`take_over`](Self::take_over).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MasterChain {
    /// The gain at the end of the last block.
    gain: f32,
    /// The gain to reach with the next block.
    target_gain: f32,
    limiter: bool,
    /// The factor by which the limiter turns down the sound at the moment.
    reduction: f32,
    /// Which part of the way back to 1 it goes with every frame.
    release: f32,
    levels: [f32; 2],
    /// The strongest reduction in the last block.
    lowest_reduction: f32,
}

impl MasterChain {
    pub fn new(master: Master, sample_rate: u32) -> Self {
        let release_frames = RELEASE_SECONDS * sample_rate.max(1) as f32;
        Self {
            gain: master.gain,
            target_gain: master.gain,
            limiter: master.limiter,
            reduction: 1.0,
            release: 1.0 - (-1.0 / release_frames).exp(),
            levels: [0.0; 2],
            lowest_reduction: 1.0,
        }
    }

    /// Continues where another one left off, with the settings of this one.
    pub fn take_over(&mut self, previous: &Self) {
        self.gain = previous.gain;
        self.reduction = previous.reduction;
        self.levels = previous.levels;
        self.lowest_reduction = previous.lowest_reduction;
    }

    /// The gain to reach with the next block, in place of the one that the user has set.
    pub fn set_target_gain(&mut self, gain: f32) {
        self.target_gain = gain;
    }

    /// The gain to begin the next block with. Any other than before is heard as a click, unless
    /// the sound begins anew as well.
    pub fn start_at_gain(&mut self, gain: f32) {
        self.gain = gain;
    }

    /// Processes a block of interleaved stereo in place. `level_fall` is how much of a
    /// displayed level is lost during the block.
    ///
    /// Runs on the audio thread: it does not allocate, lock, perform I/O or panic. The result
    /// only depends on the input and the state.
    pub fn process(&mut self, block: &mut [f32], level_fall: f32) {
        let (frames, _) = block.as_chunks_mut::<2>();
        // A sudden change of the gain would be heard as a click.
        let step = (self.target_gain - self.gain) / frames.len().max(1) as f32;
        let mut peaks = [0.0_f32; 2];
        self.lowest_reduction = 1.0;
        for frame in frames {
            self.gain += step;
            for sample in frame.iter_mut() {
                *sample *= self.gain;
            }
            self.limit(frame);
            for (peak, sample) in peaks.iter_mut().zip(frame.iter()) {
                *peak = peak.max(sample.abs());
            }
        }
        self.gain = self.target_gain;
        for (level, peak) in self.levels.iter_mut().zip(peaks) {
            *level = peak.max(*level - level_fall);
        }
    }

    /// Turns down both sides by the same factor, so that the stereo image stays in place: at
    /// once if a sample goes beyond the ceiling, and gradually back.
    ///
    /// After the limiter has been turned off, it still finishes that way back.
    fn limit(&mut self, frame: &mut [f32; 2]) {
        self.reduction += (1.0 - self.reduction) * self.release;
        if self.limiter {
            // Not a number, or infinite: only a failing plugin does that.
            for sample in frame.iter_mut().filter(|sample| !sample.is_finite()) {
                *sample = 0.0;
            }
            let [left, right] = *frame;
            let peak = left.abs().max(right.abs());
            if peak * self.reduction > LIMITER_CEILING {
                self.reduction = LIMITER_CEILING / peak;
            }
        }
        for sample in frame.iter_mut() {
            *sample *= self.reduction;
            if self.limiter {
                // The factor is rounded, which could leave the result a tiny bit too high.
                *sample = sample.clamp(-LIMITER_CEILING, LIMITER_CEILING);
            }
        }
        self.lowest_reduction = self.lowest_reduction.min(self.reduction);
    }

    /// The levels of the left and right side, after the limiter.
    pub fn levels(&self) -> [f32; 2] {
        self.levels
    }

    /// By how many decibels the limiter has turned down the last block at most. Zero if it
    /// had nothing to do.
    pub fn gain_reduction_db(&self) -> f32 {
        // Without the `max`, 1 would become -0.
        (-20.0 * self.lowest_reduction.max(1e-6).log10()).max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    fn chain(gain: f32, limiter: bool) -> MasterChain {
        MasterChain::new(Master { gain, limiter }, RATE)
    }

    /// Processes frames with the same value on both sides.
    fn process(chain: &mut MasterChain, input: &[f32]) -> Vec<f32> {
        let mut block: Vec<f32> = input.iter().flat_map(|sample| [*sample; 2]).collect();
        chain.process(&mut block, 0.0);
        block.chunks(2).map(|frame| frame[0]).collect()
    }

    #[test]
    fn the_ceiling_is_half_a_decibel_below_full_scale() {
        assert!((20.0 * LIMITER_CEILING.log10() + 0.5).abs() < 1e-5);
    }

    #[test]
    fn leaves_everything_as_it_is_by_default() {
        let input = [0.1, -0.7, 2.5, 0.0];
        assert_eq!(process(&mut chain(1.0, false), &input), input);
        // The limiter does not touch what is below its ceiling.
        let quiet = [0.1, -0.944, 0.9, 0.0];
        let mut limited = chain(1.0, true);
        assert_eq!(process(&mut limited, &quiet), quiet);
        assert_eq!(limited.gain_reduction_db(), 0.0);
    }

    #[test]
    fn gain_changes_are_smooth() {
        let mut first = chain(1.0, false);
        assert_eq!(process(&mut first, &[1.0; 4]), [1.0; 4]);
        let mut second = chain(0.0, false);
        second.take_over(&first);
        assert_eq!(process(&mut second, &[1.0; 4]), [0.75, 0.5, 0.25, 0.0]);
        assert_eq!(process(&mut second, &[1.0; 4]), [0.0; 4]);

        let mut master = Master::default();
        master.set_gain(9.0);
        assert_eq!(master.gain, MAX_GAIN);
        master.set_gain(f32::NAN);
        assert_eq!(master.gain, MAX_GAIN);
    }

    #[test]
    fn nothing_gets_beyond_the_ceiling() {
        let mut limiter = chain(2.0, true);
        // Loud and quiet parts, single peaks, and every kind of wave in between.
        let input: Vec<f32> = (0..20_000)
            .map(|n| (n as f32 * 0.37).sin() * ((n as f32 * 0.0011).sin() * 4.0))
            .collect();
        for block in input.chunks(333) {
            for sample in process(&mut limiter, block) {
                assert!(sample.abs() <= LIMITER_CEILING, "{sample}");
            }
        }
    }

    #[test]
    fn attacks_at_once_and_releases_gradually() {
        let mut limiter = chain(1.0, true);
        // The very first loud sample is at the ceiling already.
        let out = process(&mut limiter, &[0.1, 2.0]);
        assert_eq!(out[0], 0.1);
        assert!((out[1] - LIMITER_CEILING).abs() < 1e-6);
        let expected = -20.0 * (LIMITER_CEILING / 2.0).log10();
        assert!((limiter.gain_reduction_db() - expected).abs() < 1e-3);

        // After the time constant, a part of 1/e of the reduction is left.
        let start = LIMITER_CEILING / 2.0;
        let release = process(
            &mut limiter,
            &[0.1; (RATE as f32 * RELEASE_SECONDS) as usize],
        );
        assert!(release.windows(2).all(|pair| pair[0] <= pair[1]));
        let factor = release.last().unwrap() / 0.1;
        let expected = 1.0 - (1.0 - start) * (-1.0_f32).exp();
        assert!((factor - expected).abs() < 1e-3, "{factor}, {expected}");
        process(&mut limiter, &[0.1; RATE as usize]);
        process(&mut limiter, &[0.1]);
        assert!(limiter.gain_reduction_db() < 1e-3);
    }

    #[test]
    fn both_sides_are_turned_down_together() {
        let mut limiter = chain(1.0, true);
        let mut block = [2.0, 0.5];
        limiter.process(&mut block, 0.0);
        assert!((block[1] / block[0] - 0.25).abs() < 1e-6);
        assert_eq!(limiter.levels(), block);
    }

    #[test]
    fn turning_the_limiter_off_does_not_click() {
        let mut on = chain(1.0, true);
        process(&mut on, &[2.0; 100]);
        let mut off = chain(1.0, false);
        off.take_over(&on);
        let out = process(&mut off, &[0.5; 100]);
        let turned_down = 0.5 * LIMITER_CEILING / 2.0;
        assert!((out[0] - turned_down).abs() < 1e-3);
        assert!(out.windows(2).all(|pair| (pair[1] - pair[0]).abs() < 1e-3));
        // From then on, peaks pass.
        process(&mut off, &[0.0; RATE as usize]);
        assert!(process(&mut off, &[2.0])[0] > 1.99);
    }

    #[test]
    fn broken_samples_do_not_get_through() {
        let mut limiter = chain(1.0, true);
        let out = process(
            &mut limiter,
            &[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.25],
        );
        assert_eq!(out, [0.0, 0.0, 0.0, 0.25]);
    }

    #[test]
    fn levels_fall_slowly() {
        let mut chain = chain(1.0, false);
        let mut block = [0.8, 0.4, 0.1, 0.1];
        chain.process(&mut block, 0.25);
        assert_eq!(chain.levels(), [0.8, 0.4]);
        chain.process(&mut [0.0; 4], 0.25);
        let [left, right] = chain.levels();
        assert!((left - 0.55).abs() < 1e-6 && (right - 0.15).abs() < 1e-6);
    }
}
