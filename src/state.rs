//! UI-independent app state: settings, the running route, and recovery.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::audio::devices::{self, DeviceInfo};
use crate::audio::{Engine, MeterReading, MixControls, RouteSpec};
use crate::config::Config;

/// Minimum time between automatic restart attempts.
const RETRY_INTERVAL: Duration = Duration::from_secs(3);
/// After a stream error, wait at least this long before restarting again.
const ERROR_RESTART_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StatusKind {
    /// Monitoring is switched off.
    #[default]
    Off,
    /// A route is running.
    Live,
    /// Monitoring is on but no route is configured yet.
    Waiting,
    /// Monitoring is on but the route could not start.
    Error,
}

pub struct State {
    pub host: cpal::Host,
    pub config: Config,
    /// Level and limiter settings, shared with the running engine.
    controls: Arc<MixControls>,
    pub engine: Option<Engine>,
    /// One short line, e.g. "48 kHz · 128 samples".
    pub status: String,
    /// Optional longer explanation (an error, or what was recovered from).
    pub detail: Option<String>,
    /// The latest device list.
    pub devices: Vec<DeviceInfo>,
    /// Channel sets for the selected input; UI item tags index into it.
    pub channel_options: Vec<Vec<u16>>,
    last_attempt: Instant,
}

impl State {
    pub fn new(config: Config) -> Self {
        let host = cpal::default_host();
        let controls = MixControls::new(config.volume_db, config.limiter_enabled, config.limiter_ceiling_db);
        let mut s = Self {
            devices: devices::list(&host),
            host,
            config,
            controls,
            engine: None,
            status: String::new(),
            detail: None,
            channel_options: Vec::new(),
            last_attempt: Instant::now(),
        };
        s.refresh_channel_options();
        s
    }

    pub fn refresh_devices(&mut self) {
        self.devices = devices::list(&self.host);
        self.refresh_channel_options();
    }

    fn refresh_channel_options(&mut self) {
        self.channel_options = devices::channel_options(self.input_device().map_or(0, |d| d.input_channels));
    }

    pub fn input_device(&self) -> Option<&DeviceInfo> {
        let id = self.config.input_device.as_deref()?;
        self.devices.iter().find(|d| d.id == id)
    }

    pub fn running(&self) -> bool {
        self.engine.is_some()
    }

    pub fn status_kind(&self) -> StatusKind {
        if self.running() {
            StatusKind::Live
        } else if !self.config.enabled {
            StatusKind::Off
        } else if self.config.input_device.is_none() || self.config.output_device.is_none() {
            StatusKind::Waiting
        } else {
            StatusKind::Error
        }
    }

    pub fn select_input(&mut self, id: &str) {
        let Some(dev) = self.devices.iter().find(|d| d.id == id) else { return };
        self.config.input_device = Some(dev.id.clone());
        let max = dev.input_channels;
        self.refresh_channel_options();
        if self.config.input_channels.iter().any(|&c| c >= max) {
            self.config.input_channels = self.channel_options.first().cloned().unwrap_or_default();
        }
    }

    pub fn select_output(&mut self, id: &str) {
        if let Some(dev) = self.devices.iter().find(|d| d.id == id) {
            self.config.output_device = Some(dev.id.clone());
        }
    }

    pub fn select_channels(&mut self, index: usize) {
        if let Some(opt) = self.channel_options.get(index) {
            self.config.input_channels = opt.clone();
        }
    }

    pub fn set_volume_db(&mut self, db: f32) {
        self.config.volume_db = db;
        self.controls.set_volume_db(db);
    }

    pub fn set_limiter(&mut self, on: bool) {
        self.config.limiter_enabled = on;
        self.controls.set_limiter_enabled(on);
    }

    pub fn set_limiter_ceiling_db(&mut self, db: f32) {
        self.config.limiter_ceiling_db = db;
        self.controls.set_limiter_ceiling_db(db);
    }

    /// Stops the current route and starts a new one if monitoring is on.
    pub fn apply(&mut self) {
        self.engine = None;
        self.last_attempt = Instant::now();
        self.detail = None;
        if !self.config.enabled {
            self.status = "Monitoring is off".into();
            return;
        }
        match self.route_spec() {
            Some(spec) => self.start(&spec),
            None => self.status = "Choose a source and an output".into(),
        }
    }

    /// The configured route, if both devices are chosen.
    fn route_spec(&self) -> Option<RouteSpec> {
        Some(RouteSpec {
            input_device: self.config.input_device.clone()?,
            output_device: self.config.output_device.clone()?,
            input_channels: self.config.input_channels.clone(),
        })
    }

    fn start(&mut self, spec: &RouteSpec) {
        match Engine::start(&self.host, spec, self.controls.clone()) {
            Ok(engine) => {
                self.status = format_stream(&engine);
                self.engine = Some(engine);
            }
            Err(e) => {
                self.status = "Couldn't start monitoring".into();
                self.detail = Some(format!("{e:#}"));
            }
        }
    }

    /// Called periodically: restarts the route after a stream error and
    /// retries while a device is missing (e.g. until it is plugged back in).
    /// Returns true if the status may have changed.
    pub fn recover(&mut self) -> bool {
        if !self.config.enabled {
            return false;
        }
        if self.running() { self.restart_after_stream_error() } else { self.retry_start() }
    }

    fn restart_after_stream_error(&mut self) -> bool {
        if self.last_attempt.elapsed() < ERROR_RESTART_INTERVAL {
            return false;
        }
        let Some(err) = self.engine.as_ref().and_then(Engine::take_error) else { return false };
        eprintln!("stream error, restarting: {err}");
        self.reconnect();
        if self.running() {
            self.detail = Some(format!("Restarted after a stream error: {err}"));
        }
        true
    }

    fn retry_start(&mut self) -> bool {
        if self.last_attempt.elapsed() < RETRY_INTERVAL {
            return false;
        }
        self.reconnect();
        true
    }

    /// Restarts the route with an up-to-date device list, since devices may
    /// have come or gone.
    fn reconnect(&mut self) {
        self.refresh_devices();
        self.apply();
    }

    /// Levels measured since the last call (silence when nothing runs).
    pub fn take_meters(&self) -> MeterReading {
        self.engine.as_ref().map(|e| e.meters().take()).unwrap_or_default()
    }

    pub fn save(&self) {
        if let Err(e) = self.config.save() {
            eprintln!("failed to save config: {e:#}");
        }
    }
}

/// E.g. "48 kHz · 128 samples", or "44.1 → 48 kHz · 128 samples".
fn format_stream(engine: &Engine) -> String {
    let (input, output) = (engine.input_rate() as f32 / 1000.0, engine.output_rate() as f32 / 1000.0);
    let rate = if input == output { format!("{output} kHz") } else { format!("{input} → {output} kHz") };
    match engine.buffer_frames() {
        Some(frames) => format!("{rate} · {frames} samples"),
        None => rate,
    }
}
