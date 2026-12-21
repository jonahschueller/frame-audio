//! Realtime-safe DSP building blocks. Nothing in here allocates or locks.

/// Slider floor: at or below this level the signal is treated as muted.
pub const MIN_DB: f32 = -60.0;

pub fn db_to_gain(db: f32) -> f32 {
    if db <= MIN_DB {
        0.0
    } else {
        10f32.powf(db / 20.0)
    }
}

pub fn gain_to_db(gain: f32) -> f32 {
    if gain <= 0.0 {
        f32::NEG_INFINITY
    } else {
        20.0 * gain.log10()
    }
}

/// One-pole coefficient for a time constant of `ms` milliseconds.
fn coeff(sample_rate: f32, ms: f32) -> f32 {
    (-1.0 / (ms * 0.001 * sample_rate)).exp()
}

/// A gain that glides towards its target to avoid zipper noise when the
/// volume changes.
pub struct SmoothedGain {
    current: f32,
    coeff: f32,
}

impl SmoothedGain {
    pub fn new(sample_rate: f32, initial: f32) -> Self {
        Self {
            current: initial,
            coeff: coeff(sample_rate, 20.0),
        }
    }

    #[inline]
    pub fn next(&mut self, target: f32) -> f32 {
        self.current = target + self.coeff * (self.current - target);
        self.current
    }
}

/// Stereo-linked peak limiter: instant attack, exponential release, and a
/// final clamp so the output never exceeds the ceiling.
///
/// It has no lookahead, so very fast transients are shaped by the instant
/// attack rather than anticipated. Adding a short lookahead delay is the
/// natural next step if this becomes audible.
pub struct Limiter {
    ceiling: f32,
    envelope: f32,
    release: f32,
}

impl Limiter {
    pub fn new(sample_rate: f32, ceiling_db: f32) -> Self {
        Self {
            ceiling: db_to_gain(ceiling_db),
            envelope: 0.0,
            release: coeff(sample_rate, 150.0),
        }
    }

    pub fn set_ceiling_db(&mut self, ceiling_db: f32) {
        self.ceiling = db_to_gain(ceiling_db);
    }

    /// Current gain reduction, in dB (0 when idle, negative when limiting).
    pub fn reduction_db(&self) -> f32 {
        if self.envelope > self.ceiling {
            gain_to_db(self.ceiling / self.envelope)
        } else {
            0.0
        }
    }

    /// Processes one interleaved frame in place.
    #[inline]
    pub fn process_frame(&mut self, frame: &mut [f32]) {
        let peak = frame.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        self.envelope = if peak > self.envelope {
            peak
        } else {
            peak + self.release * (self.envelope - peak)
        };
        let gain = if self.envelope > self.ceiling {
            self.ceiling / self.envelope
        } else {
            1.0
        };
        for s in frame {
            *s = (*s * gain).clamp(-self.ceiling, self.ceiling);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn db_roundtrip() {
        assert!((db_to_gain(-6.0) - 0.501).abs() < 0.001);
        assert_eq!(db_to_gain(MIN_DB), 0.0);
        assert!((gain_to_db(db_to_gain(-12.0)) + 12.0).abs() < 1e-4);
    }

    #[test]
    fn limiter_never_exceeds_ceiling() {
        let mut lim = Limiter::new(48_000.0, -1.0);
        let ceiling = db_to_gain(-1.0);
        for i in 0..48_000 {
            let x = 4.0 * (i as f32 * 0.05).sin();
            let mut frame = [x, -x];
            lim.process_frame(&mut frame);
            assert!(frame.iter().all(|s| s.abs() <= ceiling + 1e-6));
        }
        assert!(lim.reduction_db() < 0.0);
    }

    #[test]
    fn limiter_leaves_quiet_signal_untouched() {
        let mut lim = Limiter::new(48_000.0, -1.0);
        for i in 0..4_800 {
            let x = 0.5 * (i as f32 * 0.05).sin();
            let mut frame = [x, x];
            lim.process_frame(&mut frame);
            assert_eq!(frame, [x, x]);
        }
    }

    #[test]
    fn smoothed_gain_converges() {
        let mut g = SmoothedGain::new(48_000.0, 0.0);
        let mut v = 0.0;
        for _ in 0..48_000 {
            v = g.next(1.0);
        }
        assert!((v - 1.0).abs() < 1e-4);
    }
}
