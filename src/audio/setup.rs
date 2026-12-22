//! Turns a [`RouteSpec`] into concrete devices and stream configurations.

use anyhow::{Context, anyhow, bail};
use cpal::traits::DeviceTrait;
use cpal::{BufferSize, Device, Host, SampleFormat, StreamConfig, SupportedBufferSize, SupportedStreamConfig};

use super::devices;

/// Requested hardware buffer, in frames. Small, because this is for live
/// monitoring.
const PREFERRED_BUFFER_FRAMES: u32 = 128;
/// Output channels a route writes to (the first pair of the output device).
pub const MAX_ROUTE_CHANNELS: usize = 2;

/// What the user asked to route.
#[derive(Clone, Debug)]
pub struct RouteSpec {
    pub input_device: String,
    pub output_device: String,
    /// 0-based input channels. Output channel `k` receives
    /// `input_channels[k % len]`, so a single channel is sent to both sides.
    pub input_channels: Vec<u16>,
}

/// Which input sample feeds which routed output channel.
#[derive(Clone, Debug)]
pub struct ChannelMap {
    /// Channels per input frame.
    pub input_channels: usize,
    /// Channels per output frame.
    pub output_channels: usize,
    /// Channels carried through the ring buffer (at most
    /// [`MAX_ROUTE_CHANNELS`]); they land on the first output channels.
    pub routed_channels: usize,
    /// Input channel index for each routed channel.
    sources: [usize; MAX_ROUTE_CHANNELS],
}

impl ChannelMap {
    pub(super) fn new(selection: &[u16], input_channels: usize, output_channels: usize) -> anyhow::Result<Self> {
        if selection.is_empty() {
            bail!("no input channels selected");
        }
        if let Some(&bad) = selection.iter().find(|&&c| c as usize >= input_channels) {
            bail!("input channel {} out of range (device has {input_channels})", bad + 1);
        }
        let routed_channels = output_channels.min(MAX_ROUTE_CHANNELS);
        let sources = std::array::from_fn(|k| selection[k % selection.len()] as usize);
        Ok(Self { input_channels, output_channels, routed_channels, sources })
    }

    /// The routed samples of one input frame.
    pub fn routed<'a>(&'a self, frame: &'a [f32]) -> impl Iterator<Item = f32> + 'a {
        self.sources[..self.routed_channels].iter().map(|&c| frame[c])
    }
}

/// Everything needed to open the two streams of a route.
pub struct StreamSetup {
    pub input: Device,
    pub output: Device,
    pub input_config: StreamConfig,
    pub output_config: StreamConfig,
    pub channels: ChannelMap,
    pub sample_rate: u32,
    /// Hardware buffer size, if the output device accepted a fixed one.
    pub buffer_frames: Option<u32>,
    /// The same for the input device.
    pub input_buffer_frames: Option<u32>,
}

impl StreamSetup {
    /// Opens the devices and picks f32 configurations at the input device's
    /// sample rate, which the output device must also support.
    pub fn negotiate(host: &Host, spec: &RouteSpec) -> anyhow::Result<Self> {
        let input = devices::by_id(host, &spec.input_device).context("input device not found")?;
        let output = devices::by_id(host, &spec.output_device).context("output device not found")?;

        let input_config = input_config(&input)?;
        let sample_rate = input_config.sample_rate;
        let output_config = output_config(&output, sample_rate)?;
        let channels =
            ChannelMap::new(&spec.input_channels, input_config.channels as usize, output_config.channels as usize)?;
        let buffer_frames = fixed_buffer(&output_config);
        let input_buffer_frames = fixed_buffer(&input_config);
        Ok(Self {
            input,
            output,
            input_config,
            output_config,
            channels,
            sample_rate,
            buffer_frames,
            input_buffer_frames,
        })
    }
}

fn fixed_buffer(config: &StreamConfig) -> Option<u32> {
    match config.buffer_size {
        BufferSize::Fixed(n) => Some(n),
        BufferSize::Default => None,
    }
}

/// The input device's default configuration, with a small buffer.
fn input_config(device: &Device) -> anyhow::Result<StreamConfig> {
    let default = device.default_input_config().context("device has no input")?;
    if default.sample_format() != SampleFormat::F32 {
        bail!("unsupported input sample format {}", default.sample_format());
    }
    Ok(with_small_buffer(&default))
}

/// An f32 output configuration at `rate`, preferring the device's default
/// channel count.
fn output_config(device: &Device, rate: u32) -> anyhow::Result<StreamConfig> {
    let default_channels = device.default_output_config()?.channels();
    let mut candidates: Vec<_> = device
        .supported_output_configs()?
        .filter(|c| c.sample_format() == SampleFormat::F32)
        .filter_map(|c| c.try_with_sample_rate(rate))
        .collect();
    candidates.sort_by_key(|c| c.channels() != default_channels);
    let best = candidates.first().ok_or_else(|| {
        anyhow!(
            "output device does not support {rate} Hz; set both devices to the same \
             sample rate in Audio MIDI Setup"
        )
    })?;
    Ok(with_small_buffer(best))
}

fn with_small_buffer(config: &SupportedStreamConfig) -> StreamConfig {
    let buffer_size = match *config.buffer_size() {
        SupportedBufferSize::Range { min, max } => BufferSize::Fixed(PREFERRED_BUFFER_FRAMES.clamp(min, max)),
        SupportedBufferSize::Unknown => BufferSize::Default,
    };
    StreamConfig { buffer_size, ..config.config() }
}
