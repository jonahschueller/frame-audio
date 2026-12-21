#!/usr/bin/env bash
# Builds target/release/Frame Audio.app: a menu bar app (LSUIElement, no Dock
# icon) with the microphone usage string macOS requires for audio input.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build --release
APP="target/release/Frame Audio.app"
VERSION=$(cargo metadata --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["packages"][0]["version"])')

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS"
cp target/release/frame-audio "$APP/Contents/MacOS/frame-audio"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Frame Audio</string>
  <key>CFBundleIdentifier</key><string>dev.frame-audio</string>
  <key>CFBundleExecutable</key><string>frame-audio</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key><string>14.0</string>
  <key>LSUIElement</key><true/>
  <key>NSMicrophoneUsageDescription</key>
  <string>Frame Audio routes input channels of your audio devices to an output.</string>
</dict>
</plist>
PLIST
codesign --force --sign - "$APP"
echo "Built $APP"
