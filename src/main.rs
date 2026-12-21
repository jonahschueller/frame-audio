mod audio;
mod config;
mod ui;
mod state;

use std::time::{Duration, Instant};

use anyhow::Context;
use clap::{Parser, Subcommand};

use audio::devices;
use audio::dsp::gain_to_db;
use audio::{Engine, RouteSpec, Shared};

/// Menu bar audio monitor: route input channels of one device to another
/// device's output.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// List audio devices with their channel counts and sample rates.
    Devices,
    /// Run a route headless (no menu bar), printing meters once a second.
    Route {
        /// Input device: id or (part of) its name.
        #[arg(short, long)]
        input: String,
        /// Output device: id or (part of) its name.
        #[arg(short, long)]
        output: String,
        /// 1-based input channels, e.g. "1,2" or "3".
        #[arg(short, long, default_value = "1,2", value_delimiter = ',')]
        channels: Vec<u16>,
        /// Volume in dB.
        #[arg(long, default_value_t = -6.0, allow_negative_numbers = true)]
        volume_db: f32,
        #[arg(long)]
        no_limiter: bool,
        /// Stop after this many seconds (runs until Ctrl-C otherwise).
        #[arg(long)]
        seconds: Option<u64>,
    },
}

fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        None => ui::run(),
        Some(Command::Devices) => list_devices(),
        Some(Command::Route { input, output, channels, volume_db, no_limiter, seconds }) => {
            route(&input, &output, &channels, volume_db, !no_limiter, seconds)
        }
    }
}

fn list_devices() -> anyhow::Result<()> {
    let host = cpal::default_host();
    for d in devices::list(&host) {
        let rate = d.input_rate.or(d.output_rate).map_or("-".into(), |r| format!("{r} Hz"));
        println!(
            "{:<32} in {:>2}  out {:>2}  {:>9}  {}",
            d.name, d.input_channels, d.output_channels, rate, d.id
        );
    }
    Ok(())
}

fn route(
    input: &str,
    output: &str,
    channels: &[u16],
    volume_db: f32,
    limiter: bool,
    seconds: Option<u64>,
) -> anyhow::Result<()> {
    let host = cpal::default_host();
    let all = devices::list(&host);
    let inp = devices::find(&all, input).with_context(|| format!("no input device matching {input:?}"))?;
    let out = devices::find(&all, output).with_context(|| format!("no output device matching {output:?}"))?;
    let input_channels = channels
        .iter()
        .map(|&c| c.checked_sub(1).context("channels are 1-based"))
        .collect::<anyhow::Result<Vec<_>>>()?;

    let shared = Shared::new(volume_db, limiter, -1.0);
    let spec = RouteSpec {
        input_device: inp.id.clone(),
        output_device: out.id.clone(),
        input_channels,
    };
    let engine = Engine::start(&host, &spec, shared.clone())?;
    println!(
        "{} [{}] -> {} at {} Hz, buffer {:?}, volume {volume_db} dB, limiter {}",
        inp.name,
        devices::channel_label(&spec.input_channels),
        out.name,
        engine.sample_rate,
        engine.buffer_frames,
        if limiter { "on" } else { "off" },
    );

    let start = Instant::now();
    loop {
        std::thread::sleep(Duration::from_secs(1));
        if let Some(err) = shared.take_stream_error() {
            anyhow::bail!("stream error: {err}");
        }
        println!(
            "in {:>6.1} dBFS  out {:>6.1} dBFS  GR {:>5.1} dB  underruns {}  overruns {}",
            gain_to_db(shared.input_peak.take()).max(-99.0),
            gain_to_db(shared.output_peaks[0].take().max(shared.output_peaks[1].take())).max(-99.0),
            shared.limiter_reduction_db.load(),
            shared.underruns.load(std::sync::atomic::Ordering::Relaxed),
            shared.overruns.load(std::sync::atomic::Ordering::Relaxed),
        );
        if seconds.is_some_and(|s| start.elapsed() >= Duration::from_secs(s)) {
            return Ok(());
        }
    }
}
