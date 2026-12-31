//! A value that changes without a step.

/// A value that goes to another one on a straight line within a block.
#[derive(Debug, Clone, Copy)]
pub(super) struct Ramp {
    pub now: f64,
    pub target: f64,
    /// Per frame.
    pub step: f64,
    /// The frames that are left of the block.
    pub remaining: usize,
}

impl Ramp {
    pub fn new(value: f64) -> Self {
        Self {
            now: value,
            target: value,
            step: 0.0,
            remaining: 0,
        }
    }

    pub fn begin(&mut self, frames: usize) {
        self.remaining = if self.now == self.target { 0 } else { frames };
        self.step = (self.target - self.now) / frames.max(1) as f64;
    }

    pub fn next(&mut self) -> f64 {
        match self.remaining {
            0 => {}
            1 => (self.now, self.remaining) = (self.target, 0),
            _ => {
                self.now += self.step;
                self.remaining -= 1;
            }
        }
        self.now
    }

    pub fn is_moving(&self) -> bool {
        self.remaining > 0
    }
}
