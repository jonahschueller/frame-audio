//! Keeps two devices with independent clocks in step.
//!
//! No two clocks run at exactly the same speed, so the audio buffered between
//! the devices slowly grows or shrinks. [`DriftControl`] watches that level
//! and says how much faster or slower to read to hold it steady. Corrections
//! are a tiny fraction of a percent, far below an audible pitch change.

use std::f64::consts::PI;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Speed change limit. Real clocks differ by far less; 0.2 % is 3.5 cents.
const MAX_CORRECTION: f64 = 0.002;
/// How briskly the level returns to its target, in radians per second. Slow,
/// so that the speed glides and irregular callbacks don't disturb it.
const RESPONSE: f64 = 2.0 * PI * 0.05;
/// Smoothing of the measured level, in seconds.
const SMOOTHING: f64 = 0.3;

/// A proportional-integral controller: the integral learns the difference
/// between the clocks, the proportional part corrects the remaining error.
pub struct DriftControl {
    input_rate: f64,
    smoothed_error: f64,
    /// The learned clock difference.
    learned: f64,
}

impl DriftControl {
    pub fn new(input_rate: u32) -> Self {
        Self { input_rate: input_rate as f64, smoothed_error: 0.0, learned: 0.0 }
    }

    /// Starts over from the target level, keeping what was learned about the
    /// clocks.
    pub fn restart(&mut self) {
        self.smoothed_error = 0.0;
    }

    /// Takes how many input frames too many are buffered and the seconds
    /// since the last call; returns the relative speed change.
    pub fn update(&mut self, error: f64, seconds: f64) -> f64 {
        self.smoothed_error += (error - self.smoothed_error) * (seconds / SMOOTHING).min(1.0);
        let error = self.smoothed_error / self.input_rate;
        self.learned = (self.learned + RESPONSE * RESPONSE * error * seconds).clamp(-MAX_CORRECTION, MAX_CORRECTION);
        (self.learned + 2.0 * RESPONSE * error).clamp(-MAX_CORRECTION, MAX_CORRECTION)
    }
}

/// When the input callback last ran, shared with the output callback. Input
/// arrives in blocks; the time since the last one tells how far along the
/// next one is, which makes the level measurable more finely than in blocks.
#[derive(Default)]
pub struct InputClock(AtomicU64);

impl InputClock {
    /// Call before adding the block to the buffer, so that a concurrent
    /// reader can only underestimate the level.
    pub fn record(&self, now_nanos: u64) {
        self.0.store(now_nanos, Relaxed);
    }

    pub fn seconds_since(&self, now_nanos: u64) -> f64 {
        now_nanos.saturating_sub(self.0.load(Relaxed)) as f64 * 1e-9
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn learns_the_clock_difference() {
        for drift in [-300e-6, 300e-6] {
            let (mut control, mut level, mut speed) = (DriftControl::new(48_000), 0.0, 0.0);
            let block = 128.0 / 48_000.0;
            for _ in 0..(60.0 / block) as usize {
                level += (drift - speed) * 48_000.0 * block;
                assert!(f64::abs(level) < 30.0, "level strayed to {level}");
                speed = control.update(level, block);
            }
            assert!((speed - drift).abs() < 1e-6, "speed {speed}");
            assert!(level.abs() < 0.1, "level {level}");
        }
    }

    #[test]
    fn never_exceeds_the_speed_limit() {
        let mut control = DriftControl::new(48_000);
        for _ in 0..100_000 {
            assert!(control.update(1e6, 0.003).abs() <= MAX_CORRECTION);
        }
    }
}
