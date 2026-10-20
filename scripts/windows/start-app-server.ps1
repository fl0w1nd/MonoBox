# Start codex app-server for remote use from the Mac host.
# Must run as a normal (non-elevated) user in the interactive desktop session.
param(
    [int]$Port = 4500,
    [string]$Token = '123456'
)

$ErrorActionPreference = 'Stop'
$RuleName = 'codex-app-server'
$TokenFile = Join-Path $env:LOCALAPPDATA 'gpui-box\codex-token.txt'

function Fail($msg) {
    Write-Host "ERROR: $msg" -ForegroundColor Red
    exit 1
}

# 1. Refuse to run elevated: GUI verification must happen without admin rights.
$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Fail 'Running elevated. Start this from a normal (non-admin) shell or by double-clicking the .cmd.'
}

# 2. codex must be on PATH.
$codex = Get-Command codex -ErrorAction SilentlyContinue
if (-not $codex) { Fail 'codex not found on PATH.' }

# 3. Port must be free (e.g. an old app-server still running).
$listener = Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue | Select-Object -First 1
if ($listener) {
    $proc = Get-Process -Id $listener.OwningProcess -ErrorAction SilentlyContinue
    Fail "Port $Port already in use by PID $($listener.OwningProcess) ($($proc.ProcessName)). Stop it first."
}

# 4. Firewall rule; adding it needs admin, so elevate only for this one command.
if (-not (Get-NetFirewallRule -DisplayName $RuleName -ErrorAction SilentlyContinue)) {
    Write-Host "Firewall rule '$RuleName' missing, requesting UAC to add it..."
    $cmd = "New-NetFirewallRule -DisplayName '$RuleName' -Direction Inbound -Protocol TCP -LocalPort $Port -Action Allow -Profile Any | Out-Null"
    try {
        Start-Process powershell.exe -Verb RunAs -Wait -WindowStyle Hidden -ArgumentList '-NoProfile', '-Command', $cmd
    } catch {
        Fail "Could not add firewall rule: $($_.Exception.Message)"
    }
    if (-not (Get-NetFirewallRule -DisplayName $RuleName -ErrorAction SilentlyContinue)) {
        Fail 'Firewall rule still missing after UAC prompt.'
    }
}

# 5. Token file, no trailing newline.
New-Item -ItemType Directory -Force -Path (Split-Path $TokenFile) | Out-Null
Set-Content -Path $TokenFile -Value $Token -NoNewline -Encoding ascii

# 6. Run in the foreground; Ctrl+C or closing the window stops it.
$ips = (Get-NetIPAddress -AddressFamily IPv4 -ErrorAction SilentlyContinue |
    Where-Object { $_.IPAddress -notlike '127.*' -and $_.IPAddress -notlike '169.254.*' }).IPAddress -join ', '
$Host.UI.RawUI.WindowTitle = "codex app-server :$Port"
Write-Host "codex:   $($codex.Source) ($(& codex --version))"
Write-Host "listen:  ws://0.0.0.0:$Port  (this VM: $ips)"
Write-Host "token:   $TokenFile"
Write-Host 'Press Ctrl+C to stop.'
Write-Host ''
& codex app-server --listen "ws://0.0.0.0:$Port" --ws-auth capability-token --ws-token-file $TokenFile
exit $LASTEXITCODE
