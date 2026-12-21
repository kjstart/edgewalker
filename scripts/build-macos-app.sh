#!/bin/sh
# Builds "Edgewalker Receiver.app" (menu bar app) for this Mac.
# Usage: scripts/build-macos-app.sh [--release]
set -eu
cd "$(dirname "$0")/.."
PROFILE=debug; FLAG=""
if [ "${1:-}" = "--release" ]; then PROFILE=release; FLAG="--release"; fi
cargo build -p edgewalker-mac $FLAG
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
APP="target/Edgewalker Receiver.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS"
cp "target/$PROFILE/edgewalker-mac" "$APP/Contents/MacOS/edgewalker-mac"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>local.edgewalker.receiver</string>
  <key>CFBundleName</key><string>Edgewalker Receiver</string>
  <key>CFBundleExecutable</key><string>edgewalker-mac</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>LSUIElement</key><true/>
  <key>NSBluetoothAlwaysUsageDescription</key>
  <string>Edgewalker receives keyboard and mouse control from your paired Windows PC over a direct Bluetooth connection.</string>
</dict></plist>
PLIST
# Ad-hoc signature so TCC (Bluetooth, Accessibility) can remember the grant.
codesign --force --sign - "$APP"
echo "built: $APP"
echo "run:   open \"$APP\"   (logs: \"$APP/Contents/MacOS/edgewalker-mac\" in Terminal)"
