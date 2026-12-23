# Frame Audio

Hear any input of any audio device through another one, straight from the menu bar.

<img src="docs/panel.png" alt="The Frame Audio panel" width="320">

Frame Audio sends input channels from one audio device to the output of another. I built it to monitor a Neural DSP Nano Cortex through an audio interface, but it works with any devices macOS can see.

- **Any channels.** Pick a stereo pair or a single mono input. Devices with many channels (8, 16, …) are laid out like a patchbay.
- **Low latency.** It runs on Core Audio with 128-sample buffers, which is fast enough to play guitar through.
- **Level and limiter.** A fader shows the output meters inside it. A limiter, on by default, keeps the output below −1 dB.
- **Stays out of the way.** It lives in the menu bar with no Dock icon. The panel closes when you click elsewhere, and settings are remembered.
- **Stays in sync.** Two devices never run at exactly the same speed. Frame Audio continuously compensates, so long sessions play without dropouts and the latency stays the same.
- **Recovers by itself.** If you unplug a device or the audio stream fails, Frame Audio reconnects once the device is back.

## Install

Frame Audio needs macOS 14 or later and runs on Apple silicon and Intel Macs.

1. Download `Frame-Audio-<version>-macOS.zip` from the [latest release](https://github.com/jonahschueller/frame-audio/releases/latest).
2. Unzip it and move **Frame Audio** to Applications.
3. The app isn't notarized by Apple, so macOS blocks it the first time. To allow it, run:

   ```sh
   xattr -dr com.apple.quarantine "/Applications/Frame Audio.app"
   ```

   Alternatively, try to open it once, then click **Open Anyway** under **System Settings → Privacy & Security**.

To build it yourself instead, you need a [Rust toolchain](https://rustup.rs):

```sh
git clone https://github.com/jonahschueller/frame-audio.git
cd frame-audio
./scripts/bundle.sh
cp -R "target/release/Frame Audio.app" /Applications/
```

Open **Frame Audio** from Applications. When it asks for microphone access, allow it: macOS needs that permission before any app can read an audio input.

To start Frame Audio when you log in, open its settings with the gear in the panel and turn on **Launch at login**. If monitoring was on when you last used it, it resumes by itself.

## Use

1. Click the waveform icon in the menu bar.
2. Choose a **Source** device and the channels to hear.
3. Choose an **Output** device.
4. Press **Monitor**. The button changes to **Live** while audio is flowing. Hover over it and click to stop.

The panel shows the signal chain from source to output. Drag or scroll over the level to change the volume. The gear next to **Quit** opens the settings, where you can make the app launch at login, switch the limiter off (which takes it out of the chain) or change its maximum output level.

## Good to know

- **Sample rates can differ.** Each device keeps the rate it is set to, and Frame Audio converts between them.
- **Output channels.** Audio always plays on the first two channels of the output device.
- **Command line.** The app's binary also works in a terminal: `frame-audio devices` lists your devices and `frame-audio route` runs a route without the menu bar. Run `frame-audio --help` for details. The binary is at `/Applications/Frame Audio.app/Contents/MacOS/frame-audio`.

## Development

See [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md).

## License

[MIT](LICENSE)
