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

# Prints the highest release tag vX.Y.Z[-pre] merged into ref $1 whose version is below $2,
# nothing when there is none.
previous_release_tag() {
  local tags best="" tag order
  tags="$(git tag --merged "$1" --list 'v*')" || return 1
  while IFS= read -r tag; do
    [ -n "$tag" ] || continue
    order="$(version_compare "${tag#v}" "$2" 2>/dev/null)" || continue
    [ "$order" -lt 0 ] || continue
    if [ -z "$best" ] || [ "$(version_compare "${tag#v}" "${best#v}")" -gt 0 ]; then
      best="$tag"
    fi
  done <<<"$tags"
  [ -z "$best" ] || echo "$best"
}

# Prints one line per release asset of a version: platform, role, format and file name. The
# platform and role are the keys of the update manifest's assets.
release_assets() {
  local prefix="gpui-box-$1"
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
