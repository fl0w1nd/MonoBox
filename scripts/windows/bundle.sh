#!/bin/bash
set -euo pipefail

profile="${1:-debug}"
arch="${2:-x86_64}"
case "$profile" in debug | release) ;; *) echo "profile: debug or release, not $profile" >&2; exit 2 ;; esac
case "$arch" in x86_64 | aarch64) ;; *) echo "arch: x86_64 or aarch64, not $arch" >&2; exit 2 ;; esac
target="$arch-pc-windows-msvc"
root="$(cd "$(dirname "$0")/../.." && pwd)"
out="$root/target/$target/$profile"
dir="$out/monobox"
singbox="${SING_BOX:-$root/.cache/bin/$target/sing-box.exe}"

[ -f "$singbox" ] || { echo "missing sing-box at $singbox (set SING_BOX)" >&2; exit 1; }
[ -d "$root/.cache/docs/sing-box" ] || { echo "missing sing-box docs at $root/.cache/docs/sing-box" >&2; exit 1; }
flags=()
[ "$profile" = release ] && flags=(--release)
GPUI_SHADERS_DIR="$("$root/scripts/windows/shaders.sh")"
export GPUI_SHADERS_DIR
build() {
  cargo xwin build --manifest-path "$root/Cargo.toml" --cross-compiler clang --target "$target" ${flags[@]+"${flags[@]}"} "$@" >&2
}
build -p helperd
if [ "$profile" = debug ]; then build -p app --features driver; else build -p app; fi

rm -rf "$dir"
mkdir -p "$dir/helper"
cp "$out/monobox.exe" "$dir/"
cp "$out/monobox-helper.exe" "$dir/helper/"
cp "$singbox" "$dir/helper/sing-box.exe"
cp -R "$root/.cache/docs" "$dir/docs"
cp -R "$root/agent-docs" "$dir/docs/monobox"
cronet="$(dirname "$singbox")/libcronet.dll"
[ ! -f "$cronet" ] || cp "$cronet" "$dir/helper/"
echo "$dir"
