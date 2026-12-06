# shellcheck shell=bash
app_version() {
  local version
  version="$(awk '
    { sub(/\r$/, "") }
    /^[ \t]*\[/ { package = $0 ~ /^[ \t]*\[[ \t]*workspace\.package[ \t]*\][ \t]*(#.*)?$/; next }
    package && match($0, /^[ \t]*version[ \t]*=[ \t]*("[^"]*"|\047[^\047]*\047)/) {
      line = substr($0, 1, RLENGTH); sub(/^[^"\047]*["\047]/, "", line); sub(/.$/, "", line); print line; exit
    }' "$1/Cargo.toml")"
  [ -n "$version" ] || { echo "no [workspace.package] version in $1/Cargo.toml" >&2; return 1; }
  echo "$version"
}

# Prints the four numbers X Y Z C of the Windows VERSIONINFO version (crates/winres) of a SemVer
# app version: C is alpha.N 10000+N, beta.N 20000+N, rc.N 30000+N, release 65535. Accepts the same
# versions as crates/winres; they ascend with the four numbers.
version_numbers() {
  local re='^(0|[1-9][0-9]{0,4})\.(0|[1-9][0-9]{0,4})\.(0|[1-9][0-9]{0,4})(-(alpha|beta|rc)\.(0|[1-9][0-9]{0,3}))?$'
  if ! [[ $1 =~ $re ]] || ((BASH_REMATCH[1] > 65535 || BASH_REMATCH[2] > 65535 || BASH_REMATCH[3] > 65535)); then
    echo "version $1 is not X.Y.Z or X.Y.Z-(alpha|beta|rc).N with X, Y, Z <= 65535 and N < 10000" >&2
    return 1
  fi
  local build=65535
  case "${BASH_REMATCH[5]}" in
    alpha) build=$((10000 + BASH_REMATCH[6])) ;;
    beta) build=$((20000 + BASH_REMATCH[6])) ;;
    rc) build=$((30000 + BASH_REMATCH[6])) ;;
  esac
  echo "${BASH_REMATCH[1]} ${BASH_REMATCH[2]} ${BASH_REMATCH[3]} $build"
}

# Prints CFBundleVersion: macOS reads at most three integers, so C folds into the third as
# Z * 100000 + C.
bundle_version() {
  local x y z c
  read -r x y z c <<<"$(version_numbers "$1")" && [ -n "$c" ] || return 1
  echo "$x.$y.$((z * 100000 + c))"
}

# Prints -1, 0 or 1 as the first version sorts before, with or after the second.
version_compare() {
  local a b i
  read -r -a a <<<"$(version_numbers "$1")" && [ ${#a[@]} -eq 4 ] || return 1
  read -r -a b <<<"$(version_numbers "$2")" && [ ${#b[@]} -eq 4 ] || return 1
  for i in 0 1 2 3; do
    ((a[i] < b[i])) && { echo -1; return; }
    ((a[i] > b[i])) && { echo 1; return; }
  done
  echo 0
}

# Whether a release of version $1 takes over a channel or GitHub's latest release that now has
# version $2 (none when empty): not when it sorts below, as a patch to an older line does.
supersedes() {
  [ -z "$2" ] && return 0
  local order
  order="$(version_compare "$1" "$2")" || return 2
  [ "$order" -ge 0 ]
}

# Prints one line per release asset of a version: platform, role, format and file name. The
# platform and role are the keys of the update manifest's assets.
release_assets() {
  local prefix="MonoBox-$1"
  printf '%s\n' \
    "macos-arm64 archive tar.gz $prefix-macos-arm64.tar.gz" \
    "macos-arm64 disk_image dmg $prefix-macos-arm64.dmg"
  local arch
  for arch in x86_64 aarch64; do
    printf '%s\n' \
      "windows-$arch installer exe $prefix-windows-$arch-setup.exe" \
      "windows-$arch archive zip $prefix-windows-$arch.zip"
  done
}

# Prints the release directories (vX.Y.Z[-pre]) read from stdin, one per line, newest first, that
# are neither among the newest $1 releases or the newest $2 pre-releases nor one of the versions
# after them. Lines that are not such a directory are skipped.
prune_releases() {
  [[ $1 =~ ^[0-9]+$ && $2 =~ ^[0-9]+$ ]] || { echo "prune_releases: counts $1 $2" >&2; return 2; }
  local keep_releases="$1" keep_pre="$2" line version numbers rows=""
  shift 2
  local protected=" $* "
  while IFS= read -r line || [ -n "$line" ]; do
    version="${line#v}"
    [ "$line" = "v$version" ] || continue
    numbers="$(version_numbers "$version" 2>/dev/null)" || continue
    rows+="$numbers $version"$'\n'
  done
  local releases=0 pre=0 x y z c
  while read -r x y z c version; do
    [ -n "$version" ] || continue
    if [ "$c" -eq 65535 ]; then
      releases=$((releases + 1))
      [ "$releases" -gt "$keep_releases" ] || continue
    else
      pre=$((pre + 1))
      [ "$pre" -gt "$keep_pre" ] || continue
    fi
    [[ $protected == *" $version "* ]] || echo "v$version"
  done < <(printf '%s' "$rows" | sort -u -k1,1nr -k2,2nr -k3,3nr -k4,4nr)
}

# Prints the tag (vX.Y.Z[-pre]) read from stdin, one per line, that the release notes of version $1
# start from: the highest lower version, or for a release the highest lower release. Nothing when
# there is none. Lines that are not such a tag are skipped.
previous_release() {
  version_numbers "$1" >/dev/null || return 2
  local line version best=""
  while IFS= read -r line || [ -n "$line" ]; do
    version="${line#v}"
    [ "$line" = "v$version" ] || continue
    version_numbers "$version" >/dev/null 2>&1 || continue
    [[ $1 == *-* || $version != *-* ]] || continue
    [ "$(version_compare "$version" "$1")" -lt 0 ] || continue
    if [ -z "$best" ] || [ "$(version_compare "$version" "$best")" -gt 0 ]; then
      best="$version"
    fi
  done
  [ -z "$best" ] || echo "v$best"
}
