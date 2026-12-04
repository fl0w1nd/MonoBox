#!/bin/bash
# Prints the helper and core versions a build ships, read from the built binaries, for the update
# manifest:
#
#   helper <version>
#   core <version>
#
#   scripts/release/component-versions.sh <gpui-box-helper> <sing-box>
set -euo pipefail

[ $# -eq 2 ] || { echo "usage: $0 HELPER SING_BOX" >&2; exit 2; }
helper="$("$1" --version | tr -d '\r')"
core="$("$2" version | tr -d '\r' | awk 'NR == 1')"
[[ $helper =~ ^gpui-box-helper\ ([^ ]+)$ ]] || { echo "unexpected $1 --version: $helper" >&2; exit 1; }
echo "helper ${BASH_REMATCH[1]}"
[[ $core =~ ^sing-box\ version\ ([^ ]+)$ ]] || { echo "unexpected $2 version: $core" >&2; exit 1; }
echo "core ${BASH_REMATCH[1]}"
