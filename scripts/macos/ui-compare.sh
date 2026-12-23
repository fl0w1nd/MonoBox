#!/bin/bash
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
[ $# -eq 1 ] || { echo "usage: $0 <checkout before the change>" >&2; exit 2; }
before="$(cd "$1" && pwd)"
out="$root/target/ui-compare"
rm -rf "$out"
mkdir -p "$out"

gallery() {
    (cd "$1" && cargo "$2" --quiet --package app --example gallery --features gallery "${@:3}")
}

gallery "$before" build &
gallery "$root" build
wait $!
gallery "$before" run -- "$out/before"
gallery "$root" run -- "$out/after"

page="$out/index.html"
echo '<!doctype html><meta charset=utf-8><style>div{display:flex;gap:12px}img{width:50%}</style>' > "$page"
for image in "$out"/after/*.png; do
    name="$(basename "$image" .png)"
    cmp -s "$out/before/$name.png" "$image" && continue
    echo "$name"
    echo "<h3>$name</h3><div><img src='before/$name.png'><img src='after/$name.png'></div>" >> "$page"
done
echo "$page"
