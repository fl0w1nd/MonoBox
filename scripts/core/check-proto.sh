#!/bin/bash
set -euo pipefail

[ $# -eq 1 ] || { echo "usage: $0 TAG" >&2; exit 2; }
local_dir="$(cd "$(dirname "$0")/../.." && pwd)/crates/core-client/proto"
archive="https://github.com/${SING_BOX_REPO:-fl0w1nd/sing-box}/archive/refs/tags/$1.tar.gz"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT

describe() {
  protoc -I "$1" --descriptor_set_out="$scratch/set.pb" "$2"
  protoc --decode=google.protobuf.FileDescriptorSet google/protobuf/descriptor.proto <"$scratch/set.pb"
}

curl -fsSL --retry 5 -o "$scratch/core.tar.gz" "$archive"
tar -xzf "$scratch/core.tar.gz" -C "$scratch" --strip-components 1

status=0
for proto in started_service.proto extended_service.proto; do
  describe "$local_dir" "$proto" >"$scratch/local.txt"
  describe "$scratch/daemon" "$proto" >"$scratch/core.txt"
  diff -U 4 --label "$proto" --label "$proto@$1" "$scratch/local.txt" "$scratch/core.txt" || status=1
done
exit "$status"
