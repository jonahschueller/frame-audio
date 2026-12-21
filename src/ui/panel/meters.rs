//! Meter ballistics: what the meters show, given the peaks the engine
//! measured since the last UI tick.

use crate::audio::MeterReading;
use crate::audio::dsp::{MIN_DB, gain_to_db};

/// How fast a meter falls, per tick (30 Hz): 30 dB/s.
const FALL_DB: f32 = 1.0;
/// How long a peak marker holds before it falls, in ticks (1.5 s).
const PEAK_HOLD_TICKS: u32 = 45;
/// How fast the gain reduction meter returns to 0, per tick.
const REDUCTION_RECOVERY_DB: f32 = 0.6;

/// Displayed levels in dB, floored at [`MIN_DB`].
pub struct MeterDisplay {
    pub input: f32,
    /// Output levels (left, right).
    pub output: [f32; 2],
    /// Peak hold markers (left, right).
    pub hold: [f32; 2],
    hold_age: [u32; 2],
    /// Limiter gain reduction (0 or negative).
    pub reduction: f32,
}

impl Default for MeterDisplay {
    fn default() -> Self {
        Self { input: MIN_DB, output: [MIN_DB; 2], hold: [MIN_DB; 2], hold_age: [0; 2], reduction: 0.0 }
    }
}

impl MeterDisplay {
    /// Plausible levels of a live route, for snapshots.
    pub fn demo() -> Self {
        Self { input: -14.0, output: [-9.5, -11.0], hold: [-4.5, -7.0], hold_age: [0; 2], reduction: -2.4 }
    }

    /// Advances one tick: meters jump up to new peaks and fall slowly.
    pub fn push(&mut self, reading: &MeterReading) {
        self.input = to_db(reading.input_peak).max(self.input - FALL_DB);
        for (channel, &peak) in reading.output_peaks.iter().enumerate() {
            self.push_output(channel, to_db(peak));
        }
        self.push_reduction(reading.limiter_reduction_db);
    }

    /// The louder output channel.
    pub fn output_level(&self) -> f32 {
        self.output[0].max(self.output[1])
    }

    fn push_output(&mut self, channel: usize, db: f32) {
        self.output[channel] = db.max(self.output[channel] - FALL_DB);
        if db >= self.hold[channel] {
            self.hold[channel] = db;
            self.hold_age[channel] = 0;
            return;
        }
        self.hold_age[channel] += 1;
        if self.hold_age[channel] > PEAK_HOLD_TICKS {
            self.hold[channel] = (self.hold[channel] - FALL_DB).max(self.output[channel]);
        }
    }

    /// More reduction shows immediately; less recovers gradually.
    fn push_reduction(&mut self, db: f32) {
        self.reduction = if db < self.reduction { db } else { (self.reduction + REDUCTION_RECOVERY_DB).min(0.0) };
    }
}

fn to_db(peak: f32) -> f32 {
    gain_to_db(peak).max(MIN_DB)
}
