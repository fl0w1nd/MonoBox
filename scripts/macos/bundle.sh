#!/bin/bash
# Wraps the built gpui-box binary in a minimal .app bundle (dev use: a bundle id for
# notifications, the Dock, and UI automation). Not signed; run it locally only.
#
#   scripts/macos/bundle.sh [debug|release]   -> target/<profile>/gpui-box.app
set -euo pipefail

profile="${1:-debug}"
root="$(cd "$(dirname "$0")/../.." && pwd)"
bin="$root/target/$profile/gpui-box"
app="$root/target/$profile/gpui-box.app"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/crates/app/Cargo.toml" | head -1)"

[ -x "$bin" ] || { echo "missing $bin (cargo build -p app${profile/debug/})" >&2; exit 1; }

rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
cp "$bin" "$app/Contents/MacOS/gpui-box"
cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>dev.gpuibox.app</string>
  <key>CFBundleName</key><string>gpui-box</string>
  <key>CFBundleExecutable</key><string>gpui-box</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
EOF
codesign --force --sign - "$app" >/dev/null 2>&1 || true
echo "$app"
