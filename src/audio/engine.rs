//! A running route: one input stream and one output stream joined by a ring
//! buffer.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{ErrorKind, Host, Stream};

use super::callbacks::{InputCallback, OutputCallback};
use super::drift::InputClock;
use super::params::{LevelMeters, MixControls};
use super::setup::{RouteSpec, StreamSetup, Timing};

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
    timing: Timing,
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
        // Both callbacks measure time from here.
        let epoch = Instant::now();
        let input = start_input(&setup, input_cb, epoch, &errors, &meters)?;
        let output = start_output(&setup, output_cb, epoch, &errors, &meters)?;
        output.play()?;
        input.play()?;

        Ok(Self {
            _input: input,
            _output: output,
            timing: setup.timing,
            buffer_frames: setup.buffer_frames,
            meters,
            errors,
        })
    }

    pub fn input_rate(&self) -> u32 {
        self.timing.input_rate
    }

    pub fn output_rate(&self) -> u32 {
        self.timing.output_rate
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
    let capacity = setup.timing.input_rate as usize / 2 * channels.routed_channels;
    let (producer, consumer) = rtrb::RingBuffer::<f32>::new(capacity);
    let clock = Arc::new(InputClock::default());

    let input = InputCallback::new(producer, channels.clone(), clock.clone(), meters.clone());
    let output = OutputCallback::new(consumer, channels.clone(), setup.timing.clone(), clock, controls, meters.clone());
    (input, output)
}

fn start_input(
    setup: &StreamSetup,
    mut cb: InputCallback,
    epoch: Instant,
    errors: &Arc<StreamErrors>,
    meters: &Arc<LevelMeters>,
) -> anyhow::Result<Stream> {
    let (errors, meters) = (errors.clone(), meters.clone());
    Ok(setup.input.build_input_stream::<f32, _, _>(
        setup.input_config,
        move |data, _| cb.process(data, epoch.elapsed().as_nanos() as u64),
        move |e| errors.handle(e, &meters),
        None,
    )?)
}

fn start_output(
    setup: &StreamSetup,
    mut cb: OutputCallback,
    epoch: Instant,
    errors: &Arc<StreamErrors>,
    meters: &Arc<LevelMeters>,
) -> anyhow::Result<Stream> {
    let (errors, meters) = (errors.clone(), meters.clone());
    Ok(setup.output.build_output_stream::<f32, _, _>(
        setup.output_config,
        move |data, _| cb.process(data, epoch.elapsed().as_nanos() as u64),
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
}
