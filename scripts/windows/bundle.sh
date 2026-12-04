#!/bin/bash
# Cross-compiles gpui-box and GPUI-Box Helper for Windows and lays them out as the app runs
# from: gpui-box.exe, and helper\ with gpui-box-helper.exe, sing-box.exe and, when it sits beside
# sing-box.exe, libcronet.dll. A debug gpui-box.exe opens a console window with its log. Prints
# the layout's directory.
#
#   scripts/windows/bundle.sh [debug|release] [x86_64|aarch64]
#     -> target/<arch>-pc-windows-msvc/<profile>/gpui-box/
#
# sing-box comes from $SING_BOX, default .cache/bin/<arch>-pc-windows-msvc/sing-box.exe.
set -euo pipefail

profile="${1:-debug}"
arch="${2:-x86_64}"
case "$profile" in debug | release) ;; *) echo "profile: debug or release, not $profile" >&2; exit 2 ;; esac
case "$arch" in x86_64 | aarch64) ;; *) echo "arch: x86_64 or aarch64, not $arch" >&2; exit 2 ;; esac
target="$arch-pc-windows-msvc"
root="$(cd "$(dirname "$0")/../.." && pwd)"
out="$root/target/$target/$profile"
dir="$out/gpui-box"
singbox="${SING_BOX:-$root/.cache/bin/$target/sing-box.exe}"

[ -f "$singbox" ] || { echo "missing sing-box at $singbox (set SING_BOX)" >&2; exit 1; }
flags=()
[ "$profile" = release ] && flags=(--release)
# helperd on its own: built with app, it would get the features app enables in shared dependencies.
for package in helperd app; do
  cargo xwin build --manifest-path "$root/Cargo.toml" --cross-compiler clang --target "$target" -p "$package" ${flags[@]+"${flags[@]}"} >&2
done

rm -rf "$dir"
mkdir -p "$dir/helper"
cp "$out/gpui-box.exe" "$dir/"
cp "$out/gpui-box-helper.exe" "$dir/helper/"
cp "$singbox" "$dir/helper/sing-box.exe"
cronet="$(dirname "$singbox")/libcronet.dll"
[ ! -f "$cronet" ] || cp "$cronet" "$dir/helper/"
echo "$dir"
