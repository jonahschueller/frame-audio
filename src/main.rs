mod audio;
mod config;
mod launch_at_login;
mod state;
mod ui;

use std::time::{Duration, Instant};

use anyhow::Context;
use clap::{Args, Parser, Subcommand};

use audio::devices::{self, DeviceInfo};
use audio::dsp::gain_to_db;
use audio::{Engine, MeterReading, MixControls, RouteSpec};
use config::Config;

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
    Route(RouteArgs),
}

#[derive(Args)]
struct RouteArgs {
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
}

fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        None => ui::run(),
        Some(Command::Devices) => list_devices(),
        Some(Command::Route(args)) => route(&args),
    }
}

fn list_devices() -> anyhow::Result<()> {
    let host = cpal::default_host();
    for d in devices::list(&host) {
        let rate = d.input_rate.or(d.output_rate).map_or("-".into(), |r| format!("{r} Hz"));
        println!("{:<32} in {:>2}  out {:>2}  {:>9}  {}", d.name, d.input_channels, d.output_channels, rate, d.id);
    }
    Ok(())
}

fn route(args: &RouteArgs) -> anyhow::Result<()> {
    let host = cpal::default_host();
    let all = devices::list(&host);
    let input = find_device(&all, &args.input, "input")?;
    let output = find_device(&all, &args.output, "output")?;
    let spec = RouteSpec {
        input_device: input.id.clone(),
        output_device: output.id.clone(),
        input_channels: zero_based(&args.channels)?,
    };
    let controls = MixControls::new(args.volume_db, !args.no_limiter, Config::default().limiter_ceiling_db);
    let engine = Engine::start(&host, &spec, controls)?;
    println!(
        "{} [{}] -> {} at {} -> {} Hz, buffer {:?}, volume {} dB, limiter {}",
        input.name,
        devices::channel_label(&spec.input_channels),
        output.name,
        engine.input_rate(),
        engine.output_rate(),
        engine.buffer_frames(),
        args.volume_db,
        if args.no_limiter { "off" } else { "on" },
    );
    print_meters(&engine, args.seconds.map(Duration::from_secs))
}

fn find_device<'a>(all: &'a [DeviceInfo], query: &str, kind: &str) -> anyhow::Result<&'a DeviceInfo> {
    devices::find(all, query).with_context(|| format!("no {kind} device matching {query:?}"))
}

fn zero_based(channels: &[u16]) -> anyhow::Result<Vec<u16>> {
    channels.iter().map(|&c| c.checked_sub(1).context("channels are 1-based")).collect()
}

/// Prints the meters once a second until `duration` has passed (or forever).
fn print_meters(engine: &Engine, duration: Option<Duration>) -> anyhow::Result<()> {
    let start = Instant::now();
    loop {
        std::thread::sleep(Duration::from_secs(1));
        if let Some(err) = engine.take_error() {
            anyhow::bail!("stream error: {err}");
        }
        println!("{}", format_meters(&engine.meters().take()));
        if duration.is_some_and(|d| start.elapsed() >= d) {
            return Ok(());
        }
    }
}

fn format_meters(m: &MeterReading) -> String {
    let dbfs = |peak: f32| gain_to_db(peak).max(-99.0);
    format!(
        "in {:>6.1} dBFS  out {:>6.1} dBFS  GR {:>5.1} dB  underruns {}  overruns {}  xruns {}",
        dbfs(m.input_peak),
        dbfs(m.output_peaks[0].max(m.output_peaks[1])),
        m.limiter_reduction_db,
        m.underruns,
        m.overruns,
        m.xruns,
    )
}
