#!/bin/bash
# Mirrors the fxc invocation in gpui_renderer_d3d11's build.rs.
set -euo pipefail

host="${WINDOWS_HOST:-windows}"
remote="${WINDOWS_DIR:-Documents/Project/MonoBox}"
root="$(cd "$(dirname "$0")/../.." && pwd)"

manifest="$(cargo metadata --manifest-path "$root/Cargo.toml" --locked --format-version 1 |
    jq -er '.packages[] | select(.name == "gpui_renderer_d3d11") | .manifest_path')"
source="$(dirname "$manifest")/src/shaders.hlsl"
hash="$(shasum -a 256 "$source" | cut -c1-16)"
cache=".cache/shaders/$hash"

if [ ! -d "$root/$cache" ]; then
    entries="$(grep -oE '\b[a-z_]+_(vertex|fragment)\(' "$source" | tr -d '(' | sort -u | paste -sd, -)"
    [ -n "$entries" ] || { echo "no shader entry points in $source" >&2; exit 1; }
    script="$(cat <<EOF
\$ErrorActionPreference = 'Stop'
\$ProgressPreference = 'SilentlyContinue'
Set-Location '$remote/$cache'
\$kits = "\${env:ProgramFiles(x86)}\\Windows Kits\\10\\bin\\*\\x64\\fxc.exe"
\$fxc = Get-Item \$kits | Sort-Object { [version]\$_.Directory.Parent.Name } | Select-Object -Last 1
if (-not \$fxc) { throw "fxc.exe not found: \$kits" }
foreach (\$entry in '$entries'.Split(',')) {
    \$stage = if (\$entry.EndsWith('_vertex')) { 'vs' } else { 'ps' }
    \$name = \$entry -replace '_(vertex|fragment)\$', "_\$stage.cso"
    & \$fxc.FullName /nologo /T "\${stage}_4_1" /E \$entry /Fo \$name /O3 shaders.hlsl
    if (\$LASTEXITCODE -ne 0) { exit \$LASTEXITCODE }
}
EOF
)"
    partial="$(mktemp -d)"
    trap 'rm -rf "$partial"' EXIT
    cp "$source" "$partial/shaders.hlsl"
    rsync -rt --mkpath "$partial/" "$host:$remote/$cache/" >&2
    ssh "$host" "powershell -NoProfile -EncodedCommand $(printf '%s' "$script" | iconv -f UTF-8 -t UTF-16LE | base64 | tr -d '\r\n')" >&2
    rsync -rt "$host:$remote/$cache/" "$partial/" >&2
    mkdir -p "$root/.cache/shaders"
    mv "$partial" "$root/$cache"
    trap - EXIT
fi
echo "$root/$cache"
