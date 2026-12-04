#!/bin/bash
# Runs a PowerShell command or .ps1 script inside the Windows machine's interactive desktop
# session (Session 1, Limited user token) via an on-demand Scheduled Task, bypassing ssh's
# Session 0 limitation. GuiTest.psm1 is imported automatically and cwd is $WINDOWS_DIR.
#
#   scripts/windows/run-gui.sh [--timeout <sec>] [--pull-shots] -c '<PowerShell>'
#   scripts/windows/run-gui.sh [--timeout <sec>] [--pull-shots] <script.ps1>
#
# WINDOWS_HOST and WINDOWS_DIR as for sync.sh.
set -euo pipefail

host="${WINDOWS_HOST:-windows}"
remote="${WINDOWS_DIR:-Documents/Project/gpui-box}"
root="$(cd "$(dirname "$0")/../.." && pwd)"
timeout_sec=120
pull_shots=0
inline=""
script_file=""

while [ $# -gt 0 ]; do
    case "$1" in
        --timeout)
            [ $# -ge 2 ] || { echo "--timeout needs a value" >&2; exit 2; }
            timeout_sec="$2"
            shift 2
            ;;
        --pull-shots)
            pull_shots=1
            shift
            ;;
        -c)
            [ $# -ge 2 ] || { echo "-c needs a PowerShell command" >&2; exit 2; }
            inline="$2"
            shift 2
            ;;
        *)
            [ -z "$script_file" ] || { echo "unexpected argument: $1" >&2; exit 2; }
            script_file="$1"
            shift
            ;;
    esac
done

if [ -n "$inline" ] && [ -n "$script_file" ]; then
    echo "pass either -c '<cmd>' or <script.ps1>, not both" >&2
    exit 2
fi
if [ -z "$inline" ] && [ -z "$script_file" ]; then
    echo "usage: $0 [--timeout <sec>] [--pull-shots] (-c '<PowerShell>' | <script.ps1>)" >&2
    exit 2
fi
if [ -n "$script_file" ]; then
    [ -f "$script_file" ] || { echo "missing script: $script_file" >&2; exit 1; }
    payload_b64="$(base64 < "$script_file" | tr -d '\r\n')"
else
    payload_b64="$(printf '%s' "$inline" | base64 | tr -d '\r\n')"
fi

remote_win="${remote//\//\\}"
id="$$-$(date +%s)"

build_driver() {
    cat <<EOF
\$ErrorActionPreference = 'Stop'
\$ProgressPreference = 'SilentlyContinue'
\$id = '$id'
\$timeoutSec = $timeout_sec
\$repo = Join-Path \$env:USERPROFILE '$remote_win'
\$payloadB64 = '$payload_b64'
EOF
    cat <<'PS'
$work = Join-Path $env:TEMP "gpui-box-gui-$id"
New-Item -ItemType Directory -Force $work | Out-Null
$payloadPath = Join-Path $work 'payload.ps1'
$runnerPath = Join-Path $work 'runner.ps1'
$outPath = Join-Path $work 'output.txt'
$exitPath = Join-Path $work 'exit.txt'
$taskName = "gpui-box-gui-$id"

$payloadText = [System.Text.Encoding]::UTF8.GetString([System.Convert]::FromBase64String($payloadB64))
[System.IO.File]::WriteAllText($payloadPath, $payloadText, [System.Text.UTF8Encoding]::new($true))

$runner = @'
$ErrorActionPreference = 'Stop'
$code = 0
try {
    Set-Location __REPO__
    Import-Module '.\scripts\windows\GuiTest.psm1' -Force
    & __PAYLOAD__ *>&1 | Out-File -FilePath __OUT__ -Encoding utf8
    if ($null -ne $LASTEXITCODE -and $LASTEXITCODE -ne 0) { $code = $LASTEXITCODE }
} catch {
    ($_ | Out-String) | Out-File -FilePath __OUT__ -Append -Encoding utf8
    $code = 1
} finally {
    [System.IO.File]::WriteAllText(__EXIT__, [string]$code, [System.Text.UTF8Encoding]::new($false))
}
'@
$runner = $runner.Replace('__REPO__', "'$repo'").Replace('__PAYLOAD__', "'$payloadPath'").Replace('__OUT__', "'$outPath'").Replace('__EXIT__', "'$exitPath'")
[System.IO.File]::WriteAllText($runnerPath, $runner, [System.Text.UTF8Encoding]::new($true))

try {
    $action = New-ScheduledTaskAction -Execute 'powershell.exe' -Argument "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File `"$runnerPath`""
    $sid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $principal = New-ScheduledTaskPrincipal -UserId $sid -LogonType Interactive -RunLevel Limited
    $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Seconds ($timeoutSec + 30))
    Register-ScheduledTask -TaskName $taskName -Action $action -Principal $principal -Settings $settings -Force | Out-Null
    Start-ScheduledTask -TaskName $taskName

    $deadline = [DateTime]::UtcNow.AddSeconds($timeoutSec)
    while (-not (Test-Path $exitPath)) {
        if ([DateTime]::UtcNow -ge $deadline) {
            throw "Timed out after $timeoutSec s waiting for interactive desktop task $taskName (is the Windows desktop logged in and unlocked?)"
        }
        Start-Sleep -Milliseconds 200
    }
    if (Test-Path $outPath) {
        [Console]::OutputEncoding = [System.Text.Encoding]::UTF8
        [Console]::Out.Write((Get-Content -Raw -Encoding UTF8 $outPath))
    }
    $code = [int](Get-Content -Raw $exitPath).Trim()
    exit $code
} finally {
    Unregister-ScheduledTask -TaskName $taskName -Confirm:$false -ErrorAction SilentlyContinue | Out-Null
    Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
}
PS
}

encoded="$(build_driver | iconv -f UTF-8 -t UTF-16LE | base64 | tr -d '\r\n')"

set +e
ssh "$host" "powershell -NoProfile -ExecutionPolicy Bypass -EncodedCommand $encoded"
status=$?
set -e

if [ "$pull_shots" -eq 1 ]; then
    mkdir -p "$root/target/shots"
    rsync -rt "$host:$remote/target/shots/" "$root/target/shots/" 2>/dev/null || true
fi

exit "$status"
