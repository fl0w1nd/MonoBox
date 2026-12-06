# shellcheck shell=bash
# Queries of the published releases for the release workflow; need gh, GITHUB_REPOSITORY and
# version.sh.

# Prints the tag of a release (latest: GitHub's latest release), nothing when there is none.
release_tag() {
  local out
  if out="$(gh api "repos/$GITHUB_REPOSITORY/releases/$1" --jq .tag_name 2>&1)"; then
    echo "$out"
  elif [[ $out != *"HTTP 404"* ]]; then
    echo "$out" >&2
    return 1
  fi
}

# Prints the tags of the published releases, one per line.
release_tags() {
  gh api --paginate "repos/$GITHUB_REPOSITORY/releases" --jq '.[] | select(.draft | not) | .tag_name'
}

# Prints the highest version of the published releases, pre-releases included.
highest_release() {
  local tags tag best=""
  tags="$(release_tags)" || return 1
  while IFS= read -r tag; do
    version_numbers "${tag#v}" >/dev/null 2>&1 && [ "$tag" = "v${tag#v}" ] || continue
    if [ -z "$best" ] || [ "$(version_compare "${tag#v}" "$best")" -gt 0 ]; then
      best="${tag#v}"
    fi
  done <<<"$tags"
  echo "$best"
}
