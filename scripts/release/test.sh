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

# check-helper-version.sh, run from a copy inside a scratch repository
repo="$scratch/repo"
mkdir -p "$repo/scripts/release" "$repo/scripts/macos" "$repo/crates/helperd" "$repo/crates/lifecycle" \
  "$repo/crates/winres" "$repo/crates/app"
cp "$dir/check-helper-version.sh" "$repo/scripts/release/"
cat > "$repo/Cargo.toml" <<'TOML'
[workspace.package]
version = "1.0.0"

[workspace.dependencies]
serde = "1"
TOML
printf '[package]\nname = "helperd"\nversion = "1.0.0"\n' > "$repo/crates/helperd/Cargo.toml"
for f in crates/lifecycle/lib.rs crates/winres/lib.rs crates/app/main.rs scripts/macos/helper.sh; do
  echo "// $f" > "$repo/$f"
done
registry="registry+https://github.com/rust-lang/crates.io-index"
lock() { # app version, gpui version, the serde helperd depends on, what lifecycle depends on
  local lifecycle_dependencies=""
  [ -z "${4:-}" ] || lifecycle_dependencies="$(printf 'dependencies = [\n "%s",\n]' "$4")"
  cat > "$repo/Cargo.lock" <<LOCK
version = 4

[[package]]
name = "app"
version = "$1"
dependencies = [
 "gpui",
 "serde 1.0.0",
]

[[package]]
name = "gpui"
version = "$2"
source = "$registry"
checksum = "gpui-$2"

[[package]]
name = "helperd"
version = "1.0.0"
dependencies = [
 "lifecycle",
 "$3",
]

[[package]]
name = "lifecycle"
version = "0.1.0"
$lifecycle_dependencies

[[package]]
name = "serde"
version = "1.0.0"
source = "$registry"
checksum = "serde-1.0.0"

[[package]]
name = "serde"
version = "1.0.1"
source = "$registry"
checksum = "serde-1.0.1"

[[package]]
name = "serde"
version = "1.0.1"
source = "git+https://example.com/serde#0123"

[[patch.unused]]
name = "helperd"
version = "9.9.9"
LOCK
}
serde="serde 1.0.1 ($registry)"
lock 1.0.0 0.1.0 "$serde"
git -C "$repo" init -q && git -C "$repo" add -A &&
  git -C "$repo" -c user.name=t -c user.email=t@t commit -q -m base && git -C "$repo" tag base
gate() { "$repo/scripts/release/check-helper-version.sh" base >/dev/null 2>&1; }
gate_error() { { "$repo/scripts/release/check-helper-version.sh" "$@" >/dev/null; } 2>&1; echo "exit $?"; }
commit() { git -C "$repo" add -A && git -C "$repo" -c user.name=t -c user.email=t@t commit -q --allow-empty -m "$1"; }
reset() { git -C "$repo" reset -q --hard base; }
bump_helper() { sed -i.bak 's/^version = "1.0.0"/version = "1.1.0"/' "$repo/crates/helperd/Cargo.toml" && rm "$repo/crates/helperd/Cargo.toml.bak"; }

gate || fail "gate: nothing changed"
sed -i.bak 's/^version = "1.0.0"/version = "2.0.0"/' "$repo/Cargo.toml" && rm "$repo/Cargo.toml.bak"
echo change >> "$repo/crates/app/main.rs"
lock 2.0.0 0.2.0 "$serde"
commit "app-only release"
gate || fail "gate: an app version, app code and app dependency change needs no helper bump"
for f in crates/lifecycle/lib.rs crates/winres/lib.rs scripts/macos/helper.sh; do
  reset
  echo change >> "$repo/$f"
  commit "$f"
  gate && fail "gate: $f changed without a helper bump"
  bump_helper
  commit "bump"
  gate || fail "gate: $f changed with a helper bump"
done
for change in "serde 1.0.0|" "serde 1.0.1 (git+https://example.com/serde#0123)|" "$serde|$serde"; do
  reset
  lock 1.0.0 0.1.0 "${change%|*}" "${change#*|}"
  commit "$change"
  case "$(gate_error base)" in
    *"changed locked dependencies"*"exit 1") ;;
    *) fail "gate: helperd's locked dependencies changed ($change) without a helper bump" ;;
  esac
done
reset
printf 'serde = { version = "1", features = ["derive"] }\n' >> "$repo/Cargo.toml"
commit "workspace dependency"
gate && fail "gate: a workspace dependency changed without a helper bump"
for ref in "serde 1.0.1|ambiguous dependency serde 1.0.1" "serde 9.9.9|unresolved dependency serde 9.9.9" \
  "serde 1.0.0 (git+https://example.com/serde#0123)|unresolved dependency serde 1.0.0 (git+"; do
  reset
  lock 1.0.0 0.1.0 "${ref%|*}"
  bump_helper
  commit "${ref%|*}"
  case "$(gate_error base)" in *"${ref#*|}"*"exit 1") ;; *) fail "gate: helperd depending on ${ref%|*} is not an error" ;; esac
done
reset
echo "version = 4" > "$repo/Cargo.lock"
commit "no helperd"
git -C "$repo" tag broken
lock 1.0.0 0.1.0 "$serde"
bump_helper
commit "helperd back"
case "$(gate_error broken)" in *"no single helperd"*"exit 1") ;; *) fail "gate: a base lock without helperd is not an error" ;; esac
case "$(gate_error base broken)" in *"no single helperd"*"exit 1") ;; *) fail "gate: a target lock without helperd is not an error" ;; esac
reset
"$repo/scripts/release/check-helper-version.sh" >/dev/null 2>&1
expect "gate without arguments" "$?" 2
"$repo/scripts/release/check-helper-version.sh" no-such-ref >/dev/null 2>&1 && fail "gate with an unknown base succeeded"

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

# previous_release_tag
tags="$scratch/tags"
git init -q "$tags"
previous() { (cd "$tags" && previous_release_tag "$@"); }
tagged() { git -C "$tags" -c user.name=t -c user.email=t@t commit -q --allow-empty -m "$1" && git -C "$tags" tag "$1"; }
git -C "$tags" -c user.name=t -c user.email=t@t commit -q --allow-empty -m start
expect "no tags" "$(previous HEAD 0.1.0 2>&1)" ""
tagged v0.1.0
tagged v0.2.0-beta.1
git -C "$tags" tag channel-beta
git -C "$tags" tag vnext
git -C "$tags" tag v0.2.0-beta.10
tagged v0.2.0-beta.2
git -C "$tags" branch maintenance v0.1.0
git -C "$tags" checkout -q maintenance
tagged v0.1.1
git -C "$tags" checkout -q -
expect "first release" "$(previous v0.1.0 0.1.0)" ""
expect "a higher tag in the history is not previous" "$(previous v0.2.0-beta.2 0.2.0-beta.2)" "v0.2.0-beta.1"
expect "stable on a beta's commit" "$(previous v0.2.0-beta.2 0.2.0)" "v0.2.0-beta.10"
expect "maintenance patch" "$(previous v0.1.1 0.1.1)" "v0.1.0"
previous no-such-ref 1.0.0 >/dev/null 2>&1 && fail "previous_release_tag of an unknown ref succeeded"

# build-manifest.sh, checksums.sh, release-notes.sh
assets="$scratch/assets"
mkdir -p "$assets"
while read -r _ _ _ name; do printf '%s' "$name" > "$assets/$name"; done < <(release_assets 0.2.0)
printf '### 新增\n\n- 条目\n\n' > "$scratch/notes.md"
manifest() { GITHUB_REPOSITORY=o/r "$dir/build-manifest.sh" "$@"; }
json="$(manifest stable 0.2.0 "$assets" "$scratch/notes.md" 0.1.0 1.15.0 2026-02-01T00:00:00Z)" || fail "build-manifest"
expect "manifest keys" "$(jq -c 'keys_unsorted' <<<"$json")" \
  '["schema_version","version","channel","pub_date","release_url","notes","helper_version","core_version","assets"]'
expect "manifest fields" "$(jq -c '[.schema_version, .version, .channel, .pub_date, .release_url, .notes, .helper_version, .core_version]' <<<"$json")" \
  '[1,"0.2.0","stable","2026-02-01T00:00:00Z","https://github.com/o/r/releases/tag/v0.2.0","### 新增\n\n- 条目","0.1.0","1.15.0"]'
expect "manifest platforms" "$(jq -c '.assets | map_values(keys)' <<<"$json")" \
  '{"macos-arm64":["archive","disk_image"],"windows-x86_64":["archive","installer"],"windows-aarch64":["archive","installer"]}'
name=gpui-box-0.2.0-windows-aarch64-setup.exe
expect "manifest asset" "$(jq -c '.assets["windows-aarch64"].installer' <<<"$json")" \
  "{\"url\":\"https://github.com/o/r/releases/download/v0.2.0/$name\",\"sha256\":\"$(printf '%s' "$name" | shasum -a 256 | cut -d ' ' -f 1)\",\"size\":${#name},\"format\":\"exe\"}"
expect "manifest formats" "$(jq -c '[.assets[][] | .format] | sort' <<<"$json")" '["dmg","exe","exe","tar.gz","zip","zip"]'
manifest beta 0.2.0 "$assets" "$scratch/notes.md" 0.1.0 1.15.0 >/dev/null || fail "a stable version in the beta channel"
manifest stable 0.2.0-beta.1 "$assets" "$scratch/notes.md" 0.1.0 1.15.0 >/dev/null 2>&1 && fail "a pre-release in the stable channel"
manifest nightly 0.2.0 "$assets" "$scratch/notes.md" 0.1.0 1.15.0 >/dev/null 2>&1 && fail "an unknown channel"
manifest stable 0.2.0 "$assets" "$scratch/notes.md" "" 1.15.0 >/dev/null 2>&1 && fail "an empty helper version"
manifest stable 0.2.0 "$assets" "$scratch/notes.md" 0.1.0 1.15.0 2026-02-01 >/dev/null 2>&1 && fail "a date without a time"
manifest stable 0.2.0 "$assets" "$scratch/missing.md" 0.1.0 1.15.0 >/dev/null 2>&1 && fail "missing notes"
GITHUB_REPOSITORY="" "$dir/build-manifest.sh" stable 0.2.0 "$assets" "$scratch/notes.md" 0.1.0 1.15.0 >/dev/null 2>&1 &&
  fail "a manifest without GITHUB_REPOSITORY"
"$dir/checksums.sh" 0.2.0 "$assets" > "$assets/SHA256SUMS" || fail "checksums.sh"
expect "checksum lines" "$(wc -l < "$assets/SHA256SUMS" | tr -d ' ')" 6
(cd "$assets" && shasum -a 256 -c SHA256SUMS >/dev/null) || fail "SHA256SUMS does not verify"
mv "$assets/gpui-box-0.2.0-macos-arm64.dmg" "$scratch/"
manifest stable 0.2.0 "$assets" "$scratch/notes.md" 0.1.0 1.15.0 >/dev/null 2>&1 && fail "a manifest with a missing asset"
"$dir/checksums.sh" 0.2.0 "$assets" >/dev/null 2>&1 && fail "checksums with a missing asset"
body="$("$dir/release-notes.sh" 0.2.0 "$scratch/CHANGELOG.md")" || fail "release-notes.sh"
[[ $body == $'### 新增\n\n- 正式版条目\n\n---\n\n### 首次安装\n'* ]] || fail "release notes: $body"
"$dir/release-notes.sh" 0.3.0 "$scratch/CHANGELOG.md" >/dev/null 2>&1 && fail "release notes without a section"

# component-versions.sh, with stand-ins that print as the binaries do (Windows: CRLF)
printf '#!/bin/sh\nprintf "gpui-box-helper 0.1.2\\r\\n"\n' > "$scratch/helper"
printf '#!/bin/sh\nprintf "sing-box version 1.15.0-alpha.1\\n\\nEnvironment: go1.26\\n"\n' > "$scratch/sing-box"
chmod +x "$scratch/helper" "$scratch/sing-box"
expect "component versions" "$("$dir/component-versions.sh" "$scratch/helper" "$scratch/sing-box")" \
  $'helper 0.1.2\ncore 1.15.0-alpha.1'
"$dir/component-versions.sh" "$scratch/sing-box" "$scratch/sing-box" >/dev/null 2>&1 && fail "component versions with the core as the helper"
"$dir/component-versions.sh" "$scratch/helper" "$scratch/helper" >/dev/null 2>&1 && fail "component versions with the helper as the core"
"$dir/component-versions.sh" "$scratch/helper" "$scratch/missing" >/dev/null 2>&1 && fail "component versions with a missing core"

if [ "$failures" -ne 0 ]; then
  echo "$failures failure(s)" >&2
  exit 1
fi
echo ok
