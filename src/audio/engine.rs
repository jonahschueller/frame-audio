//! A running route: one input stream and one output stream joined by a ring
//! buffer.

use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{Host, Stream};

use super::callbacks::{InputCallback, OutputCallback};
use super::params::{LevelMeters, MixControls};
use super::setup::{RouteSpec, StreamSetup};

/// Target latency of the ring buffer, in hardware buffers.
const TARGET_BUFFERS: usize = 2;
/// Hardware buffer size assumed when the device doesn't report one.
const FALLBACK_BUFFER_FRAMES: u32 = 512;

/// Holds the latest error reported by either stream.
#[derive(Default)]
struct StreamErrors(Mutex<Option<String>>);

impl StreamErrors {
    fn report(&self, err: cpal::Error) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = Some(err.to_string());
        }
    }

    fn take(&self) -> Option<String> {
        self.0.lock().ok()?.take()
    }
}

/// A running route. Audio stops when it is dropped.
pub struct Engine {
    _input: Stream,
    _output: Stream,
    sample_rate: u32,
    buffer_frames: Option<u32>,
    meters: Arc<LevelMeters>,
    errors: Arc<StreamErrors>,
}

impl Engine {
    pub fn start(host: &Host, spec: &RouteSpec, controls: Arc<MixControls>) -> anyhow::Result<Self> {
        let setup = StreamSetup::negotiate(host, spec)?;
        let meters = Arc::new(LevelMeters::default());
        let errors = Arc::new(StreamErrors::default());

        let (input_cb, output_cb) = callbacks(&setup, controls, &meters);
        let input = start_input(&setup, input_cb, &errors)?;
        let output = start_output(&setup, output_cb, &errors)?;
        output.play()?;
        input.play()?;

        Ok(Self {
            _input: input,
            _output: output,
            sample_rate: setup.sample_rate,
            buffer_frames: setup.buffer_frames,
            meters,
            errors,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Hardware buffer size, if the device accepted a fixed one.
    pub fn buffer_frames(&self) -> Option<u32> {
        self.buffer_frames
    }

    pub fn meters(&self) -> &LevelMeters {
        &self.meters
    }

    /// Returns the last stream error, if one occurred since the last call.
    pub fn take_error(&self) -> Option<String> {
        self.errors.take()
    }
}

/// Builds both callbacks around a ring buffer holding half a second of audio.
fn callbacks(
    setup: &StreamSetup,
    controls: Arc<MixControls>,
    meters: &Arc<LevelMeters>,
) -> (InputCallback, OutputCallback) {
    let channels = &setup.channels;
    let capacity = setup.sample_rate as usize / 2 * channels.routed_channels;
    let (producer, consumer) = rtrb::RingBuffer::<f32>::new(capacity);
    let target_frames = TARGET_BUFFERS * setup.buffer_frames.unwrap_or(FALLBACK_BUFFER_FRAMES) as usize;

    let input = InputCallback::new(producer, channels.clone(), meters.clone());
    let output =
        OutputCallback::new(consumer, channels.clone(), setup.sample_rate, target_frames, controls, meters.clone());
    (input, output)
}

fn start_input(setup: &StreamSetup, mut cb: InputCallback, errors: &Arc<StreamErrors>) -> anyhow::Result<Stream> {
    let errors = errors.clone();
    Ok(setup.input.build_input_stream::<f32, _, _>(
        setup.input_config,
        move |data, _| cb.process(data),
        move |e| errors.report(e),
        None,
    )?)
}

fn start_output(setup: &StreamSetup, mut cb: OutputCallback, errors: &Arc<StreamErrors>) -> anyhow::Result<Stream> {
    let errors = errors.clone();
    Ok(setup.output.build_output_stream::<f32, _, _>(
        setup.output_config,
        move |data, _| cb.process(data),
        move |e| errors.report(e),
        None,
    )?)
}
