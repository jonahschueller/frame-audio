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

#[cfg(test)]
mod tests {
    use super::super::engine::target_frames;
    use super::*;

    const RATE: u32 = 48_000;
    /// One step of the test ramp, small enough to stay below full scale and
    /// exact in `f32` for 2^24 frames.
    const STEP: f32 = 1.0 / (1 << 24) as f32;
    /// How late the system may run a simulated input callback, in frames
    /// (1.3 ms).
    const MAX_DELAY: u32 = 64;

    struct Rig {
        input: InputCallback,
        output: OutputCallback,
        controls: Arc<MixControls>,
        meters: Arc<LevelMeters>,
    }

    impl Rig {
        /// A route at 0 dB without limiter, so samples pass unchanged.
        fn new(selection: &[u16], inputs: usize, outputs: usize, target_frames: usize, capacity_frames: usize) -> Self {
            let channels = ChannelMap::new(selection, inputs, outputs).unwrap();
            let controls = MixControls::new(0.0, false, -1.0);
            let meters = Arc::new(LevelMeters::default());
            let (producer, consumer) = rtrb::RingBuffer::new(capacity_frames * channels.routed_channels);
            Self {
                input: InputCallback::new(producer, channels.clone(), meters.clone()),
                output: OutputCallback::new(consumer, channels, RATE, target_frames, controls.clone(), meters.clone()),
                controls,
                meters,
            }
        }

        /// Runs one output callback on a silent buffer, as cpal does.
        fn pull(&mut self, samples: usize) -> Vec<f32> {
            let mut data = vec![0.0; samples];
            self.output.process(&mut data);
            data
        }
    }

    #[test]
    fn routes_the_selected_pair_to_the_first_outputs() {
        let mut rig = Rig::new(&[2, 3], 4, 4, 2, 16);
        rig.input.process(&[0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8]);
        assert_eq!(rig.pull(8), [0.3, 0.4, 0.0, 0.0, 0.7, 0.8, 0.0, 0.0]);
        let reading = rig.meters.take();
        assert_eq!(reading.input_peak, 0.8);
        assert_eq!(reading.output_peaks, [0.7, 0.8]);
    }

    #[test]
    fn routes_mono_to_both_outputs() {
        let mut rig = Rig::new(&[1], 2, 2, 2, 16);
        rig.input.process(&[0.1, 0.2, 0.3, 0.4]);
        assert_eq!(rig.pull(4), [0.2, 0.2, 0.4, 0.4]);
    }

    #[test]
    fn mono_output_meters_both_sides() {
        let mut rig = Rig::new(&[0], 1, 1, 2, 16);
        rig.input.process(&[0.25, -0.5]);
        assert_eq!(rig.pull(2), [0.25, -0.5]);
        assert_eq!(rig.meters.take().output_peaks, [0.5, 0.5]);
    }

    #[test]
    fn stays_silent_until_primed() {
        let mut rig = Rig::new(&[0], 1, 1, 4, 16);
        rig.input.process(&[0.5; 3]);
        assert_eq!(rig.pull(2), [0.0; 2]);
        rig.input.process(&[0.5]);
        assert_eq!(rig.pull(2), [0.5; 2]);
        assert_eq!(rig.meters.take().underruns, 0);
    }

    #[test]
    fn underrun_is_counted_once_and_primes_again() {
        let mut rig = Rig::new(&[0], 1, 1, 4, 16);
        rig.input.process(&[0.5; 4]);
        assert_eq!(rig.pull(6), [0.5, 0.5, 0.5, 0.5, 0.0, 0.0]);
        rig.input.process(&[0.5; 3]);
        assert_eq!(rig.pull(2), [0.0; 2]);
        rig.input.process(&[0.5]);
        assert_eq!(rig.pull(2), [0.5; 2]);
        assert_eq!(rig.meters.take().underruns, 1);
    }

    #[test]
    fn overrun_keeps_whole_frames() {
        let mut rig = Rig::new(&[0, 1], 2, 2, 2, 2);
        rig.input.process(&[0.1, 0.2, 0.3, 0.4, 0.5, 0.6]);
        assert_eq!(rig.pull(4), [0.1, 0.2, 0.3, 0.4]);
        assert_eq!(rig.meters.take().overruns, 1);
    }

    #[test]
    fn limiter_applies_only_when_enabled() {
        let mut rig = Rig::new(&[0], 1, 1, 1, 16);
        rig.input.process(&[2.0]);
        assert_eq!(rig.pull(1), [2.0]);
        assert_eq!(rig.meters.take().limiter_reduction_db, 0.0);
        rig.controls.set_limiter_enabled(true);
        rig.input.process(&[2.0]);
        assert!(rig.pull(1)[0] <= db_to_gain(-1.0));
        assert!(rig.meters.take().limiter_reduction_db < 0.0);
    }

    // --- Two devices on independent clocks ----------------------------------

    struct Simulation {
        input_buffer: usize,
        output_buffer: usize,
        /// How much faster the input clock runs, in parts per million.
        input_ppm: f64,
        seconds: f64,
    }

    /// What a listener would notice after playback has started.
    #[derive(Debug, Default)]
    struct Heard {
        /// Times the output went silent.
        gaps: u32,
        silent_frames: u32,
        /// Times the signal jumped ahead without going silent.
        skips: u32,
        max_buffered_frames: usize,
        underruns: u64,
        overruns: u64,
    }

    impl Simulation {
        /// Calls both callbacks in the order their clocks dictate. The input
        /// is a ramp rising one [`STEP`] per frame, so gaps show as zeros and
        /// skips as larger steps.
        fn run(&self) -> Heard {
            let target = target_frames(Some(self.input_buffer as u32), Some(self.output_buffer as u32));
            let mut rig = Rig::new(&[0], 1, 1, target, RATE as usize / 2);
            let input_period = self.input_buffer as f64 / (1.0 + self.input_ppm * 1e-6);
            let output_period = self.output_buffer as f64;
            let end = self.seconds * RATE as f64;
            // Offset the clocks, so that callbacks don't start out coinciding.
            let (mut next_input, mut next_output) = (0.0, output_period * 0.37);

            let mut heard = Heard::default();
            let mut ramp = 0u32;
            let mut delay = 0u32;
            let mut previous = 0.0f32;
            let mut started = false;
            while next_output < end {
                if next_input + f64::from(delay) <= next_output {
                    let data: Vec<f32> = (0..self.input_buffer as u32).map(|i| (ramp + i + 1) as f32 * STEP).collect();
                    ramp += self.input_buffer as u32;
                    rig.input.process(&data);
                    next_input += input_period;
                    // Any fixed, irregular sequence will do.
                    delay = (delay * 37 + 11) % (MAX_DELAY + 1);
                    heard.max_buffered_frames = heard.max_buffered_frames.max(rig.output.buffered_frames());
                    continue;
                }
                for sample in rig.pull(self.output_buffer) {
                    if sample == 0.0 {
                        heard.gaps += u32::from(started && previous != 0.0);
                        heard.silent_frames += u32::from(started);
                    } else {
                        heard.skips += u32::from(previous != 0.0 && sample - previous > 2.0 * STEP);
                        started = true;
                    }
                    previous = sample;
                }
                next_output += output_period;
            }
            assert!(started, "nothing was played");
            let reading = rig.meters.take();
            Heard { underruns: reading.underruns, overruns: reading.overruns, ..heard }
        }
    }

    #[test]
    fn equal_clocks_play_without_interruption() {
        for (input_buffer, output_buffer) in [(128, 128), (1024, 128), (128, 1024), (480, 512)] {
            let heard = Simulation { input_buffer, output_buffer, input_ppm: 0.0, seconds: 20.0 }.run();
            assert_eq!(
                (heard.gaps, heard.skips, heard.overruns),
                (0, 0, 0),
                "{input_buffer} in, {output_buffer} out: {heard:?}"
            );
        }
    }

    /// Current behavior: the buffer runs dry, plays silence, and recovers.
    #[test]
    fn slow_input_causes_short_gaps() {
        let heard = Simulation { input_buffer: 128, output_buffer: 128, input_ppm: -500.0, seconds: 60.0 }.run();
        assert!(heard.gaps > 0, "{heard:?}");
        assert_eq!(u64::from(heard.gaps), heard.underruns, "{heard:?}");
        assert!(heard.silent_frames <= heard.gaps * 3 * 128, "{heard:?}");
    }

    /// Current behavior: latency builds up to the drift limit, then the
    /// excess is skipped.
    #[test]
    fn fast_input_skips_ahead_and_bounds_latency() {
        let heard = Simulation { input_buffer: 128, output_buffer: 128, input_ppm: 500.0, seconds: 60.0 }.run();
        assert!(heard.skips > 0, "{heard:?}");
        assert_eq!((heard.gaps, heard.overruns), (0, 0), "{heard:?}");
        assert!(heard.max_buffered_frames <= 256 * DRIFT_LIMIT + 128, "{heard:?}");
    }

    /// The goal for the adaptive resampler, at a realistic clock mismatch. Run
    /// it with `cargo test -- --ignored` to see how far off we are; it
    /// replaces the two tests above once it passes.
    #[test]
    #[ignore = "needs the adaptive resampler"]
    fn drifting_clocks_play_without_interruption() {
        let runs = [-100.0, 100.0]
            .map(|input_ppm| Simulation { input_buffer: 128, output_buffer: 128, input_ppm, seconds: 200.0 }.run());
        assert!(runs.iter().all(|heard| heard.gaps == 0 && heard.skips == 0), "{runs:#?}");
    }
}
