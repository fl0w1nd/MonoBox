#!/bin/bash
set -euo pipefail

host="${WINDOWS_HOST:-windows}"
remote="${WINDOWS_DIR:-Documents/Project/MonoBox}"
root="$(cd "$(dirname "$0")/../.." && pwd)"

[ $# -gt 0 ] || { echo "usage: $0 <path>..." >&2; exit 2; }
paths=()
for p in "$@"; do
    abs="$(cd "$(dirname "$p")" && pwd)/$(basename "$p")"
    case "$abs" in
        "$root"/*) paths+=("${abs#"$root"/}") ;;
        *) echo "not in the repository: $p" >&2; exit 2 ;;
    esac
done

cd "$root"
rsync -rtR --delete --mkpath "${paths[@]}" "$host:$remote/"
