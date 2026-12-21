# Development

```sh
cargo run                      # menu bar app (no Dock icon)
cargo run -- devices           # list devices, channel counts, sample rates, ids
cargo run -- route -i "nano cortex" -o "AIR 192" -c 1,2 --volume-db -6
                               # headless route with a meter readout
./scripts/bundle.sh            # build target/release/Frame Audio.app
./scripts/bundle.sh --universal  # Apple silicon + Intel app and release zip
cargo test                     # DSP unit tests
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
- `FRAME_AUDIO_APPEARANCE=light|dark` forces an appearance.

To keep your real settings untouched while testing, run with `HOME` pointed at a scratch directory.

## Layout

- `src/audio/engine.rs`: cpal (Core Audio) input and output streams joined by a lock-free ring buffer (`rtrb`). It picks out the selected channels, applies smoothed gain and the limiter, and corrects clock drift between the two devices.
- `src/audio/dsp.rs`: realtime-safe gain smoothing and a stereo-linked peak limiter, with unit tests.
- `src/audio/devices.rs`: device listing and lookup by persisted id.
- `src/ui/mod.rs`: status item, the borderless Liquid Glass panel window (placement, close-on-outside-click), device menus, and the glue to the app state.
- `src/ui/panel.rs`: the custom-drawn panel (layout, drawing, hit-testing, meter animation), with a native slider and switch.
- `src/ui/theme.rs`: colors, type and drawing helpers.
- `src/state.rs`: settings, the running route, and automatic recovery (restart after stream errors, reconnect every 3 s).
- `src/config.rs`: persisted settings.

## Next steps

- Resampling, so devices at different sample rates can be routed.
- Choosing the output channel pair.
- A larger settings window (planned with [Rune](https://github.com/anomalyco/rune)) and a lookahead limiter.
