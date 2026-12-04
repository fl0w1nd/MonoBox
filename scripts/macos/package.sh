#!/bin/bash
# Packs a gpui-box.app built by bundle.sh into the macOS release assets, after checking its
# signatures: a disk image with the app and an /Applications link for first installs, and a
# tar.gz of the app for the in-app updater. Unpacks both again to check them. Prints the paths.
#
#   scripts/macos/package.sh [<app> [<out dir>]]
#     default target/release/gpui-box.app and target/release/dist
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
app="${1:-$root/target/release/gpui-box.app}"
out="${2:-$root/target/release/dist}"
. "$root/scripts/release/version.sh"

plist="$app/Contents/Info.plist"
version="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$plist")"
[ "$version" = "$(app_version "$root")" ] || { echo "$app is version $version, the workspace $(app_version "$root")" >&2; exit 1; }
executables=(MacOS/gpui-box Resources/helper/gpui-box-helper Resources/helper/sing-box Resources/helper/helper.sh)

# Every executable is signed (ad hoc) and the bundle seals the helper's files as resources.
check() {
  local bundle="$1" file
  for file in "${executables[@]}"; do
    [ -x "$bundle/Contents/$file" ] || { echo "$bundle/Contents/$file is not executable" >&2; return 1; }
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
  if [ -d "$mount/gpui-box.app" ]; then hdiutil detach -quiet "$mount" || true; fi
  rm -rf "$scratch"
}
trap cleanup EXIT
mkdir -p "$out" "$scratch/stage" "$scratch/unpacked" "$mount"
ditto "$app" "$scratch/stage/gpui-box.app"
dmg="$out/gpui-box-$version-macos-arm64.dmg"
archive="$out/gpui-box-$version-macos-arm64.tar.gz"
rm -f "$dmg" "$archive"

# AppleDouble files and extended attributes stay out of the archive; the signature is inside the
# bundle.
COPYFILE_DISABLE=1 tar --no-mac-metadata --no-xattrs -czf "$archive" -C "$scratch/stage" gpui-box.app
ln -s /Applications "$scratch/stage/Applications"
hdiutil create -quiet -volname gpui-box -srcfolder "$scratch/stage" -fs HFS+ -format ULMO "$dmg"

# macOS tar folds AppleDouble entries into the files they describe when it lists or extracts, so
# the entries are read raw.
appledouble="$(python3 -c '
import sys, tarfile
for name in tarfile.open(sys.argv[1]).getnames():
    if name.rsplit("/", 1)[-1].startswith("._"):
        print(name)
' "$archive")"
[ -z "$appledouble" ] || { printf '%s has AppleDouble files:\n%s\n' "$archive" "$appledouble" >&2; exit 1; }
tar -xzf "$archive" -C "$scratch/unpacked"
check "$scratch/unpacked/gpui-box.app"
diff <(listing "$app") <(listing "$scratch/unpacked/gpui-box.app") >&2

hdiutil attach -quiet -readonly -nobrowse -mountpoint "$mount" "$dmg"
[ "$(readlink "$mount/Applications")" = /Applications ] || { echo "$dmg has no /Applications link" >&2; exit 1; }
check "$mount/gpui-box.app"
diff <(listing "$app") <(listing "$mount/gpui-box.app") >&2
hdiutil detach -quiet "$mount"

echo "$dmg"
echo "$archive"
