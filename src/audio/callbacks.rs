//! The two realtime callbacks of a route. They share samples through a
//! lock-free ring buffer and never allocate or lock.

use std::sync::Arc;

use rtrb::{Consumer, Producer};

use super::dsp::{Limiter, SmoothedGain, db_to_gain};
use super::params::{LevelMeters, MixControls};
use super::setup::{ChannelMap, MAX_ROUTE_CHANNELS};

/// Copies the selected input channels into the ring buffer.
pub struct InputCallback {
    ring: Producer<f32>,
    channels: ChannelMap,
    meters: Arc<LevelMeters>,
}

impl InputCallback {
    pub fn new(ring: Producer<f32>, channels: ChannelMap, meters: Arc<LevelMeters>) -> Self {
        Self { ring, channels, meters }
    }

    pub fn process(&mut self, data: &[f32]) {
        let mut peak = 0.0f32;
        for frame in data.chunks_exact(self.channels.input_channels) {
            if self.ring.slots() < self.channels.routed_channels {
                self.meters.count_overrun();
                break;
            }
            for sample in self.channels.routed(frame) {
                peak = peak.max(sample.abs());
                let _ = self.ring.push(sample);
            }
        }
        self.meters.record_input(peak);
    }
}

/// Reads routed frames from the ring buffer, applies level and limiter, and
/// writes them to the first output channels.
///
/// The input and output devices run on independent clocks, so the amount of
/// buffered audio drifts. The callback keeps it near `target_frames`: it
/// stays silent until that much has accumulated (at startup and after an
/// underrun) and skips ahead when too much latency has built up.
pub struct OutputCallback {
    ring: Consumer<f32>,
    channels: ChannelMap,
    target_frames: usize,
    primed: bool,
    gain: SmoothedGain,
    limiter: Limiter,
    controls: Arc<MixControls>,
    meters: Arc<LevelMeters>,
}

/// Skip ahead once the buffer holds this many times the target latency.
const DRIFT_LIMIT: usize = 4;

impl OutputCallback {
    pub fn new(
        ring: Consumer<f32>,
        channels: ChannelMap,
        sample_rate: u32,
        target_frames: usize,
        controls: Arc<MixControls>,
        meters: Arc<LevelMeters>,
    ) -> Self {
        let rate = sample_rate as f32;
        Self {
            ring,
            channels,
            target_frames,
            primed: false,
            gain: SmoothedGain::new(rate, db_to_gain(controls.volume_db())),
            limiter: Limiter::new(rate, controls.limiter_ceiling_db()),
            controls,
            meters,
        }
    }

    pub fn process(&mut self, data: &mut [f32]) {
        if !self.prime() {
            return; // `data` is pre-filled with silence.
        }
        self.skip_excess_latency();
        let limit = self.controls.limiter_enabled();
        self.limiter.set_ceiling_db(self.controls.limiter_ceiling_db());

        let (peaks, underrun) = self.render(data, limit);

        if underrun {
            self.meters.count_underrun();
            self.primed = false;
        }
        let reduction = if limit { self.limiter.reduction_db() } else { 0.0 };
        self.meters.record_output(peaks, reduction);
    }

    fn buffered_frames(&self) -> usize {
        self.ring.slots() / self.channels.routed_channels
    }

    /// Whether enough audio is buffered to play.
    fn prime(&mut self) -> bool {
        self.primed = self.primed || self.buffered_frames() >= self.target_frames;
        self.primed
    }

    /// Drops buffered audio down to the target when clock drift has let too
    /// much accumulate.
    fn skip_excess_latency(&mut self) {
        let buffered = self.buffered_frames();
        if buffered <= self.target_frames * DRIFT_LIMIT {
            return;
        }
        let excess = (buffered - self.target_frames) * self.channels.routed_channels;
        if let Ok(chunk) = self.ring.read_chunk(excess) {
            chunk.commit_all();
        }
    }

    /// Fills `data` and returns the output peaks (left, right) and whether
    /// the buffer ran dry.
    fn render(&mut self, data: &mut [f32], limit: bool) -> ([f32; 2], bool) {
        let target_gain = db_to_gain(self.controls.volume_db());
        let routed_channels = self.channels.routed_channels;
        let mut peaks = [0.0f32; 2];
        let mut underrun = false;

        for out in data.chunks_exact_mut(self.channels.output_channels) {
            let gain = self.gain.next(target_gain);
            let mut frame = [0.0f32; MAX_ROUTE_CHANNELS];
            let frame = &mut frame[..routed_channels];
            underrun |= !self.read_frame(frame, gain);
            if limit {
                self.limiter.process_frame(frame);
            }
            for (k, (o, &s)) in out.iter_mut().zip(frame.iter()).enumerate() {
                *o = s;
                peaks[k] = peaks[k].max(s.abs());
            }
        }

        if routed_channels == 1 {
            peaks[1] = peaks[0];
        }
        (peaks, underrun)
    }

    /// Reads one routed frame scaled by `gain`; returns false (leaving
    /// silence) if the buffer doesn't hold a whole frame.
    fn read_frame(&mut self, frame: &mut [f32], gain: f32) -> bool {
        if self.ring.slots() < frame.len() {
            return false;
        }
        for s in frame.iter_mut() {
            *s = self.ring.pop().unwrap_or(0.0) * gain;
        }
        true
    }
}
