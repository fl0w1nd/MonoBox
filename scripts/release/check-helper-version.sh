#!/bin/bash
# Fails when the helper changed between two commits but crates/helperd's version did not: the GUI
# of a release accepts any installed helper of the same version.
#
#   scripts/release/check-helper-version.sh <base> [<target>]   (target defaults to HEAD)
set -euo pipefail

[ $# -ge 1 ] && [ $# -le 2 ] || { echo "usage: $0 BASE [TARGET]" >&2; exit 2; }
base="$1"
target="${2:-HEAD}"
cd "$(dirname "$0")/../.."

# What an installed helper is made of: its crates, its Windows resources, and the macOS script
# that installs it and writes its launchd job.
paths=(crates/helperd crates/helper-api crates/lifecycle crates/singbox-config crates/core-client
  crates/logfile crates/winres scripts/macos/helper.sh)

helper_version() {
  git show "$1:crates/helperd/Cargo.toml" | awk '
    /^\[/ { package = $0 == "[package]"; next }
    package && /^version[ \t]*=/ { sub(/^[^"]*"/, ""); sub(/".*/, ""); print; exit }'
}

# The root manifest's workspace dependencies, features and patches reach the helper's build; its
# [workspace.package] version is the app's and does not.
root_manifest() {
  git show "$1:Cargo.toml" | awk '
    /^\[/ { section = $0 }
    !(section == "[workspace.package]" && /^version[ \t]*=/)'
}

# The locked packages helperd depends on, directly or not, with their dependency edges (build and
# dev dependencies included: Cargo.lock does not tell them apart). An app-only dependency change
# leaves this list as it is.
locked_closure() {
  git show "$1:Cargo.lock" | awk '
    function fail(message) { print message > "/dev/stderr"; failed = 1; exit 1 }
    # A package is named in dependency lists as "name version (source)", or by "name version" or
    # "name" when that is unique in the lock file.
    function flush() {
      if (!package) return
      key = name " " version (source == "" ? "" : " (" source ")")
      if (key in entry) fail("duplicate package " key)
      entry[key] = key (checksum == "" ? "" : " " checksum)
      byname[name] = byname[name] SUBSEP key
      deps[key] = list
    }
    function resolve(ref,   part, count, keys, k, field, found, hits) {
      if (ref in entry) return ref
      if (split(ref, part, " ") > 2) fail("unresolved dependency " ref)
      count = split(byname[part[1]], keys, SUBSEP)
      for (k = 2; k <= count; k++) {
        split(keys[k], field, " ")
        if (part[2] == "" || part[2] == field[2]) { found = keys[k]; hits++ }
      }
      if (hits != 1) fail((hits ? "ambiguous" : "unresolved") " dependency " ref)
      return found
    }
    # [[patch.unused]] tables have names and versions too.
    /^\[/ && !listing { flush(); package = $0 == "[[package]]"; name = version = source = checksum = list = ""; next }
    listing && /^\]$/ { listing = 0; next }
    listing { ref = $0; gsub(/^[ \t]*"|",?[ \t]*$/, "", ref); list = list SUBSEP ref; next }
    /^name = / { name = $3; gsub(/"/, "", name) }
    /^version = / { version = $3; gsub(/"/, "", version) }
    /^source = / { source = $3; gsub(/"/, "", source) }
    /^checksum = / { checksum = $3; gsub(/"/, "", checksum) }
    /^dependencies = / { if ($0 != "dependencies = [") fail("unexpected line in Cargo.lock: " $0); listing = 1 }
    END {
      if (failed) exit 1
      flush()
      if (split(byname["helperd"], keys, SUBSEP) != 2) fail("no single helperd in Cargo.lock")
      queue[n = 1] = keys[2]
      seen[keys[2]] = 1
      for (i = 1; i <= n; i++) {
        count = split(deps[queue[i]], refs, SUBSEP)
        for (j = 2; j <= count; j++) {
          dep = resolve(refs[j])
          print "edge " queue[i] " -> " dep
          if (!(dep in seen)) { seen[dep] = 1; queue[++n] = dep }
        }
      }
      for (key in seen) print "package " entry[key]
    }' | sort
}

# The lines only one of two texts has.
differences() {
  local output status=0
  output="$(diff <(printf '%s\n' "$1") <(printf '%s\n' "$2"))" || status=$?
  # 1: the texts differ; 2: diff failed.
  [ "$status" -le 1 ] || exit "$status"
  printf '%s\n' "$output" | grep '^[<>]' || true
}

old="$(helper_version "$base")"
new="$(helper_version "$target")"
[ -n "$old" ] && [ -n "$new" ] || { echo "no [package] version in crates/helperd/Cargo.toml" >&2; exit 1; }

changed="$(git diff --name-only "$base" "$target" -- "${paths[@]}")"
base_manifest="$(root_manifest "$base")"
target_manifest="$(root_manifest "$target")"
base_closure="$(locked_closure "$base")"
target_closure="$(locked_closure "$target")"
manifest="$(differences "$base_manifest" "$target_manifest")"
locked="$(differences "$base_closure" "$target_closure")"

if [ -z "$changed$manifest$locked" ]; then
  echo "helper unchanged since $base (version $new)"
elif [ "$old" != "$new" ]; then
  echo "helper changed since $base: version $old -> $new"
else
  {
    echo "helper changed since $base but its version is still $new; bump crates/helperd/Cargo.toml"
    [ -z "$changed" ] || printf '%s\n' "changed files:" "$changed"
    [ -z "$manifest" ] || printf '%s\n' "changed root Cargo.toml:" "$manifest"
    [ -z "$locked" ] || printf '%s\n' "changed locked dependencies:" "$locked"
  } >&2
  exit 1
fi
