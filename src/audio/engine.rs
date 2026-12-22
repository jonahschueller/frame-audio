//! A running route: one input stream and one output stream joined by a ring
//! buffer.

use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{ErrorKind, Host, Stream};

use super::callbacks::{InputCallback, OutputCallback};
use super::params::{LevelMeters, MixControls};
use super::setup::{RouteSpec, StreamSetup};

/// Hardware buffer size assumed when the device doesn't report one.
const FALLBACK_BUFFER_FRAMES: u32 = 512;

/// Holds the latest error that stopped either stream.
#[derive(Default)]
struct StreamErrors(Mutex<Option<String>>);

impl StreamErrors {
    fn report(&self, err: cpal::Error) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = Some(err.to_string());
        }
    }

    /// Handles an error from a stream: glitches are only counted, because
    /// audio keeps running and a restart would interrupt it for longer.
    /// Glitches can be reported on the realtime thread, so they never lock.
    fn handle(&self, err: cpal::Error, meters: &LevelMeters) {
        match err.kind() {
            ErrorKind::Xrun => meters.count_xrun(),
            kind if is_fatal(kind) => self.report(err),
            _ => {}
        }
    }

    fn take(&self) -> Option<String> {
        self.0.lock().ok()?.take()
    }
}

/// Whether a stream has to be rebuilt after this error.
fn is_fatal(kind: ErrorKind) -> bool {
    !matches!(kind, ErrorKind::Xrun | ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied)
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
        let input = start_input(&setup, input_cb, &errors, &meters)?;
        let output = start_output(&setup, output_cb, &errors, &meters)?;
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

    /// Returns the last error that requires a restart, if one occurred since the last call.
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
    let target_frames = target_frames(setup.input_buffer_frames, setup.buffer_frames);

    let input = InputCallback::new(producer, channels.clone(), meters.clone());
    let output =
        OutputCallback::new(consumer, channels.clone(), setup.sample_rate, target_frames, controls, meters.clone());
    (input, output)
}

/// Target latency of the ring buffer: one hardware buffer of each device.
/// Input arrives and output leaves in whole buffers, so holding less than
/// both would run dry between two input callbacks.
pub(super) fn target_frames(input_buffer: Option<u32>, output_buffer: Option<u32>) -> usize {
    [input_buffer, output_buffer].iter().map(|b| b.unwrap_or(FALLBACK_BUFFER_FRAMES) as usize).sum()
}

fn start_input(
    setup: &StreamSetup,
    mut cb: InputCallback,
    errors: &Arc<StreamErrors>,
    meters: &Arc<LevelMeters>,
) -> anyhow::Result<Stream> {
    let (errors, meters) = (errors.clone(), meters.clone());
    Ok(setup.input.build_input_stream::<f32, _, _>(
        setup.input_config,
        move |data, _| cb.process(data),
        move |e| errors.handle(e, &meters),
        None,
    )?)
}

fn start_output(
    setup: &StreamSetup,
    mut cb: OutputCallback,
    errors: &Arc<StreamErrors>,
    meters: &Arc<LevelMeters>,
) -> anyhow::Result<Stream> {
    let (errors, meters) = (errors.clone(), meters.clone());
    Ok(setup.output.build_output_stream::<f32, _, _>(
        setup.output_config,
        move |data, _| cb.process(data),
        move |e| errors.handle(e, &meters),
        None,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glitches_are_counted_without_requesting_a_restart() {
        let (errors, meters) = (StreamErrors::default(), LevelMeters::default());
        errors.handle(ErrorKind::Xrun.into(), &meters);
        errors.handle(ErrorKind::RealtimeDenied.into(), &meters);
        assert_eq!(errors.take(), None);
        assert_eq!(meters.take().xruns, 1);
    }

    #[test]
    fn lost_streams_request_a_restart() {
        let (errors, meters) = (StreamErrors::default(), LevelMeters::default());
        for kind in [ErrorKind::DeviceNotAvailable, ErrorKind::StreamInvalidated] {
            errors.handle(kind.into(), &meters);
            assert!(errors.take().is_some());
        }
        assert_eq!(meters.take().xruns, 0);
    }

    #[test]
    fn target_latency_covers_both_devices() {
        assert_eq!(target_frames(Some(128), Some(128)), 256);
        assert_eq!(target_frames(Some(1024), Some(128)), 1152);
        assert_eq!(target_frames(None, Some(128)), FALLBACK_BUFFER_FRAMES as usize + 128);
    }
}
