#!/bin/bash
# Tests version.sh and extract-changelog.sh.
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

if [ "$failures" -ne 0 ]; then
  echo "$failures failure(s)" >&2
  exit 1
fi
echo ok
