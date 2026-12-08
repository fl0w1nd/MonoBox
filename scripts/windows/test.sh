#!/bin/bash
set -euo pipefail

profile=debug
arch=x86_64
while [ $# -gt 0 ] && [ "$1" != -- ]; do
    case "$1" in
        debug | release) profile="$1" ;;
        x86_64 | aarch64) arch="$1" ;;
        *) echo "usage: $0 [debug|release] [x86_64|aarch64] [-- <test executable args>]" >&2; exit 2 ;;
    esac
    shift
done
[ "${1:-}" = -- ] && shift
target="$arch-pc-windows-msvc"
host="${WINDOWS_HOST:-windows}"
remote="${WINDOWS_DIR:-Documents/Project/MonoBox}"
root="$(cd "$(dirname "$0")/../.." && pwd)"

flags=()
[ "$profile" = release ] && flags=(--release)
list="$(
    cargo xwin test --manifest-path "$root/Cargo.toml" --cross-compiler clang --target "$target" \
        --workspace --no-run --message-format=json ${flags[@]+"${flags[@]}"} |
        jq -r 'select(.reason == "compiler-artifact" and .profile.test and .executable != null) | .executable'
)"
[ -n "$list" ] || { echo "no test executables" >&2; exit 1; }
exes=()
while IFS= read -r exe; do exes+=("$exe"); done <<< "$list"

"$(dirname "$0")/sync.sh" "${exes[@]}" \
    "$root/target/$target/$profile/monobox-helper.exe" "$root/.cache/bin/$target/sing-box.exe"

args=""
for a in "$@"; do args+=" '${a//\'/\'\'}'"; done
failed=()
for exe in "${exes[@]}"; do
    rel="${exe#"$root"/}"
    echo "== $rel" >&2
    if ! ssh "$host" "Set-Location '$remote'; & '.\\${rel//\//\\}'$args; exit \$LASTEXITCODE"; then
        failed+=("$rel")
    fi
done

if [ ${#failed[@]} -gt 0 ]; then
    printf 'failed: %s\n' "${failed[@]}" >&2
    exit 1
fi
