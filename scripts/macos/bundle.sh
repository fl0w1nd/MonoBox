#!/bin/bash
set -euo pipefail

profile="${1:-debug}"
root="$(cd "$(dirname "$0")/../.." && pwd)"
out="$root/target/$profile"
app="$out/MonoBox.app"
singbox="${SING_BOX:-$root/.cache/bin/sing-box}"
. "$root/scripts/release/version.sh"
version="$(app_version "$root")"
bundle_version="$(bundle_version "$version")"

[ -x "$singbox" ] || { echo "missing sing-box at $singbox (set SING_BOX)" >&2; exit 1; }
[ -d "$root/.cache/docs/sing-box" ] || { echo "missing sing-box docs at $root/.cache/docs/sing-box" >&2; exit 1; }
flags=()
[ "$profile" = release ] && flags=(--release)
cargo build --manifest-path "$root/Cargo.toml" -p helperd ${flags[@]+"${flags[@]}"} >&2
cargo build --manifest-path "$root/Cargo.toml" -p app ${flags[@]+"${flags[@]}"} >&2

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources/helper"
cp "$out/monobox" "$app/Contents/MacOS/monobox"
cp "$out/monobox-helper" "$root/scripts/macos/helper.sh" "$app/Contents/Resources/helper/"
cp "$singbox" "$app/Contents/Resources/helper/sing-box"
cp -R "$root/.cache/docs" "$app/Contents/Resources/docs"
cp -R "$root/agent-docs" "$app/Contents/Resources/docs/monobox"
actool_status=0
actool_output="$(xcrun actool "$root/crates/app/assets/logo/AppIcon.icon" --compile "$app/Contents/Resources" \
  --platform macosx --minimum-deployment-target 13.0 --app-icon AppIcon \
  --output-partial-info-plist "$out/AppIcon.plist")" || actool_status=$?
if [ "$actool_status" -ne 0 ]; then
  printf '%s\n' "$actool_output" >&2
  echo "actool exited with $actool_status" >&2
  exit 1
fi
for file in Assets.car AppIcon.icns; do
  if [ ! -s "$app/Contents/Resources/$file" ]; then
    printf '%s\n' "$actool_output" >&2
    echo "actool wrote no Contents/Resources/$file" >&2
    exit 1
  fi
done
cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>dev.monobox.app</string>
  <key>CFBundleName</key><string>MonoBox</string>
  <key>CFBundleExecutable</key><string>monobox</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundleIconName</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$bundle_version</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSUIElement</key><true/>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
EOF
if ! output=$(codesign --force --sign - "$app" 2>&1); then
  echo "$output" >&2
  exit 1
fi
echo "$app"
