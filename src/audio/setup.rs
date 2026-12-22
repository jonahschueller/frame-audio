//! Turns a [`RouteSpec`] into concrete devices and stream configurations.

use anyhow::{Context, bail};
use cpal::traits::DeviceTrait;
use cpal::{BufferSize, Device, Host, SampleFormat, StreamConfig, SupportedBufferSize, SupportedStreamConfig};

use super::devices;

/// Requested hardware buffer, in frames. Small, because this is for live
/// monitoring.
const PREFERRED_BUFFER_FRAMES: u32 = 128;
/// Hardware buffer size assumed when the device doesn't report one.
const FALLBACK_BUFFER_FRAMES: u32 = 512;
/// How late a callback may run without an audible gap.
const MARGIN_SECONDS: f64 = 0.002;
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

/// Sample rates and callback sizes of both devices. Rates are nominal; the
/// actual ones deviate a little.
#[derive(Clone, Debug)]
pub struct Timing {
    pub input_rate: u32,
    pub output_rate: u32,
    /// Frames per callback, each at the device's own rate.
    pub input_buffer: usize,
    pub output_buffer: usize,
}

impl Timing {
    /// Input frames per output frame.
    pub fn ratio(&self) -> f64 {
        self.input_rate as f64 / self.output_rate as f64
    }

    /// How much audio to keep between the devices, in input frames: a buffer
    /// of each, because audio arrives and leaves in whole buffers, and a
    /// margin for callbacks that run late.
    pub fn target_frames(&self) -> f64 {
        self.input_buffer as f64 + self.output_buffer as f64 * self.ratio() + MARGIN_SECONDS * self.input_rate as f64
    }
}

/// Everything needed to open the two streams of a route.
pub struct StreamSetup {
    pub input: Device,
    pub output: Device,
    pub input_config: StreamConfig,
    pub output_config: StreamConfig,
    pub channels: ChannelMap,
    pub timing: Timing,
    /// Hardware buffer size, if the output device accepted a fixed one.
    pub buffer_frames: Option<u32>,
}

impl StreamSetup {
    /// Opens the devices and picks f32 configurations at the sample rate
    /// each device is currently set to.
    pub fn negotiate(host: &Host, spec: &RouteSpec) -> anyhow::Result<Self> {
        let input = devices::by_id(host, &spec.input_device).context("input device not found")?;
        let output = devices::by_id(host, &spec.output_device).context("output device not found")?;

        let input_config = low_latency(&input.default_input_config().context("device has no input")?)?;
        let output_config = low_latency(&output.default_output_config().context("device has no output")?)?;
        let channels =
            ChannelMap::new(&spec.input_channels, input_config.channels as usize, output_config.channels as usize)?;
        let timing = Timing {
            input_rate: input_config.sample_rate,
            output_rate: output_config.sample_rate,
            input_buffer: fixed_buffer(&input_config).unwrap_or(FALLBACK_BUFFER_FRAMES) as usize,
            output_buffer: fixed_buffer(&output_config).unwrap_or(FALLBACK_BUFFER_FRAMES) as usize,
        };
        let buffer_frames = fixed_buffer(&output_config);
        Ok(Self { input, output, input_config, output_config, channels, timing, buffer_frames })
    }
}

fn fixed_buffer(config: &StreamConfig) -> Option<u32> {
    match config.buffer_size {
        BufferSize::Fixed(n) => Some(n),
        BufferSize::Default => None,
    }
}

/// A device's default configuration, with a small buffer.
fn low_latency(config: &SupportedStreamConfig) -> anyhow::Result<StreamConfig> {
    if config.sample_format() != SampleFormat::F32 {
        bail!("unsupported sample format {}", config.sample_format());
    }
    let buffer_size = match *config.buffer_size() {
        SupportedBufferSize::Range { min, max } => BufferSize::Fixed(PREFERRED_BUFFER_FRAMES.clamp(min, max)),
        SupportedBufferSize::Unknown => BufferSize::Default,
    };
    Ok(StreamConfig { buffer_size, ..config.config() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_latency_covers_both_devices() {
        let target = |input_rate, output_rate, input_buffer, output_buffer| {
            Timing { input_rate, output_rate, input_buffer, output_buffer }.target_frames()
        };
        let margin = MARGIN_SECONDS * 48_000.0;
        assert_eq!(target(48_000, 48_000, 128, 128), 256.0 + margin);
        assert_eq!(target(48_000, 48_000, 1024, 128), 1152.0 + margin);
        // An output buffer at 96 kHz takes half as many frames at 48 kHz.
        assert_eq!(target(48_000, 96_000, 128, 128), 192.0 + margin);
    }
}
