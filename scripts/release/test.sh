#!/bin/bash
# Tests the release scripts.
set -uo pipefail

dir="$(cd "$(dirname "$0")" && pwd)"
. "$dir/version.sh"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
failures=0
fail() { echo "FAIL: $*" >&2; failures=$((failures + 1)); }
expect() { [ "$2" = "$3" ] || fail "$1: expected [$3], got [$2]"; }

# app_version
expect "app_version of the workspace" "$(app_version "$dir/../..")" \
  "$(cargo metadata --no-deps --format-version 1 --manifest-path "$dir/../../Cargo.toml" |
    grep -o '"name":"app","version":"[^"]*"' | sed 's/.*"version":"//; s/"$//')"
mkdir -p "$scratch/ws"
cat > "$scratch/ws/Cargo.toml" <<'TOML'
[package]
version = "9.9.9"

[workspace.package]
edition = "2024"
version   =  "1.2.3-rc.4"

[dependencies]
version = "8.8.8"
TOML
expect "app_version reads only [workspace.package]" "$(app_version "$scratch/ws")" "1.2.3-rc.4"
printf '[workspace.package]\r\nversion = "2.0.0"\r\n' > "$scratch/ws/Cargo.toml"
expect "app_version with CRLF" "$(app_version "$scratch/ws")" "2.0.0"
printf '[ workspace.package ] # app\n  version = "2.0.1" # release\n' > "$scratch/ws/Cargo.toml"
expect "app_version with spacing and comments" "$(app_version "$scratch/ws")" "2.0.1"
printf "[workspace.package]\nversion = '2.0.2'\n" > "$scratch/ws/Cargo.toml"
expect "app_version with a literal string" "$(app_version "$scratch/ws")" "2.0.2"
printf '[package]\nversion = "1.0.0"\n' > "$scratch/ws/Cargo.toml"
app_version "$scratch/ws" >/dev/null 2>&1 && fail "app_version without [workspace.package] succeeded"

# bundle_version
expect "release" "$(bundle_version 0.2.0)" "0.2.65535"
expect "beta" "$(bundle_version 0.2.0-beta.1)" "0.2.20001"
expect "next patch" "$(bundle_version 0.2.1-alpha.0)" "0.2.110000"
ordered=(0.1.9 0.2.0-alpha.0 0.2.0-alpha.9999 0.2.0-beta.0 0.2.0-beta.2 0.2.0-beta.10 0.2.0-rc.1
  0.2.0 0.2.1-alpha.1 0.2.1 0.2.10-beta.1 0.2.10 0.3.0-alpha.1 1.0.0)
previous=""
for version in "${ordered[@]}"; do
  current="$(bundle_version "$version")" || { fail "bundle_version $version"; continue; }
  [[ $current =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "$version maps to $current, not three integers"
  if [ -n "$previous" ]; then
    IFS=. read -r a b c <<<"$previous"
    IFS=. read -r x y z <<<"$current"
    ((x > a || (x == a && (y > b || (y == b && z > c))))) || fail "$previous is not below $current ($version)"
  fi
  previous="$current"
done
for version in 0.2 0.2.0.1 v0.2.0 0.2.0-beta 0.2.0-beta.01 0.2.0-beta.10000 0.2.0-gamma.1 \
  0.2.0-beta.1.2 0.2.0+build.1 01.2.0 0.2.0-BETA.1 0.65536.0 0.0.65536 0.0.99999999999999999999 ""; do
  bundle_version "$version" >/dev/null 2>&1 && fail "bundle_version accepted [$version]"
done

# extract-changelog.sh
extract="$dir/extract-changelog.sh"
cat > "$scratch/CHANGELOG.md" <<'MD'
# 变更日志

## [Unreleased]

## [0.2.0] - 2026-02-01

### 新增

- 正式版条目

## [0.2.0-beta.1] - 2026-01-15

### 修复

- 测试版条目

## [0.1.0] - 2026-01-01

## [0.0.1] - 2025-12-01

### 新增

- 最早的条目
  - 嵌套条目


MD
expect "stable" "$("$extract" 0.2.0 "$scratch/CHANGELOG.md")" $'### 新增\n\n- 正式版条目'
expect "v prefix" "$("$extract" v0.2.0-beta.1 "$scratch/CHANGELOG.md")" $'### 修复\n\n- 测试版条目'
printf '## [1.0.0] - 2026-01-01\r\n\r\n### 新增\r\n\r\n- 条目\r\n\r\n## [0.9.0] - 2025-01-01\r\n\r\n' > "$scratch/crlf.md"
expect "CRLF" "$("$extract" 1.0.0 "$scratch/crlf.md")" $'### 新增\n\n- 条目'
"$extract" 0.9.0 "$scratch/crlf.md" >/dev/null 2>&1 && fail "extract of a blank CRLF section succeeded"
printf '## [1.0.0] - 2026-01-01\n\n```md\n## Example\n## [Link](https://example.org)\n```\n\n- 之后的条目\n' > "$scratch/fence.md"
expect "non-version heading" "$("$extract" 1.0.0 "$scratch/fence.md")" $'```md\n## Example\n## [Link](https://example.org)\n```\n\n- 之后的条目'
expect "last section" "$("$extract" 0.0.1 "$scratch/CHANGELOG.md")" $'### 新增\n\n- 最早的条目\n  - 嵌套条目'
for version in 0.1.0 Unreleased 0.3.0 0.2 0.2.0-beta; do
  "$extract" "$version" "$scratch/CHANGELOG.md" >/dev/null 2>&1 && fail "extract $version succeeded"
done
"$extract" 0.2.0 "$scratch/missing.md" >/dev/null 2>&1 && fail "extract from a missing file succeeded"
"$extract" >/dev/null 2>&1 && fail "extract without arguments succeeded"

# version_numbers, version_compare, supersedes
expect "numbers of a release" "$(version_numbers 1.2.3)" "1 2 3 65535"
expect "numbers of an rc" "$(version_numbers 1.2.3-rc.4)" "1 2 3 30004"
for i in "${!ordered[@]}"; do
  for j in "${!ordered[@]}"; do
    want=0
    [ "$i" -lt "$j" ] && want=-1
    [ "$i" -gt "$j" ] && want=1
    expect "compare ${ordered[i]} ${ordered[j]}" "$(version_compare "${ordered[i]}" "${ordered[j]}")" "$want"
  done
done
version_compare 0.2.0 v0.2.0 >/dev/null 2>&1 && fail "version_compare accepted v0.2.0"
supersedes 0.2.0-beta.1 "" || fail "a first beta does not take over an empty channel"
supersedes 0.2.0 0.2.0-beta.2 || fail "0.2.0 does not take over 0.2.0-beta.2"
supersedes 0.2.0-beta.2 0.2.0-beta.2 || fail "a release does not take over its own version again"
supersedes 0.1.2 0.2.0-beta.1 && fail "the patch 0.1.2 takes over 0.2.0-beta.1"
supersedes 0.2.0-beta.3 0.2.0 && fail "0.2.0-beta.3 takes over 0.2.0"
supersedes 0.2.0 garbage >/dev/null 2>&1
expect "supersedes with an unreadable current version" "$?" 2

# prune_releases
dirs=$'v0.1.0\nv0.2.0-beta.1\nv0.2.0\nv0.2.1\nv0.3.0-beta.1\nv0.3.0-beta.2\nv0.3.0\nv0.3.1-rc.1\nv0.0.10\nv0.0.1\nv0.1.0'
dirs+=$'\nnotes\nv0.4\n0.5.0\nv0.2.0-beta.01\nv1.0.0/x\n'
expect "prune the oldest" "$(prune_releases 3 2 <<<"$dirs" | tr '\n' ' ')" "v0.3.0-beta.1 v0.2.0-beta.1 v0.1.0 v0.0.10 v0.0.1 "
expect "prune around protected versions" "$(prune_releases 3 2 0.0.1 0.2.0-beta.1 <<<"$dirs" | tr '\n' ' ')" "v0.3.0-beta.1 v0.1.0 v0.0.10 "
expect "prune a version that prefixes a protected one" "$(prune_releases 3 2 0.0.10 <<<"$dirs" | tr '\n' ' ')" "v0.3.0-beta.1 v0.2.0-beta.1 v0.1.0 v0.0.1 "
expect "prune all but protected" "$(prune_releases 0 0 0.3.0 <<<"$dirs" | tr '\n' ' ')" \
  "v0.3.1-rc.1 v0.3.0-beta.2 v0.3.0-beta.1 v0.2.1 v0.2.0 v0.2.0-beta.1 v0.1.0 v0.0.10 v0.0.1 "
expect "prune within the counts" "$(prune_releases 9 9 <<<"$dirs")" ""
expect "prune a last line without a newline" "$(printf 'v0.2.0\nv0.1.0' | prune_releases 1 0)" "v0.1.0"
expect "prune nothing" "$(prune_releases 3 2 </dev/null)" ""
expect "prune only other names" "$(printf 'notes\nv0.4\n' | prune_releases 0 0)" ""
prune_releases 3 x </dev/null >/dev/null 2>&1 && fail "prune_releases with a count that is not a number"

# previous_release
tags=$'v0.1.0\nv0.2.0-beta.1\nv0.1.1\nchannel-beta\nv0.2.0-rc.1\nv0.2.0\nv0.2.1-beta.1\nv0.1.1\nv0.4\n0.1.5\nv0.2.0-beta.01\nv0.3.0'
expect "previous of a pre-release" "$(previous_release 0.2.0-rc.2 <<<"$tags")" v0.2.0-rc.1
expect "previous of a pre-release after a release" "$(previous_release 0.2.1-beta.2 <<<"$tags")" v0.2.1-beta.1
expect "previous of the first pre-release of a line" "$(previous_release 0.2.1-beta.1 <<<"$tags")" v0.2.0
expect "previous of a pre-release below every release" "$(previous_release 0.2.0-beta.2 <<<"$tags")" v0.2.0-beta.1
expect "previous of a release skips pre-releases" "$(previous_release 0.2.0 <<<"$tags")" v0.1.1
expect "previous of a patch to an older line" "$(previous_release 0.1.2 <<<"$tags")" v0.1.1
expect "previous of a published version" "$(previous_release 0.3.0 <<<"$tags")" v0.2.0
expect "previous without a newline at the end" "$(printf 'v0.1.0\nv0.1.1' | previous_release 0.2.0)" v0.1.1
expect "previous of the first version" "$(previous_release 0.0.1 <<<"$tags")" ""
previous_release 0.0.1 </dev/null >/dev/null || fail "previous_release without a release failed"
expect "previous of the first release after pre-releases" "$(printf 'v1.0.0-beta.1\nv1.0.0-rc.1\n' | previous_release 1.0.0)" ""
expect "previous among other tags only" "$(printf 'channel-beta\nv0.4\n' | previous_release 0.2.0-beta.1)" ""
previous_release v0.2.0 </dev/null >/dev/null 2>&1 && fail "previous_release accepted v0.2.0"

# build-manifest.sh, checksums.sh, release-notes.sh
assets="$scratch/assets"
mkdir -p "$assets"
while read -r _ _ _ name; do printf '%s' "$name" > "$assets/$name"; done < <(release_assets 0.2.0)
printf '### 新增\n\n- 条目\n\n' > "$scratch/notes.md"
manifest() { GITHUB_REPOSITORY=o/r "$dir/build-manifest.sh" "$@"; }
json="$(manifest stable 0.2.0 "$assets" "$scratch/notes.md" 1.15.0 2026-02-01T00:00:00Z)" || fail "build-manifest"
expect "manifest keys" "$(jq -c 'keys_unsorted' <<<"$json")" \
  '["schema_version","version","channel","pub_date","release_url","notes","core_version","assets"]'
expect "manifest fields" "$(jq -c '[.schema_version, .version, .channel, .pub_date, .release_url, .notes, .core_version]' <<<"$json")" \
  '[1,"0.2.0","stable","2026-02-01T00:00:00Z","https://github.com/o/r/releases/tag/v0.2.0","### 新增\n\n- 条目","1.15.0"]'
expect "manifest platforms" "$(jq -c '.assets | map_values(keys)' <<<"$json")" \
  '{"macos-arm64":["archive","disk_image"],"windows-x86_64":["archive","installer"],"windows-aarch64":["archive","installer"]}'
name=MonoBox-0.2.0-windows-aarch64-setup.exe
expect "manifest asset" "$(jq -c '.assets["windows-aarch64"].installer' <<<"$json")" \
  "{\"url\":\"https://github.com/o/r/releases/download/v0.2.0/$name\",\"sha256\":\"$(printf '%s' "$name" | shasum -a 256 | cut -d ' ' -f 1)\",\"size\":${#name},\"format\":\"exe\"}"
expect "manifest formats" "$(jq -c '[.assets[][] | .format] | sort' <<<"$json")" '["dmg","exe","exe","tar.gz","zip","zip"]'
manifest beta 0.2.0 "$assets" "$scratch/notes.md" 1.15.0 >/dev/null || fail "a stable version in the beta channel"
manifest stable 0.2.0-beta.1 "$assets" "$scratch/notes.md" 1.15.0 >/dev/null 2>&1 && fail "a pre-release in the stable channel"
manifest nightly 0.2.0 "$assets" "$scratch/notes.md" 1.15.0 >/dev/null 2>&1 && fail "an unknown channel"
manifest stable 0.2.0 "$assets" "$scratch/notes.md" "" >/dev/null 2>&1 && fail "an empty core version"
manifest stable 0.2.0 "$assets" "$scratch/notes.md" 1.15.0 2026-02-01 >/dev/null 2>&1 && fail "a date without a time"
manifest stable 0.2.0 "$assets" "$scratch/missing.md" 1.15.0 >/dev/null 2>&1 && fail "missing notes"
GITHUB_REPOSITORY="" "$dir/build-manifest.sh" stable 0.2.0 "$assets" "$scratch/notes.md" 1.15.0 >/dev/null 2>&1 &&
  fail "a manifest without GITHUB_REPOSITORY"
"$dir/checksums.sh" 0.2.0 "$assets" > "$assets/SHA256SUMS" || fail "checksums.sh"
expect "checksum lines" "$(wc -l < "$assets/SHA256SUMS" | tr -d ' ')" 6
(cd "$assets" && shasum -a 256 -c SHA256SUMS >/dev/null) || fail "SHA256SUMS does not verify"
mv "$assets/MonoBox-0.2.0-macos-arm64.dmg" "$scratch/"
manifest stable 0.2.0 "$assets" "$scratch/notes.md" 1.15.0 >/dev/null 2>&1 && fail "a manifest with a missing asset"
"$dir/checksums.sh" 0.2.0 "$assets" >/dev/null 2>&1 && fail "checksums with a missing asset"
body="$("$dir/release-notes.sh" 0.2.0 "$scratch/CHANGELOG.md")" || fail "release-notes.sh"
[[ $body == $'### 新增\n\n- 正式版条目\n\n---\n\n### 首次安装\n'* ]] || fail "release notes: $body"
"$dir/release-notes.sh" 0.3.0 "$scratch/CHANGELOG.md" >/dev/null 2>&1 && fail "release notes without a section"

# core-version.sh, with a stand-in that prints as sing-box does
printf '#!/bin/sh\nprintf "sing-box version 1.15.0-alpha.1\\r\\n\\r\\nEnvironment: go1.26\\r\\n"\n' > "$scratch/sing-box"
printf '#!/bin/sh\nprintf "monobox-helper 0.1.2\\n"\n' > "$scratch/other"
chmod +x "$scratch/sing-box" "$scratch/other"
expect "core version" "$("$dir/core-version.sh" "$scratch/sing-box")" 1.15.0-alpha.1
"$dir/core-version.sh" "$scratch/other" >/dev/null 2>&1 && fail "core version of another binary"
"$dir/core-version.sh" "$scratch/missing" >/dev/null 2>&1 && fail "core version of a missing core"

if [ "$failures" -ne 0 ]; then
  echo "$failures failure(s)" >&2
  exit 1
fi
echo ok
