#!/bin/bash
# Prints the version of the sing-box a build ships, read from the binary, for the update manifest.
#
#   scripts/release/core-version.sh <sing-box>
set -euo pipefail

[ $# -eq 1 ] || { echo "usage: $0 SING_BOX" >&2; exit 2; }
core="$("$1" version | tr -d '\r' | awk 'NR == 1')"
[[ $core =~ ^sing-box\ version\ ([^ ]+)$ ]] || { echo "unexpected $1 version: $core" >&2; exit 1; }
echo "${BASH_REMATCH[1]}"
