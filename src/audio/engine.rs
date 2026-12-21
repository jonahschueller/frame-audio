//! Routes selected channels of one input device to an output device.
//!
//! The input and output devices run on independent clocks, so samples pass
//! through a lock-free ring buffer. The output side keeps the buffer near a
//! small target fill: it outputs silence on underrun and skips ahead when
//! drift has let too much latency build up.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use anyhow::{Context, anyhow, bail};
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{BufferSize, Device, Host, SampleFormat, Stream, StreamConfig, SupportedBufferSize};

use super::devices;
use super::dsp::{Limiter, SmoothedGain, db_to_gain};

/// Requested hardware buffer, in frames. Small, because this is for live
/// monitoring.
const PREFERRED_BUFFER_FRAMES: u32 = 128;
/// Output channels a route writes to (the first pair of the output device).
const MAX_ROUTE_CHANNELS: usize = 2;

/// An `f32` that can be shared with the audio thread.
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
    /// Raises the stored value to `v` if it is larger (for peak meters).
    pub fn fetch_max(&self, v: f32) {
        let _ = self
            .0
            .fetch_update(Relaxed, Relaxed, |old| (v > f32::from_bits(old)).then_some(v.to_bits()));
    }
    /// Returns the value and resets it to 0 (for peak meters).
    pub fn take(&self) -> f32 {
        f32::from_bits(self.0.swap(0, Relaxed))
    }
}

/// Parameters and meters shared between the UI and the audio callbacks.
/// Outlives individual engines, so settings survive a device switch.
pub struct Shared {
    pub volume_db: AtomicF32,
    pub limiter_enabled: AtomicBool,
    pub limiter_ceiling_db: AtomicF32,
    pub input_peak: AtomicF32,
    /// Output peaks of the routed channels (left, right; equal for mono).
    pub output_peaks: [AtomicF32; 2],
    pub limiter_reduction_db: AtomicF32,
    pub underruns: AtomicU64,
    pub overruns: AtomicU64,
    pub stream_error: Mutex<Option<String>>,
}

impl Shared {
    pub fn new(volume_db: f32, limiter_enabled: bool, limiter_ceiling_db: f32) -> Arc<Self> {
        Arc::new(Self {
            volume_db: AtomicF32::new(volume_db),
            limiter_enabled: AtomicBool::new(limiter_enabled),
            limiter_ceiling_db: AtomicF32::new(limiter_ceiling_db),
            input_peak: AtomicF32::default(),
            output_peaks: Default::default(),
            limiter_reduction_db: AtomicF32::default(),
            underruns: AtomicU64::new(0),
            overruns: AtomicU64::new(0),
            stream_error: Mutex::new(None),
        })
    }

    pub fn take_stream_error(&self) -> Option<String> {
        self.stream_error.lock().ok()?.take()
    }

    fn report_error(&self, err: cpal::Error) {
        if let Ok(mut slot) = self.stream_error.lock() {
            *slot = Some(err.to_string());
        }
    }
}

#[derive(Clone, Debug)]
pub struct RouteSpec {
    pub input_device: String,
    pub output_device: String,
    /// 0-based input channels. Output channel `k` receives
    /// `input_channels[k % len]`, so a single channel is sent to both sides.
    pub input_channels: Vec<u16>,
}

pub struct Engine {
    _input: Stream,
    _output: Stream,
    pub sample_rate: u32,
    pub buffer_frames: Option<u32>,
}

fn pick_buffer(range: &SupportedBufferSize) -> BufferSize {
    match *range {
        SupportedBufferSize::Range { min, max } => {
            BufferSize::Fixed(PREFERRED_BUFFER_FRAMES.clamp(min, max))
        }
        SupportedBufferSize::Unknown => BufferSize::Default,
    }
}

/// Finds an f32 output config at `rate`, preferring the device's default
/// channel count.
fn output_config(device: &Device, rate: u32) -> anyhow::Result<(StreamConfig, SupportedBufferSize)> {
    let default_channels = device.default_output_config()?.channels();
    let mut candidates: Vec<_> = device
        .supported_output_configs()?
        .filter(|c| c.sample_format() == SampleFormat::F32)
        .filter_map(|c| c.try_with_sample_rate(rate))
        .collect();
    candidates.sort_by_key(|c| c.channels() != default_channels);
    let cfg = candidates.into_iter().next().ok_or_else(|| {
        anyhow!(
            "output device does not support {rate} Hz; set both devices to the same \
             sample rate in Audio MIDI Setup"
        )
    })?;
    let buffer = *cfg.buffer_size();
    Ok((StreamConfig { buffer_size: pick_buffer(&buffer), ..cfg.config() }, buffer))
}

impl Engine {
    pub fn start(host: &Host, spec: &RouteSpec, shared: Arc<Shared>) -> anyhow::Result<Self> {
        let input = devices::by_id(host, &spec.input_device).context("input device not found")?;
        let output =
            devices::by_id(host, &spec.output_device).context("output device not found")?;

        let in_default = input.default_input_config().context("device has no input")?;
        if in_default.sample_format() != SampleFormat::F32 {
            bail!("unsupported input sample format {}", in_default.sample_format());
        }
        let rate = in_default.sample_rate();
        let in_channels = in_default.channels() as usize;
        let in_config =
            StreamConfig { buffer_size: pick_buffer(in_default.buffer_size()), ..in_default.config() };
        let (out_config, _) = output_config(&output, rate)?;
        let out_channels = out_config.channels as usize;

        let selection: Vec<usize> = spec.input_channels.iter().map(|&c| c as usize).collect();
        if selection.is_empty() {
            bail!("no input channels selected");
        }
        if let Some(&bad) = selection.iter().find(|&&c| c >= in_channels) {
            bail!("input channel {} out of range (device has {in_channels})", bad + 1);
        }
        let route_channels = out_channels.min(MAX_ROUTE_CHANNELS);

        let buffer_frames = match out_config.buffer_size {
            BufferSize::Fixed(n) => Some(n),
            _ => None,
        };
        // Target latency of the ring buffer: two hardware buffers.
        let target_frames = 2 * buffer_frames.unwrap_or(512) as usize;
        let (mut producer, mut consumer) =
            rtrb::RingBuffer::<f32>::new(rate as usize / 2 * route_channels);

        let sh = shared.clone();
        let input_stream = input.build_input_stream::<f32, _, _>(
            in_config,
            move |data, _| {
                let mut peak = 0.0f32;
                for frame in data.chunks_exact(in_channels) {
                    if producer.slots() < route_channels {
                        sh.overruns.fetch_add(1, Relaxed);
                        break;
                    }
                    for k in 0..route_channels {
                        let s = frame[selection[k % selection.len()]];
                        peak = peak.max(s.abs());
                        let _ = producer.push(s);
                    }
                }
                sh.input_peak.fetch_max(peak);
            },
            {
                let sh = shared.clone();
                move |e| sh.report_error(e)
            },
            None,
        )?;

        let sh = shared.clone();
        let mut gain = SmoothedGain::new(rate as f32, db_to_gain(sh.volume_db.load()));
        let mut limiter = Limiter::new(rate as f32, sh.limiter_ceiling_db.load());
        // Output stays silent until the ring holds `target_frames`, both at
        // startup and after an underrun, so playback restarts with a cushion
        // instead of stuttering.
        let mut primed = false;
        let output_stream = output.build_output_stream::<f32, _, _>(
            out_config,
            move |data, _| {
                let available = consumer.slots() / route_channels;
                if !primed {
                    if available < target_frames {
                        return; // `data` is pre-filled with silence.
                    }
                    primed = true;
                }
                // Drift correction: drop the excess when latency has built up.
                if available > target_frames * 4 {
                    let skip = (available - target_frames) * route_channels;
                    if let Ok(chunk) = consumer.read_chunk(skip) {
                        chunk.commit_all();
                    }
                }

                let target_gain = db_to_gain(sh.volume_db.load());
                let limit = sh.limiter_enabled.load(Relaxed);
                limiter.set_ceiling_db(sh.limiter_ceiling_db.load());
                let mut peaks = [0.0f32; 2];
                let mut underrun = false;
                let mut buf = [0.0f32; MAX_ROUTE_CHANNELS];

                for frame in data.chunks_exact_mut(out_channels) {
                    let g = gain.next(target_gain);
                    let routed = &mut buf[..route_channels];
                    if consumer.slots() >= route_channels {
                        for s in routed.iter_mut() {
                            *s = consumer.pop().unwrap_or(0.0) * g;
                        }
                    } else {
                        underrun = true;
                        routed.fill(0.0);
                    }
                    if limit {
                        limiter.process_frame(routed);
                    }
                    for (k, (o, s)) in frame.iter_mut().zip(routed.iter()).enumerate() {
                        *o = *s;
                        peaks[k] = peaks[k].max(s.abs());
                    }
                }

                if underrun {
                    sh.underruns.fetch_add(1, Relaxed);
                    primed = false;
                }
                if route_channels == 1 {
                    peaks[1] = peaks[0];
                }
                sh.output_peaks[0].fetch_max(peaks[0]);
                sh.output_peaks[1].fetch_max(peaks[1]);
                sh.limiter_reduction_db
                    .store(if limit { limiter.reduction_db() } else { 0.0 });
            },
            {
                let sh = shared.clone();
                move |e| sh.report_error(e)
            },
            None,
        )?;

        output_stream.play()?;
        input_stream.play()?;
        Ok(Self { _input: input_stream, _output: output_stream, sample_rate: rate, buffer_frames })
    }
}
