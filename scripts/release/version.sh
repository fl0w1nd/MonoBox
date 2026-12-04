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

# Prints CFBundleVersion for a SemVer app version. macOS reads at most three integers, so the
# pre-release folds into the third: patch * 100000 + build, where build matches the fourth
# Windows VERSIONINFO component (crates/winres): alpha.N 10000+N, beta.N 20000+N, rc.N 30000+N,
# release 65535. Accepts the same versions as crates/winres.
bundle_version() {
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
  echo "${BASH_REMATCH[1]}.${BASH_REMATCH[2]}.$((BASH_REMATCH[3] * 100000 + build))"
}
