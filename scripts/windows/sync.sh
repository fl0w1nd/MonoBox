#!/bin/bash
# Copies paths of the repository to the Windows machine over ssh, each at the same place under
# the directory there: target/x86_64-pc-windows-msvc/debug/gpui-box -> <dir>\target\...\gpui-box.
# Only changed files are sent; files gone here from a copied directory are deleted there.
#
#   scripts/windows/sync.sh <path>...   paths in the repository, relative or absolute
#
# WINDOWS_HOST is the ssh host (default windows), WINDOWS_DIR the directory there relative to
# the user's home (default Documents/Project/gpui-box). Needs rsync on both ends.
set -euo pipefail

host="${WINDOWS_HOST:-windows}"
remote="${WINDOWS_DIR:-Documents/Project/gpui-box}"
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
