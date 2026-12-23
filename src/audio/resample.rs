//! Reads audio at a slightly (or very) different speed than it was recorded.
//!
//! Digital audio is a row of snapshots of a smooth wave. The resampler works
//! out the value of that wave *between* the snapshots, so the output can take
//! its own snapshots at its own pace. Each output sample is a weighted sum of
//! the input samples around it (a windowed sinc filter).

use std::f64::consts::PI;

/// One frame of up to two channels.
pub type Frame = [f32; 2];

/// Input samples each output sample is computed from, when not slowing down.
/// Half of them lie ahead of the output position, which is the latency.
const BASE_TAPS: usize = 48;
/// Positions between two input samples with precomputed weights. Positions
/// in between are interpolated linearly.
const PHASES: usize = 256;
/// Kaiser window shape: about 80 dB of stopband attenuation.
const KAISER_BETA: f64 = 8.0;

pub struct Resampler {
    taps: usize,
    /// `PHASES + 1` rows of `taps` weights.
    weights: Vec<f32>,
    /// The latest `taps` input frames, stored twice so that they can always
    /// be read as one slice.
    history: Vec<Frame>,
    /// Index of the oldest frame in `history`.
    oldest: usize,
    /// Output position after the middle input frame, from 0 to 1.
    position: f64,
}

impl Resampler {
    pub fn new(input_rate: u32, output_rate: u32) -> Self {
        // Frequencies the output can't represent have to be filtered out,
        // which takes a proportionally longer filter.
        let cutoff = (output_rate as f64 / input_rate as f64).min(1.0);
        let taps = ((BASE_TAPS as f64 / cutoff / 2.0).ceil() * 2.0) as usize;
        Self { taps, weights: weights(taps, cutoff), history: vec![[0.0; 2]; 2 * taps], oldest: 0, position: 0.0 }
    }

    /// Forgets the past, as if there had been silence.
    pub fn reset(&mut self) {
        self.history.fill([0.0; 2]);
        self.position = 0.0;
    }

    /// How many input frames the next `outputs` frames take at `step`.
    pub fn frames_needed(&self, outputs: usize, step: f64) -> usize {
        // One more, in case rounding tips the last position over.
        (self.position + outputs as f64 * step) as usize + 1
    }

    /// The next output frame, `step` input frames after the previous one.
    /// Takes the input frames it moves past from `pull`.
    #[inline]
    pub fn next(&mut self, step: f64, mut pull: impl FnMut() -> Frame) -> Frame {
        self.position += step;
        while self.position >= 1.0 {
            self.position -= 1.0;
            self.push(pull());
        }
        self.interpolate()
    }

    fn push(&mut self, frame: Frame) {
        self.history[self.oldest] = frame;
        self.history[self.oldest + self.taps] = frame;
        self.oldest = (self.oldest + 1) % self.taps;
    }

    fn interpolate(&self) -> Frame {
        let phase = self.position * PHASES as f64;
        let row = (phase as usize).min(PHASES - 1);
        let blend = (phase - row as f64) as f32;
        let (low, high) = self.weights[row * self.taps..][..2 * self.taps].split_at(self.taps);
        let frames = &self.history[self.oldest..][..self.taps];

        let mut out = [0.0f32; 2];
        for ((frame, low), high) in frames.iter().zip(low).zip(high) {
            let weight = low + blend * (high - low);
            out[0] += frame[0] * weight;
            out[1] += frame[1] * weight;
        }
        out
    }
}

fn weights(taps: usize, cutoff: f64) -> Vec<f32> {
    let half = (taps / 2) as f64;
    let mut table = Vec::with_capacity((PHASES + 1) * taps);
    for phase in 0..=PHASES {
        let position = half - 1.0 + phase as f64 / PHASES as f64;
        let row: Vec<f64> = (0..taps)
            .map(|tap| {
                let x = tap as f64 - position;
                sinc(cutoff * x) * kaiser(x / half)
            })
            .collect();
        // Every row sums to 1, so that the level doesn't depend on position.
        let sum: f64 = row.iter().sum();
        table.extend(row.iter().map(|w| (w / sum) as f32));
    }
    table
}

fn sinc(x: f64) -> f64 {
    if x == 0.0 { 1.0 } else { (PI * x).sin() / (PI * x) }
}

/// Kaiser window for `x` from -1 to 1.
fn kaiser(x: f64) -> f64 {
    bessel_i0(KAISER_BETA * (1.0 - x * x).max(0.0).sqrt()) / bessel_i0(KAISER_BETA)
}

/// Modified Bessel function of the first kind, order 0, by its power series.
fn bessel_i0(x: f64) -> f64 {
    let mut term = 1.0;
    let mut sum = 1.0;
    for k in 1..40 {
        term *= (x / (2.0 * k as f64)).powi(2);
        sum += term;
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Resamples a sine of `freq` Hz and returns the output, settled.
    fn resample_sine(input_rate: u32, output_rate: u32, freq: f64) -> Vec<f64> {
        let mut resampler = Resampler::new(input_rate, output_rate);
        let step = input_rate as f64 / output_rate as f64;
        let mut n = 0u32;
        let out: Vec<f64> = (0..20_000)
            .map(|_| {
                resampler.next(step, || {
                    n += 1;
                    let s = (2.0 * PI * freq * n as f64 / input_rate as f64).sin() as f32;
                    [s, -s]
                })[0] as f64
            })
            .collect();
        out[2_000..].to_vec()
    }

    /// Splits `signal` into its `freq` part and the rest (noise and
    /// distortion), returning both levels in dB.
    fn analyze(signal: &[f64], rate: u32, freq: f64) -> (f64, f64) {
        let w = 2.0 * PI * freq / rate as f64;
        // Least-squares fit of a*sin + b*cos.
        let (mut ss, mut cc, mut sc, mut xs, mut xc) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for (n, x) in signal.iter().enumerate() {
            let (s, c) = (w * n as f64).sin_cos();
            ss += s * s;
            cc += c * c;
            sc += s * c;
            xs += x * s;
            xc += x * c;
        }
        let det = ss * cc - sc * sc;
        let (a, b) = ((xs * cc - xc * sc) / det, (xc * ss - xs * sc) / det);
        let rest: f64 = signal
            .iter()
            .enumerate()
            .map(|(n, x)| {
                let (s, c) = (w * n as f64).sin_cos();
                (x - a * s - b * c).powi(2)
            })
            .sum::<f64>()
            / signal.len() as f64;
        (20.0 * a.hypot(b).log10(), 10.0 * (2.0 * rest).log10())
    }

    #[test]
    fn keeps_audible_tones_clean() {
        for (input, output) in
            [(48_000, 48_005), (44_100, 48_000), (48_000, 44_100), (96_000, 48_000), (24_000, 48_000)]
        {
            for freq in [100.0, 1_000.0, 8_000.0, 18_000.0] {
                if freq > 0.4 * input.min(output) as f64 {
                    continue;
                }
                let (level, rest) = analyze(&resample_sine(input, output, freq), output, freq);
                assert!(level.abs() < 0.05, "{input} -> {output}, {freq} Hz: level {level:.3} dB");
                assert!(rest < -75.0, "{input} -> {output}, {freq} Hz: noise {rest:.1} dB");
            }
        }
    }

    #[test]
    fn removes_tones_the_output_cannot_represent() {
        let out = resample_sine(96_000, 48_000, 30_000.0);
        assert!(out.iter().all(|s| s.abs() < 1e-3));
    }

    #[test]
    fn takes_as_many_frames_as_announced() {
        let mut resampler = Resampler::new(44_100, 48_000);
        let step = 44_100.0 / 48_000.0;
        for outputs in [1, 128, 511] {
            let needed = resampler.frames_needed(outputs, step);
            let mut taken = 0;
            for _ in 0..outputs {
                resampler.next(step, || {
                    taken += 1;
                    [0.0; 2]
                });
            }
            assert!((taken..=taken + 2).contains(&needed), "needed {needed}, took {taken}");
        }
    }
}
