# frame-audio

A macOS menu bar utility for monitoring audio devices: route selected input channels of one device to another device's output, with volume control and a limiter.

Primary use case: loop channels of the Neural DSP Nano Cortex (8 inputs over USB) to an audio interface's output.

## Usage

```sh
cargo run                      # menu bar app (no Dock icon)
cargo run -- devices           # list devices, channel counts, sample rates, ids
cargo run -- route -i "nano cortex" -o "AIR 192" -c 1,2 --volume-db -6
                               # headless route with a meter readout
./scripts/bundle.sh            # build target/release/Frame Audio.app
```

Clicking the menu bar icon opens a translucent panel that stays open while you change settings and closes when you click anywhere else or press Esc. It has a Monitor/Live button (the speaker's waves follow the output level; hover to stop), the source device with an input meter, channel chips laid out like a patchbay (stereo pairs above the mono channels they're made of), the output device, a native level slider over a track with the stereo output meters drawn inside it (drag or scroll), and the limiter (native switch) with a gain-reduction meter. Settings are stored in `~/Library/Application Support/frame-audio/config.toml`.

After a stream error the route restarts by itself. While a device is missing, the app tries to reconnect every 3 seconds.

For development:

- `FRAME_AUDIO_SHOW_PANEL=1` opens the panel at launch.
- `FRAME_AUDIO_SNAPSHOT=out.png` renders the panel to a PNG and quits.
- `FRAME_AUDIO_DEMO=1` makes a snapshot show a live route with sample meter levels, without touching audio. `FRAME_AUDIO_DEMO_DETAIL=<text>` adds a footer detail line.
- `FRAME_AUDIO_APPEARANCE=light|dark` forces an appearance.

Run it as the bundled `.app` to get its own microphone permission prompt. When it runs from a terminal, macOS uses the terminal's permission.

## Layout

- `src/audio/engine.rs`: cpal (Core Audio) input and output streams joined by a lock-free ring buffer (`rtrb`). It picks out the selected channels, applies smoothed gain and the limiter, and corrects clock drift between the two devices.
- `src/audio/dsp.rs`: realtime-safe gain smoothing and a stereo-linked peak limiter, with unit tests.
- `src/audio/devices.rs`: device listing and lookup by persisted id.
- `src/ui/mod.rs`: status item, the borderless panel window (material, placement, close-on-outside-click), device menus, and the glue to the app state.
- `src/ui/panel.rs`: the custom-drawn panel (layout, drawing, hit-testing, meter animation).
- `src/ui/theme.rs`: colors, type and drawing helpers.
- `src/state.rs`: settings, the running route, and automatic recovery.
- `src/config.rs`: persisted settings.

## Known limitations / next steps

- Both devices must run at the same sample rate (set it in Audio MIDI Setup); there is no resampling yet.
- The output goes to the first channel pair of the output device.
- A larger settings window (planned with [Rune](https://github.com/anomalyco/rune)) and a lookahead limiter.
