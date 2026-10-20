#!/bin/bash
# Builds gpui-box and helperd and wraps them in a minimal .app bundle (dev use: a bundle id for
# notifications, the Dock, and UI automation; ad-hoc signed, run it locally only). The app
# installs helperd from Contents/Resources/helperd/ (helperd, sing-box, helperd.sh).
#
#   scripts/macos/bundle.sh [debug|release]   -> target/<profile>/gpui-box.app
#
# sing-box comes from $SING_BOX, default .cache/bin/sing-box.
set -euo pipefail

profile="${1:-debug}"
root="$(cd "$(dirname "$0")/../.." && pwd)"
out="$root/target/$profile"
app="$out/gpui-box.app"
singbox="${SING_BOX:-$root/.cache/bin/sing-box}"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/crates/app/Cargo.toml" | head -1)"

[ -x "$singbox" ] || { echo "missing sing-box at $singbox (set SING_BOX)" >&2; exit 1; }
flags=()
[ "$profile" = release ] && flags=(--release)
cargo build --manifest-path "$root/Cargo.toml" -p app -p helperd ${flags[@]+"${flags[@]}"} >&2

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources/helperd"
cp "$out/gpui-box" "$app/Contents/MacOS/gpui-box"
cp "$out/helperd" "$singbox" "$root/scripts/macos/helperd.sh" "$app/Contents/Resources/helperd/"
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
