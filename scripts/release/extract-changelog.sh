#!/bin/bash
# Prints one version's section of CHANGELOG.md, the release notes.
#
#   scripts/release/extract-changelog.sh <X.Y.Z[-pre] | vX.Y.Z[-pre]> [changelog]
set -euo pipefail

[ $# -ge 1 ] && [ $# -le 2 ] || { echo "usage: $0 VERSION [CHANGELOG]" >&2; exit 2; }
version="${1#v}"
changelog="${2:-$(cd "$(dirname "$0")/../.." && pwd)/CHANGELOG.md}"
[ -f "$changelog" ] || { echo "missing $changelog" >&2; exit 1; }

status=0
body="$(awk -v heading="## [$version]" '
  { sub(/\r$/, "") }
  /^## \[(Unreleased|[0-9]+\.[0-9]+\.[0-9]+[^]]*)\]/ {
    if (found) exit
    if ($0 == heading || index($0, heading " - ") == 1) found = 1
    next
  }
  found { lines[++n] = $0; if ($0 ~ /[^ \t]/) { if (!first) first = n; last = n } }
  END {
    if (!found) exit 3
    if (!first) exit 4
    for (i = first; i <= last; i++) print lines[i]
  }' "$changelog")" || status=$?
case $status in
  0) printf '%s\n' "$body" ;;
  3) echo "no section for $version in $changelog" >&2; exit 1 ;;
  4) echo "empty section for $version in $changelog" >&2; exit 1 ;;
  *) exit "$status" ;;
esac
