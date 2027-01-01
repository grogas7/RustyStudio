//! Keeps the audio thread away from a plugin while the control thread saves its state.
//!
//! Many plugins cannot cope with being asked for their state while they are processing audio.
//! So they are left alone for a moment. The two halves of a plugin share a [`Suspension`], and
//! this is what happens:
//!
//! ```text
//!  control thread                          audio thread, once per block
//!  ──────────────                          ────────────────────────────
//!  suspend: wanted = true ───────────────▶ processes one last block, which fades out
//!                                          silence, quiet_blocks = 1
//!  is_suspended ◀───────────────────────── silence, quiet_blocks = 2
//!  saves the state, however long it takes  silence ...
//!  resume: wanted = false ───────────────▶ processes a block, which fades in
//! ```
//!
//! A block that is counted has not touched the plugin, and there is only one audio thread. So
//! once a block is counted, all processing that began before it has ended, and none begins until
//! the control thread allows it. It takes two blocks because the first one may be left over from
//! a suspension that has just ended.
//!
//! The audio thread only reads and writes atomics that exist from the start. It does not
//! allocate, lock or wait for anything. If the control thread does not come back, the plugin
//! stays silent, and that is all.
//!
//! The same way, the audio thread hands over the values that the user has set for parameters
//! which follow automation at the moment. The state of the plugin does not have them: it has the
//! automated ones.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::automation::MAX_AUTOMATION_LANES;

/// See the [module](self).
pub(super) struct Suspension {
    wanted: AtomicBool,
    quiet_blocks: AtomicU32,
    /// The number of valid entries in `manual`.
    manual_count: AtomicUsize,
    /// The ID of a parameter, and the bits of its value.
    manual: Vec<(AtomicU32, AtomicU64)>,
}

/// How many blocks without the plugin are proof that it is not in use.
const ENOUGH_BLOCKS: u32 = 2;

impl Suspension {
    pub fn new() -> Self {
        let empty = || (AtomicU32::new(0), AtomicU64::new(0));
        Self {
            wanted: AtomicBool::new(false),
            quiet_blocks: AtomicU32::new(0),
            manual_count: AtomicUsize::new(0),
            manual: std::iter::repeat_with(empty)
                .take(MAX_AUTOMATION_LANES)
                .collect(),
        }
    }

    // For the control thread.

    pub fn suspend(&self) {
        self.quiet_blocks.store(0, Ordering::Release);
        self.wanted.store(true, Ordering::Release);
    }

    pub fn is_suspended(&self) -> bool {
        self.wanted.load(Ordering::Acquire)
            && self.quiet_blocks.load(Ordering::Acquire) >= ENOUGH_BLOCKS
    }

    pub fn resume(&self) {
        self.wanted.store(false, Ordering::Release);
    }

    /// The values that the user has set for parameters that follow automation, with the IDs of
    /// the parameters. Only valid while suspended.
    pub fn manual_values(&self) -> Vec<(u32, f64)> {
        let count = self.manual_count.load(Ordering::Acquire);
        let values = self.manual.iter().take(count);
        values
            .map(|(id, bits)| {
                let value = f64::from_bits(bits.load(Ordering::Acquire));
                (id.load(Ordering::Acquire), value)
            })
            .collect()
    }

    // For the audio thread.

    pub fn is_wanted(&self) -> bool {
        self.wanted.load(Ordering::Acquire)
    }

    /// To be called for every block that leaves the plugin alone.
    pub fn count_block(&self) {
        // Never gets anywhere near its limit, and would only start over.
        self.quiet_blocks.fetch_add(1, Ordering::AcqRel);
    }

    /// To be called before the first of these blocks.
    pub fn set_manual_values(&self, values: impl Iterator<Item = (u32, f64)>) {
        let mut count = 0;
        for ((id, bits), (param_id, value)) in self.manual.iter().zip(values) {
            id.store(param_id, Ordering::Release);
            bits.store(value.to_bits(), Ordering::Release);
            count += 1;
        }
        self.manual_count.store(count, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_takes_two_blocks() {
        let suspension = Suspension::new();
        assert!(!suspension.is_wanted() && !suspension.is_suspended());
        suspension.suspend();
        assert!(suspension.is_wanted() && !suspension.is_suspended());
        suspension.count_block();
        assert!(!suspension.is_suspended());
        suspension.count_block();
        assert!(suspension.is_suspended());
        suspension.resume();
        assert!(!suspension.is_suspended());
        // The blocks from before do not count.
        suspension.suspend();
        assert!(!suspension.is_suspended());
    }

    #[test]
    fn manual_values_are_handed_over() {
        let suspension = Suspension::new();
        suspension.set_manual_values([(7, 0.5), (9, -3.0)].into_iter());
        assert_eq!(suspension.manual_values(), [(7, 0.5), (9, -3.0)]);
        // No more than there can be at once.
        suspension.set_manual_values((0..1_000).map(|id| (id, 0.0)));
        assert_eq!(suspension.manual_values().len(), MAX_AUTOMATION_LANES);
        suspension.set_manual_values(std::iter::empty());
        assert!(suspension.manual_values().is_empty());
    }
}
