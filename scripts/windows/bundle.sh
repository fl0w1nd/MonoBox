#!/bin/bash
# Cross-compiles gpui-box and GPUI-Box Helper for Windows on ARM and lays them out as the app
# runs from: gpui-box.exe, and helper\ with gpui-box-helper.exe and sing-box.exe. The VM runs it
# in place from the shared folder. A debug gpui-box.exe opens a console window with its log.
#
#   scripts/windows/bundle.sh [debug|release]   -> target/aarch64-pc-windows-msvc/<profile>/gpui-box/
#
# sing-box comes from $SING_BOX, default .cache/bin/aarch64-pc-windows-msvc/sing-box.exe.
set -euo pipefail

profile="${1:-debug}"
target=aarch64-pc-windows-msvc
root="$(cd "$(dirname "$0")/../.." && pwd)"
out="$root/target/$target/$profile"
dir="$out/gpui-box"
singbox="${SING_BOX:-$root/.cache/bin/$target/sing-box.exe}"

[ -f "$singbox" ] || { echo "missing sing-box at $singbox (set SING_BOX)" >&2; exit 1; }
flags=()
[ "$profile" = release ] && flags=(--release)
cargo xwin build --manifest-path "$root/Cargo.toml" --cross-compiler clang --target "$target" -p app -p helperd ${flags[@]+"${flags[@]}"} >&2

rm -rf "$dir"
mkdir -p "$dir/helper"
cp "$out/gpui-box.exe" "$dir/"
cp "$out/gpui-box-helper.exe" "$singbox" "$dir/helper/"
echo "$dir"
