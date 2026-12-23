#!/bin/bash
set -euo pipefail

host="${WINDOWS_HOST:-windows}"
remote="${WINDOWS_DIR:-Documents/Project/MonoBox}"
root="$(cd "$(dirname "$0")/../.." && pwd)"
here="$root/scripts/windows"
usage="usage: $0 start [--fresh] | drive | stop"

case "${1:-}" in
    start)
        fresh=""
        [ "${2:-}" = --fresh ] && fresh="-Fresh"
        bundle="$("$here/bundle.sh" debug)"
        "$here/sync.sh" "$bundle" "$here/GuiTest.psm1"
        "$here/run-gui.sh" -c "Start-SandboxApp $fresh | Format-List Pid, HelperPid, Dir"
        ;;
    drive)
        command="$(cat <<'PS'
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::InputEncoding = [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$pipe = [IO.Pipes.NamedPipeClientStream]::new('.', 'monobox-sandbox-driver', 'InOut')
$pipe.Connect(5000)
$reader = [IO.StreamReader]::new($pipe)
$writer = [IO.StreamWriter]::new($pipe)
$writer.AutoFlush = $true
$failed = 0
while ($null -ne ($line = [Console]::In.ReadLine())) {
    if (-not $line.Trim()) { continue }
    $writer.WriteLine($line)
    $reply = $reader.ReadLine()
    $reply
    if (-not $reply -or $reply.StartsWith('{"ok":false')) { $failed = 1 }
}
exit $failed
PS
)"
        status=0
        ssh "$host" "powershell -NoProfile -EncodedCommand $(iconv -f UTF-8 -t UTF-16LE <<<"$command" | base64 | tr -d '\r\n')" || status=$?
        mkdir -p "$root/target/shots"
        rsync -rt "$host:$remote/target/shots/" "$root/target/shots/"
        exit "$status"
        ;;
    stop) "$here/run-gui.sh" -c Stop-SandboxApp ;;
    *) echo "$usage" >&2; exit 2 ;;
esac
