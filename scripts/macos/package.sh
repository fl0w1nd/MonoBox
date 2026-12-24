#!/bin/bash
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
app="${1:-$root/target/release/MonoBox.app}"
out="${2:-$root/target/release/dist}"
. "$root/scripts/release/version.sh"

plist="$app/Contents/Info.plist"
version="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$plist")"
[ "$version" = "$(app_version "$root")" ] || { echo "$app is version $version, the workspace $(app_version "$root")" >&2; exit 1; }
executables=(MacOS/monobox Resources/helper/monobox-helper Resources/helper/sing-box Resources/helper/helper.sh)
docs=(monobox/agent.md sing-box/LICENSE sing-box/SOURCE sing-box/configuration/index.md)

check() {
  local bundle="$1" file
  for file in "${executables[@]}"; do
    [ -x "$bundle/Contents/$file" ] || { echo "$bundle/Contents/$file is not executable" >&2; return 1; }
  done
  for file in "${docs[@]}"; do
    [ -s "$bundle/Contents/Resources/docs/$file" ] || { echo "missing $bundle/Contents/Resources/docs/$file" >&2; return 1; }
  done
  codesign --verify --strict --deep "$bundle"
  for file in "${executables[@]:0:3}"; do
    codesign --verify --strict "$bundle/Contents/$file"
  done
}
listing() { (cd "$1" && find . | LC_ALL=C sort); }
check "$app"

scratch="$(mktemp -d)"
mount="$scratch/mount"
cleanup() {
  if [ -d "$mount/MonoBox.app" ]; then hdiutil detach -quiet "$mount" || true; fi
  rm -rf "$scratch"
}
trap cleanup EXIT
mkdir -p "$out" "$scratch/stage" "$scratch/unpacked" "$mount"
ditto "$app" "$scratch/stage/MonoBox.app"
dmg="$out/MonoBox-$version-macos-arm64.dmg"
archive="$out/MonoBox-$version-macos-arm64.tar.gz"
rm -f "$dmg" "$archive"

COPYFILE_DISABLE=1 tar --no-mac-metadata --no-xattrs -czf "$archive" -C "$scratch/stage" MonoBox.app
ln -s /Applications "$scratch/stage/Applications"
hdiutil create -quiet -volname MonoBox -srcfolder "$scratch/stage" -fs HFS+ -format ULMO "$dmg"

# macOS tar can merge AppleDouble entries into file metadata during extraction.
appledouble="$(python3 -c '
import sys, tarfile
for name in tarfile.open(sys.argv[1]).getnames():
    if name.rsplit("/", 1)[-1].startswith("._"):
        print(name)
' "$archive")"
[ -z "$appledouble" ] || { printf '%s has AppleDouble files:\n%s\n' "$archive" "$appledouble" >&2; exit 1; }
tar -xzf "$archive" -C "$scratch/unpacked"
check "$scratch/unpacked/MonoBox.app"
diff <(listing "$app") <(listing "$scratch/unpacked/MonoBox.app") >&2

hdiutil attach -quiet -readonly -nobrowse -mountpoint "$mount" "$dmg"
[ "$(readlink "$mount/Applications")" = /Applications ] || { echo "$dmg has no /Applications link" >&2; exit 1; }
check "$mount/MonoBox.app"
diff <(listing "$app") <(listing "$mount/MonoBox.app") >&2
hdiutil detach -quiet "$mount"

echo "$dmg"
echo "$archive"
