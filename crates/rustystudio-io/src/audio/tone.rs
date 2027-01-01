//! The test tone of the latency measurement.

use std::f32::consts::TAU;

const TONE_HZ: f64 = 440.0;
const TONE_SECONDS: u32 = 2;
const TONE_AMPLITUDE: f32 = 0.2;

/// A 2-second 440 Hz sine.
pub(super) fn test_tone(sample_rate: u32) -> Vec<f32> {
    (0..sample_rate * TONE_SECONDS)
        .map(|n| {
            // Keep only the fraction of the current cycle, so precision does not
            // degrade over time.
            let cycles = f64::from(n) * TONE_HZ / f64::from(sample_rate);
            (cycles.fract() as f32 * TAU).sin() * TONE_AMPLITUDE
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lasts_two_seconds_at_any_rate() {
        for sample_rate in [8_000, 44_100] {
            let tone = test_tone(sample_rate);
            assert_eq!(tone.len(), sample_rate as usize * 2);
            let peak = tone.iter().fold(0.0_f32, |max, s| max.max(s.abs()));
            assert!((peak - TONE_AMPLITUDE).abs() < 0.01);
        }
    }
}
