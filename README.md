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

The menu offers: monitoring on/off, input device, input channels (stereo pairs or mono), output device, a volume slider (−60…+6 dB) and the limiter. Settings are stored in `~/Library/Application Support/frame-audio/config.toml`.

Run it as the bundled `.app` to get its own microphone permission prompt. When it runs from a terminal, macOS uses the terminal's permission.

## Layout

- `src/audio/engine.rs`: cpal (Core Audio) input and output streams joined by a lock-free ring buffer (`rtrb`). It picks out the selected channels, applies smoothed gain and the limiter, and corrects clock drift between the two devices.
- `src/audio/dsp.rs`: realtime-safe gain smoothing and a stereo-linked peak limiter, with unit tests.
- `src/audio/devices.rs`: device listing and lookup by persisted id.
- `src/menubar.rs`: native `NSStatusItem` and `NSMenu` via `objc2-app-kit`.
- `src/config.rs`: persisted settings.

## Known limitations / next steps

- Both devices must run at the same sample rate (set it in Audio MIDI Setup); there is no resampling yet.
- The output goes to the first channel pair of the output device.
- The route doesn't restart by itself after a device is unplugged; toggle Monitoring to restart it.
- A settings window (planned with [Rune](https://github.com/anomalyco/rune)), level meters, and a lookahead limiter.
