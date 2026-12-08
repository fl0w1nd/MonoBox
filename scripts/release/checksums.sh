#!/bin/bash
set -euo pipefail

[ $# -eq 2 ] || { echo "usage: $0 VERSION ASSETS" >&2; exit 2; }
. "$(dirname "$0")/version.sh"
version_numbers "$1" >/dev/null
names=()
while read -r _ _ _ name; do names+=("$name"); done < <(release_assets "$1")
cd "$2"
for name in "${names[@]}"; do
  [ -f "$name" ] || { echo "missing $2/$name" >&2; exit 1; }
done
shasum -a 256 "${names[@]}"
