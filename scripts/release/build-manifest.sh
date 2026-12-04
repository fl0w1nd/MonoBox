#!/bin/bash
# Prints the update manifest of a release (schema_version 1) for one channel, from the release
# assets in a directory.
#
#   scripts/release/build-manifest.sh <stable|beta> <version> <assets dir> <notes file> \
#     <helper version> <core version> [<pub date>]
#
# GITHUB_REPOSITORY (owner/name) sets the download and release URLs; the pub date defaults to now
# (UTC, ISO 8601).
set -euo pipefail

[ $# -ge 6 ] && [ $# -le 7 ] || {
  echo "usage: $0 CHANNEL VERSION ASSETS NOTES HELPER_VERSION CORE_VERSION [PUB_DATE]" >&2
  exit 2
}
channel="$1" version="$2" assets="$3" notes="$4" helper="$5" core="$6"
pub_date="${7:-$(date -u +%Y-%m-%dT%H:%M:%SZ)}"
. "$(dirname "$0")/version.sh"

case "$channel" in stable | beta) ;; *) echo "channel: stable or beta, not $channel" >&2; exit 2 ;; esac
version_numbers "$version" >/dev/null
[ "$channel" = beta ] || [[ $version != *-* ]] || { echo "the stable channel takes no pre-release ($version)" >&2; exit 1; }
[[ $pub_date =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z$ ]] || { echo "pub date $pub_date is not UTC ISO 8601" >&2; exit 1; }
[ -f "$notes" ] || { echo "missing $notes" >&2; exit 1; }
[ -n "$helper" ] && [ -n "$core" ] || { echo "empty helper or core version" >&2; exit 1; }
repo="${GITHUB_REPOSITORY:?GITHUB_REPOSITORY (owner/name) is not set}"
download="https://github.com/$repo/releases/download/v$version"

entries="$(release_assets "$version" | while read -r platform role format name; do
  file="$assets/$name"
  [ -f "$file" ] || { echo "missing $file" >&2; exit 1; }
  sha256="$(shasum -a 256 "$file" | cut -d ' ' -f 1)"
  size="$(wc -c <"$file" | tr -d ' ')"
  jq -cn --arg platform "$platform" --arg role "$role" --arg url "$download/$name" --arg sha256 "$sha256" \
    --argjson size "$size" --arg format "$format" \
    '{platform: $platform, role: $role, file: {url: $url, sha256: $sha256, size: $size, format: $format}}'
done)"

jq -n --arg version "$version" --arg channel "$channel" --arg pub_date "$pub_date" \
  --arg release_url "https://github.com/$repo/releases/tag/v$version" --rawfile notes "$notes" \
  --arg helper "$helper" --arg core "$core" --argjson entries "$(jq -s . <<<"$entries")" '{
    schema_version: 1,
    version: $version,
    channel: $channel,
    pub_date: $pub_date,
    release_url: $release_url,
    notes: ($notes | sub("\\s+$"; "")),
    helper_version: $helper,
    core_version: $core,
    assets: (reduce $entries[] as $e ({}; .[$e.platform][$e.role] = $e.file))
  }'
