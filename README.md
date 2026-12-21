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

Clicking the menu bar icon opens a panel that stays open while you change settings. It has a monitoring switch, dropdowns for the input device, input channels (stereo pairs or mono) and output device, a volume slider (−60…+6 dB), input and output level meters, and a limiter switch. Settings are stored in `~/Library/Application Support/frame-audio/config.toml`.

After a stream error the route restarts by itself. While a device is missing, the app tries to reconnect every 3 seconds.

For development, `FRAME_AUDIO_SHOW_PANEL=1` opens the panel at launch, and `FRAME_AUDIO_SNAPSHOT=out.png` renders the panel to a PNG and quits.

Run it as the bundled `.app` to get its own microphone permission prompt. When it runs from a terminal, macOS uses the terminal's permission.

## Layout

- `src/audio/engine.rs`: cpal (Core Audio) input and output streams joined by a lock-free ring buffer (`rtrb`). It picks out the selected channels, applies smoothed gain and the limiter, and corrects clock drift between the two devices.
- `src/audio/dsp.rs`: realtime-safe gain smoothing and a stereo-linked peak limiter, with unit tests.
- `src/audio/devices.rs`: device listing and lookup by persisted id.
- `src/menubar.rs`: native `NSStatusItem` and `NSPopover` panel via `objc2-app-kit`.
- `src/state.rs`: settings, the running route, and automatic recovery.
- `src/config.rs`: persisted settings.

## Known limitations / next steps

- Both devices must run at the same sample rate (set it in Audio MIDI Setup); there is no resampling yet.
- The output goes to the first channel pair of the output device.
- A larger settings window (planned with [Rune](https://github.com/anomalyco/rune)) and a lookahead limiter.
