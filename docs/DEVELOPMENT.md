# Development

```sh
cargo run                      # menu bar app (no Dock icon)
cargo run -- devices           # list devices, channel counts, sample rates, ids
cargo run -- route -i "nano cortex" -o "AIR 192" -c 1,2 --volume-db -6
                               # headless route with a meter readout
./scripts/bundle.sh            # build target/release/Frame Audio.app
./scripts/bundle.sh --universal  # Apple silicon + Intel app and release zip
cargo test                     # unit tests, no audio hardware needed
```

Run it as the bundled `.app` to get its own microphone permission prompt. When it runs from a terminal, macOS uses the terminal's permission.

Settings are stored in `~/Library/Application Support/frame-audio/config.toml`.

## Releasing

1. Bump `version` in `Cargo.toml` and commit.
2. Run `./scripts/bundle.sh --universal`. This needs rustup with both macOS targets; the script adds them.
3. Run `gh release create vX.Y.Z "target/release/Frame-Audio-X.Y.Z-macOS.zip" --generate-notes`.

The app is ad-hoc signed and not notarized, so users must clear the quarantine flag (see the README).

## Environment variables

- `FRAME_AUDIO_SHOW_PANEL=1` opens the panel at launch.
- `FRAME_AUDIO_SNAPSHOT=out.png` renders the panel to a PNG and quits.
- `FRAME_AUDIO_DEMO=1` makes a snapshot show a live route with sample meter levels, without touching audio. `FRAME_AUDIO_DEMO_DETAIL=<text>` adds a footer detail line.
- `FRAME_AUDIO_SNAPSHOT_SETTINGS=1` makes the snapshot show the settings window instead.
- `FRAME_AUDIO_APPEARANCE=light|dark` forces an appearance.

To keep your real settings untouched while testing, run with `HOME` pointed at a scratch directory.

## Layout

Audio (`src/audio/`):

- `engine.rs`: `Engine`, a running route. Starts the two streams and exposes meters and stream errors.
- `setup.rs`: `RouteSpec` (what to route) and `StreamSetup`, which picks devices, formats, buffer size, the `ChannelMap` and the `Timing` (rates, buffer sizes, target latency).
- `callbacks.rs`: the realtime input and output callbacks around a lock-free ring buffer (`rtrb`), including priming and skipping after interruptions. Its tests simulate two devices on independent clocks.
- `drift.rs`: `DriftControl`, which holds the amount of buffered audio steady by adjusting the reading speed by a few millionths.
- `resample.rs`: `Resampler`, a windowed sinc filter that reads the input at that speed and converts between sample rates.
- `params.rs`: lock-free values shared with the audio thread: `MixControls` (level, limiter; written by the UI) and `LevelMeters` (written by the callbacks).
- `dsp.rs`: gain smoothing and a stereo-linked peak limiter, with unit tests.
- `devices.rs`: device listing and lookup by persisted id.

UI (`src/ui/`):

- `controller.rs`: connects the app state to the status item and panel, and runs the 30 Hz timer (meters, route recovery).
- `window.rs`: the borderless Liquid Glass window and its placement under the status item.
- `dismiss.rs`: closing on outside clicks and Escape.
- `panel/`: the custom-drawn panel showing the signal chain. `layout.rs` places the stages, `draw.rs` draws them, `meters.rs` animates the meters, and `controls.rs` holds the native level slider.
- `settings.rs`: the settings window (launch at login, limiter and its ceiling).
- `theme.rs`: colors, type and drawing helpers.
- `dev.rs`: the development environment variables above.

Also:

- `src/state.rs`: settings, the running route, and automatic recovery (restart after stream errors, reconnect every 3 s).
- `src/config.rs`: persisted settings.
- `src/launch_at_login.rs`: the login item (`SMAppService`). macOS holds this setting, not the config file, and it only works from the bundled `.app`.

Formatting follows `rustfmt.toml`; run `cargo fmt`. CI (`.github/workflows/ci.yml`) checks formatting, Clippy and the tests, and builds the universal app.

## Next steps

- Choosing the output channel pair.
- A larger settings window (planned with [Rune](https://github.com/anomalyco/rune)) and a lookahead limiter.
