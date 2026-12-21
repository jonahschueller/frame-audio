//! Lock-free values exchanged between the UI thread and the audio callbacks.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};

/// An `f32` that can be read and written from the audio thread without locks.
#[derive(Default)]
pub struct AtomicF32(AtomicU32);

impl AtomicF32 {
    pub fn new(v: f32) -> Self {
        Self(AtomicU32::new(v.to_bits()))
    }

    pub fn load(&self) -> f32 {
        f32::from_bits(self.0.load(Relaxed))
    }

    pub fn store(&self, v: f32) {
        self.0.store(v.to_bits(), Relaxed)
    }

    /// Raises the stored value to `v` if `v` is larger.
    pub fn fetch_max(&self, v: f32) {
        let _ = self.0.fetch_update(Relaxed, Relaxed, |old| (v > f32::from_bits(old)).then_some(v.to_bits()));
    }

    /// Returns the value and resets it to 0.
    pub fn take(&self) -> f32 {
        f32::from_bits(self.0.swap(0, Relaxed))
    }
}

/// Settings the user changes while a route is running. The UI writes them,
/// the output callback reads them. They outlive any single engine, so a
/// device switch keeps the current level and limiter settings.
pub struct MixControls {
    volume_db: AtomicF32,
    limiter_enabled: AtomicBool,
    limiter_ceiling_db: AtomicF32,
}

impl MixControls {
    pub fn new(volume_db: f32, limiter_enabled: bool, limiter_ceiling_db: f32) -> Arc<Self> {
        Arc::new(Self {
            volume_db: AtomicF32::new(volume_db),
            limiter_enabled: AtomicBool::new(limiter_enabled),
            limiter_ceiling_db: AtomicF32::new(limiter_ceiling_db),
        })
    }

    pub fn volume_db(&self) -> f32 {
        self.volume_db.load()
    }

    pub fn set_volume_db(&self, db: f32) {
        self.volume_db.store(db);
    }

    pub fn limiter_enabled(&self) -> bool {
        self.limiter_enabled.load(Relaxed)
    }

    pub fn set_limiter_enabled(&self, on: bool) {
        self.limiter_enabled.store(on, Relaxed);
    }

    pub fn limiter_ceiling_db(&self) -> f32 {
        self.limiter_ceiling_db.load()
    }

    pub fn set_limiter_ceiling_db(&self, db: f32) {
        self.limiter_ceiling_db.store(db);
    }
}

/// Levels and counters the audio callbacks publish for display.
#[derive(Default)]
pub struct LevelMeters {
    input_peak: AtomicF32,
    /// Output peaks of the routed channels (left, right; equal for mono).
    output_peaks: [AtomicF32; 2],
    limiter_reduction_db: AtomicF32,
    underruns: AtomicU64,
    overruns: AtomicU64,
    xruns: AtomicU64,
}

/// What the meters measured since the previous [`LevelMeters::take`].
#[derive(Clone, Copy, Debug, Default)]
pub struct MeterReading {
    /// Linear peak of the selected input channels.
    pub input_peak: f32,
    /// Linear output peaks (left, right).
    pub output_peaks: [f32; 2],
    /// Current limiter gain reduction in dB (0 or negative).
    pub limiter_reduction_db: f32,
    /// Total output callbacks that ran out of samples.
    pub underruns: u64,
    /// Total input callbacks that found the ring buffer full.
    pub overruns: u64,
    /// Total glitches the audio system reported (a callback took too long).
    pub xruns: u64,
}

impl LevelMeters {
    /// Returns the peaks since the last call (resetting them) and the
    /// current reduction and counters.
    pub fn take(&self) -> MeterReading {
        MeterReading {
            input_peak: self.input_peak.take(),
            output_peaks: [self.output_peaks[0].take(), self.output_peaks[1].take()],
            limiter_reduction_db: self.limiter_reduction_db.load(),
            underruns: self.underruns.load(Relaxed),
            overruns: self.overruns.load(Relaxed),
            xruns: self.xruns.load(Relaxed),
        }
    }

    pub(super) fn record_input(&self, peak: f32) {
        self.input_peak.fetch_max(peak);
    }

    pub(super) fn record_output(&self, peaks: [f32; 2], limiter_reduction_db: f32) {
        self.output_peaks[0].fetch_max(peaks[0]);
        self.output_peaks[1].fetch_max(peaks[1]);
        self.limiter_reduction_db.store(limiter_reduction_db);
    }

    pub(super) fn count_underrun(&self) {
        self.underruns.fetch_add(1, Relaxed);
    }

    pub(super) fn count_overrun(&self) {
        self.overruns.fetch_add(1, Relaxed);
    }

    pub(super) fn count_xrun(&self) {
        self.xruns.fetch_add(1, Relaxed);
    }
}
