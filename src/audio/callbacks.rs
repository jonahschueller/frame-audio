//! The two realtime callbacks of a route. They share samples through a
//! lock-free ring buffer and never allocate or lock.

use std::sync::Arc;

use rtrb::{Consumer, Producer};

use super::drift::{DriftControl, InputClock};
use super::dsp::{Limiter, SmoothedGain, db_to_gain};
use super::params::{LevelMeters, MixControls};
use super::resample::{Frame, Resampler};
use super::setup::{ChannelMap, Timing};

/// Copies the selected input channels into the ring buffer.
pub struct InputCallback {
    ring: Producer<f32>,
    channels: ChannelMap,
    clock: Arc<InputClock>,
    meters: Arc<LevelMeters>,
}

impl InputCallback {
    pub fn new(ring: Producer<f32>, channels: ChannelMap, clock: Arc<InputClock>, meters: Arc<LevelMeters>) -> Self {
        Self { ring, channels, clock, meters }
    }

    /// `now_nanos` is the current time on a clock shared by both callbacks.
    pub fn process(&mut self, data: &[f32], now_nanos: u64) {
        self.clock.record(now_nanos);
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

/// Reads routed frames from the ring buffer, resamples them to the output's
/// clock, applies level and limiter, and writes them to the first output
/// channels.
///
/// The input and output devices run on independent clocks, so the amount of
/// buffered audio would drift. [`DriftControl`] keeps it at the target by
/// reading marginally faster or slower. Interruptions are handled more
/// bluntly: the callback stays silent until the target has accumulated (at
/// startup and after an underrun) and skips ahead when far too much has.
pub struct OutputCallback {
    ring: Consumer<f32>,
    channels: ChannelMap,
    timing: Timing,
    clock: Arc<InputClock>,
    drift: DriftControl,
    resampler: Resampler,
    primed: bool,
    gain: SmoothedGain,
    limiter: Limiter,
    controls: Arc<MixControls>,
    meters: Arc<LevelMeters>,
}

/// Skip ahead once the buffer holds this many times the target latency.
const SKIP_LIMIT: f64 = 4.0;

impl OutputCallback {
    pub fn new(
        ring: Consumer<f32>,
        channels: ChannelMap,
        timing: Timing,
        clock: Arc<InputClock>,
        controls: Arc<MixControls>,
        meters: Arc<LevelMeters>,
    ) -> Self {
        let rate = timing.output_rate as f32;
        Self {
            ring,
            channels,
            clock,
            drift: DriftControl::new(timing.input_rate),
            resampler: Resampler::new(timing.input_rate, timing.output_rate),
            timing,
            primed: false,
            gain: SmoothedGain::new(rate, db_to_gain(controls.volume_db())),
            limiter: Limiter::new(rate, controls.limiter_ceiling_db()),
            controls,
            meters,
        }
    }

    /// `now_nanos` is the current time on a clock shared by both callbacks.
    pub fn process(&mut self, data: &mut [f32], now_nanos: u64) {
        let frames = data.len() / self.channels.output_channels;
        let target = self.timing.target_frames();
        if !self.primed && !self.prime(frames, now_nanos) {
            return; // `data` is pre-filled with silence.
        }
        if self.level(now_nanos) > target * SKIP_LIMIT {
            self.skip_to_target(now_nanos);
        }
        let seconds = frames as f64 / self.timing.output_rate as f64;
        let correction = self.drift.update(self.level(now_nanos) - target, seconds);
        let step = self.timing.ratio() * (1.0 + correction);

        let limit = self.controls.limiter_enabled();
        self.limiter.set_ceiling_db(self.controls.limiter_ceiling_db());
        let (peaks, underrun) = self.render(data, step, limit);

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

    /// Input frames on hand, including the part of the next block that the
    /// input device has recorded but not delivered yet.
    fn level(&self, now_nanos: u64) -> f64 {
        // Read the buffer first; see `InputClock::record`.
        let buffered = self.buffered_frames() as f64;
        let recording = self.clock.seconds_since(now_nanos) * self.timing.input_rate as f64;
        // Bounded, in case the input has stopped.
        buffered + recording.min(2.0 * self.timing.input_buffer as f64)
    }

    /// Starts playing, exactly at the target level, once enough audio is
    /// buffered. Returns whether it did.
    fn prime(&mut self, frames: usize, now_nanos: u64) -> bool {
        let excess = self.level(now_nanos) - self.timing.target_frames();
        let needed = self.resampler.frames_needed(frames, self.timing.ratio());
        if excess < 0.0 || self.buffered_frames() < needed + excess as usize {
            return false;
        }
        self.resampler.reset();
        self.skip_to_target(now_nanos);
        self.primed = true;
        true
    }

    /// Drops buffered audio beyond the target level.
    fn skip_to_target(&mut self, now_nanos: u64) {
        let excess = (self.level(now_nanos) - self.timing.target_frames()).max(0.0) as usize;
        let frames = excess.min(self.buffered_frames());
        if let Ok(chunk) = self.ring.read_chunk(frames * self.channels.routed_channels) {
            chunk.commit_all();
        }
        self.drift.restart();
    }

    /// Fills `data`, moving `step` input frames per output frame. Returns the
    /// output peaks (left, right) and whether the buffer ran dry.
    fn render(&mut self, data: &mut [f32], step: f64, limit: bool) -> ([f32; 2], bool) {
        let target_gain = db_to_gain(self.controls.volume_db());
        let routed_channels = self.channels.routed_channels;
        let mut peaks = [0.0f32; 2];
        let mut underrun = false;

        for out in data.chunks_exact_mut(self.channels.output_channels) {
            let gain = self.gain.next(target_gain);
            let mut frame = self.resampler.next(step, || {
                read_frame(&mut self.ring, routed_channels).unwrap_or_else(|| {
                    underrun = true;
                    [0.0; 2]
                })
            });
            let frame = &mut frame[..routed_channels];
            frame.iter_mut().for_each(|s| *s *= gain);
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
}

/// Reads one routed frame, if the buffer holds a whole one.
fn read_frame(ring: &mut Consumer<f32>, channels: usize) -> Option<Frame> {
    if ring.slots() < channels {
        return None;
    }
    let mut frame = [0.0; 2];
    for s in &mut frame[..channels] {
        *s = ring.pop().unwrap_or(0.0);
    }
    Some(frame)
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use super::*;

    const RATE: u32 = 48_000;
    /// Long enough to fill the resampler's filter.
    const SETTLE: usize = 256;

    struct Rig {
        input: InputCallback,
        output: OutputCallback,
        controls: Arc<MixControls>,
        meters: Arc<LevelMeters>,
    }

    impl Rig {
        /// A route at 0 dB without limiter.
        fn new(selection: &[u16], inputs: usize, outputs: usize, timing: Timing) -> Self {
            let channels = ChannelMap::new(selection, inputs, outputs).unwrap();
            let controls = MixControls::new(0.0, false, -1.0);
            let meters = Arc::new(LevelMeters::default());
            let clock = Arc::new(InputClock::default());
            let capacity = timing.input_rate as usize / 2 * channels.routed_channels;
            let (producer, consumer) = rtrb::RingBuffer::new(capacity);
            let input = InputCallback::new(producer, channels.clone(), clock.clone(), meters.clone());
            let output = OutputCallback::new(consumer, channels, timing, clock, controls.clone(), meters.clone());
            Self { input, output, controls, meters }
        }

        /// Records `count` copies of `frame`.
        fn push(&mut self, frame: &[f32], count: usize) {
            self.input.process(&frame.repeat(count), 0);
        }

        /// Runs one output callback on a silent buffer, as cpal does.
        fn pull(&mut self, frames: usize) -> Vec<f32> {
            let mut data = vec![0.0; frames * self.output.channels.output_channels];
            self.output.process(&mut data, 0);
            data
        }
    }

    fn timing(input_buffer: usize, output_buffer: usize) -> Timing {
        Timing { input_rate: RATE, output_rate: RATE, input_buffer, output_buffer }
    }

    /// Asserts that the last frame of `data` is `frame`.
    #[track_caller]
    fn assert_ends_with(data: &[f32], frame: &[f32]) {
        let last = &data[data.len() - frame.len()..];
        assert!(last.iter().zip(frame).all(|(a, b)| (a - b).abs() < 1e-4), "{last:?} is not {frame:?}");
    }

    #[test]
    fn routes_the_selected_pair_to_the_first_outputs() {
        let mut rig = Rig::new(&[2, 3], 4, 4, timing(SETTLE, SETTLE));
        rig.push(&[0.1, 0.2, 0.3, -0.4], 4 * SETTLE);
        assert_ends_with(&rig.pull(SETTLE), &[0.3, -0.4, 0.0, 0.0]);
        assert_eq!(rig.meters.take().input_peak, 0.4);
        rig.pull(SETTLE);
        let [left, right] = rig.meters.take().output_peaks;
        assert!((left - 0.3).abs() < 1e-4 && (right - 0.4).abs() < 1e-4);
    }

    #[test]
    fn routes_mono_to_both_outputs() {
        let mut rig = Rig::new(&[1], 2, 2, timing(SETTLE, SETTLE));
        rig.push(&[0.1, 0.2], 4 * SETTLE);
        assert_ends_with(&rig.pull(SETTLE), &[0.2, 0.2]);
    }

    #[test]
    fn mono_output_meters_both_sides() {
        let mut rig = Rig::new(&[0], 1, 1, timing(SETTLE, SETTLE));
        rig.push(&[-0.5], 4 * SETTLE);
        assert_ends_with(&rig.pull(SETTLE), &[-0.5]);
        let peaks = rig.meters.take().output_peaks;
        assert!(peaks[0] >= 0.5 && peaks[0] == peaks[1]);
    }

    #[test]
    fn stays_silent_until_primed() {
        let timing = timing(SETTLE, SETTLE);
        let target = timing.target_frames() as usize;
        let mut rig = Rig::new(&[0], 1, 1, timing);
        rig.push(&[0.5], target - 1);
        assert!(rig.pull(SETTLE).iter().all(|&s| s == 0.0));
        rig.push(&[0.5], 1);
        assert_ends_with(&rig.pull(SETTLE), &[0.5]);
        assert_eq!(rig.meters.take().underruns, 0);
    }

    #[test]
    fn underrun_is_counted_once_and_primes_again() {
        let timing = timing(SETTLE, SETTLE);
        let target = timing.target_frames() as usize;
        let mut rig = Rig::new(&[0], 1, 1, timing);
        rig.push(&[0.5], target);
        rig.pull(SETTLE);
        rig.pull(SETTLE);
        assert_ends_with(&rig.pull(SETTLE), &[0.0]);
        rig.push(&[0.5], target - 1);
        assert!(rig.pull(SETTLE).iter().all(|&s| s == 0.0));
        rig.push(&[0.5], 1);
        assert_ends_with(&rig.pull(SETTLE), &[0.5]);
        assert_eq!(rig.meters.take().underruns, 1);
    }

    #[test]
    fn overrun_keeps_whole_frames() {
        let mut rig = Rig::new(&[0, 1], 2, 2, timing(SETTLE, SETTLE));
        rig.push(&[0.1, 0.2], RATE as usize);
        assert_eq!(rig.meters.take().overruns, 1);
        assert_ends_with(&rig.pull(SETTLE), &[0.1, 0.2]);
    }

    #[test]
    fn limiter_applies_only_when_enabled() {
        let mut rig = Rig::new(&[0], 1, 1, timing(SETTLE, SETTLE));
        rig.push(&[2.0], 4 * SETTLE);
        assert_ends_with(&rig.pull(SETTLE), &[2.0]);
        assert_eq!(rig.meters.take().limiter_reduction_db, 0.0);
        rig.controls.set_limiter_enabled(true);
        assert!(rig.pull(SETTLE).iter().all(|&s| s <= db_to_gain(-1.0)));
        assert!(rig.meters.take().limiter_reduction_db < 0.0);
    }

    // --- Two devices on independent clocks ----------------------------------

    /// The test tone, which doesn't line up with any buffer size.
    const TONE_HZ: f64 = 1234.0;
    /// How late the system may run a simulated input callback, in seconds
    /// (64 frames at 48 kHz).
    const MAX_DELAY: f64 = 64.0 / 48_000.0;

    struct Simulation {
        timing: Timing,
        /// How much faster the input clock runs, in parts per million.
        input_ppm: f64,
        seconds: f64,
        /// The input delivers nothing during this time.
        input_stall: std::ops::Range<f64>,
    }

    /// What a listener would notice after playback has started.
    #[derive(Debug, Default)]
    struct Heard {
        /// Times the output went silent.
        gaps: u32,
        /// Times the tone jumped without going silent.
        clicks: u32,
        /// Range of the buffer level, in input frames.
        min_level: f64,
        max_level: f64,
        final_level: f64,
        underruns: u64,
        overruns: u64,
    }

    impl Simulation {
        fn new(timing: Timing, input_ppm: f64, seconds: f64) -> Self {
            Self { timing, input_ppm, seconds, input_stall: 0.0..0.0 }
        }

        /// Plays a sine tone, calling both callbacks in the order their
        /// clocks dictate. Gaps show as zeros. Three neighboring samples of a
        /// steady sine determine each other, so clicks show as exceptions.
        fn run(&self) -> Heard {
            let Timing { input_rate, output_rate, input_buffer, output_buffer } = self.timing;
            let mut rig = Rig::new(&[0], 1, 1, self.timing.clone());
            let input_period = input_buffer as f64 / (input_rate as f64 * (1.0 + self.input_ppm * 1e-6));
            let output_period = output_buffer as f64 / output_rate as f64;
            let sine_factor = 2.0 * (TAU * TONE_HZ / output_rate as f64).cos();
            let nanos = |seconds: f64| (seconds * 1e9) as u64;
            // Offset the clocks, so that callbacks don't start out coinciding.
            let (mut next_input, mut next_output) = (0.0, output_period * 0.37);

            let mut heard = Heard { min_level: f64::MAX, ..Heard::default() };
            let (mut recorded, mut delay) = (0u64, 0u32);
            let mut last = [0.0f64; 2];
            let mut since_silence = None;
            let mut data = vec![0.0f32; input_buffer];
            while next_output < self.seconds {
                let input_time = next_input + MAX_DELAY * delay as f64 / 64.0;
                if input_time <= next_output {
                    for s in &mut data {
                        recorded += 1;
                        *s = 0.5 * (TAU * TONE_HZ * recorded as f64 / input_rate as f64).sin() as f32;
                    }
                    if !self.input_stall.contains(&input_time) {
                        rig.input.process(&data, nanos(input_time));
                    }
                    next_input += input_period;
                    // Any fixed, irregular sequence will do.
                    delay = (delay * 37 + 11) % 65;
                    continue;
                }
                if rig.output.primed {
                    heard.final_level = rig.output.level(nanos(next_output));
                    heard.min_level = heard.min_level.min(heard.final_level);
                    heard.max_level = heard.max_level.max(heard.final_level);
                }
                let mut block = vec![0.0; output_buffer];
                rig.output.process(&mut block, nanos(next_output));
                for sample in block.into_iter().map(f64::from) {
                    if sample == 0.0 {
                        heard.gaps += u32::from(since_silence.is_some_and(|n| n > 0));
                        since_silence = since_silence.map(|_| 0);
                    } else {
                        let n = since_silence.map_or(1, |n: u32| n + 1);
                        // Fading in after silence is not a click.
                        let expected = sine_factor * last[1] - last[0];
                        heard.clicks += u32::from(n > 200 && (sample - expected).abs() > 0.01);
                        since_silence = Some(n);
                    }
                    last = [last[1], sample];
                }
                next_output += output_period;
            }
            assert!(since_silence.is_some(), "nothing was played");
            let reading = rig.meters.take();
            Heard { underruns: reading.underruns, overruns: reading.overruns, ..heard }
        }
    }

    #[track_caller]
    fn assert_uninterrupted(simulation: Simulation) -> Heard {
        let heard = simulation.run();
        let flaws = (heard.gaps, heard.clicks, heard.underruns, heard.overruns);
        assert_eq!(flaws, (0, 0, 0, 0), "{:?} at {} ppm: {heard:?}", simulation.timing, simulation.input_ppm);
        heard
    }

    #[test]
    fn plays_any_combination_of_buffer_sizes() {
        for (input_buffer, output_buffer) in [(128, 128), (1024, 128), (128, 1024), (480, 512), (64, 32)] {
            assert_uninterrupted(Simulation::new(timing(input_buffer, output_buffer), 0.0, 20.0));
        }
    }

    #[test]
    fn plays_between_different_sample_rates() {
        for (input_rate, output_rate) in [(48_000, 44_100), (44_100, 48_000), (24_000, 48_000), (96_000, 48_000)] {
            let timing = Timing { input_rate, output_rate, ..timing(128, 128) };
            assert_uninterrupted(Simulation::new(timing, 100.0, 20.0));
        }
    }

    #[test]
    fn drifting_clocks_play_without_interruption() {
        for input_ppm in [-100.0, 100.0] {
            let timing = timing(128, 128);
            let target = timing.target_frames();
            let heard = assert_uninterrupted(Simulation::new(timing, input_ppm, 200.0));
            // The latency stays put, within the simulated irregularity.
            assert!(heard.min_level > target - 80.0 && heard.max_level < target + 80.0, "{heard:?}");
        }
    }

    #[test]
    fn extreme_drift_plays_without_interruption() {
        for input_ppm in [-500.0, 500.0] {
            assert_uninterrupted(Simulation::new(timing(128, 128), input_ppm, 60.0));
        }
    }

    #[test]
    fn recovers_once_from_a_stalled_input() {
        let timing = timing(128, 128);
        let target = timing.target_frames();
        let stalled = Simulation { input_stall: 5.0..5.5, ..Simulation::new(timing, 50.0, 30.0) };
        let heard = stalled.run();
        // The tone also clicks where it is cut off.
        assert_eq!((heard.gaps, heard.underruns, heard.overruns), (1, 1, 0), "{heard:?}");
        assert!((heard.final_level - target).abs() < 80.0, "{heard:?}");
    }
}
