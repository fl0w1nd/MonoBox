# GUI verification helpers for Windows: UI Automation first, screenshots second,
# coordinate clicks only as a fallback. Windows PowerShell 5.1; keep this file ASCII.
#
#   Import-Module .\scripts\windows\GuiTest.psm1 -Force
#   $app = Start-TestApp .\target\x86_64-pc-windows-msvc\debug\gpui-box\gpui-box.exe
#   Show-UiaTree $app.Window                                    # control types and names
#   $e = Find-UiaElement $app.Window -ControlType <type> -Name <name>
#   $e | Invoke-UiaElement
#   $e | Get-UiaState                                           # read back
#   Save-Screenshot -Element $app.Window -Name after-click
#   Stop-TestApp gpui-box
#
# Must run in the interactive desktop session; ssh sessions are in session 0 and see no windows.
# GPUI elements only reach the UIA tree with .role() and .aria_label().

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Windows.Forms, System.Drawing

Add-Type -Namespace GuiTest -Name Native -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
[DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(System.IntPtr value);
[DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
[DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint dx, uint dy, uint data, System.UIntPtr extra);
[DllImport("user32.dll")] public static extern bool SetForegroundWindow(System.IntPtr hwnd);
'@ -ErrorAction SilentlyContinue

# Physical pixels everywhere: UIA rectangles, screenshots and clicks then agree.
if (-not [GuiTest.Native]::SetProcessDpiAwarenessContext([IntPtr]::new(-4))) { [void][GuiTest.Native]::SetProcessDPIAware() }

$script:AE = [System.Windows.Automation.AutomationElement]
$script:TestRoot = 'C:\test'
$script:ShotDir = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..\target\shots'))

# ------------------------------------------------------------------ app lifecycle

function Start-TestApp {
    <#
      Copies the exe, and the helper\ directory beside it when there is one, to C:\test\<name>\,
      starts it with stdout/stderr logged there, and waits for its window. Throws when a process of
      the same name runs elsewhere in this session: gpui-box allows one instance per login session,
      and a second one hands over to it and exits.
    #>
    param(
        [Parameter(Mandatory)][string]$Exe,
        [string[]]$ArgumentList,
        [hashtable]$Environment = @{},
        [int]$TimeoutMs = 15000
    )
    $name = [IO.Path]::GetFileNameWithoutExtension($Exe)
    Stop-TestApp $name
    $session = [Diagnostics.Process]::GetCurrentProcess().SessionId
    $running = @(Get-Process $name -ErrorAction SilentlyContinue | Where-Object { $_.SessionId -eq $session })
    if ($running) {
        throw ("$name is already running in this session: {0}" -f (($running | ForEach-Object { "pid $($_.Id) $($_.Path)" }) -join '; '))
    }
    $dir = Join-Path $script:TestRoot $name
    New-Item -ItemType Directory -Force $dir | Out-Null
    Copy-Item $Exe (Join-Path $dir "$name.exe") -Force
    Remove-Item (Join-Path $dir 'helper') -Recurse -Force -ErrorAction SilentlyContinue
    $helper = Join-Path (Split-Path -Parent (Resolve-Path $Exe).Path) 'helper'
    if (Test-Path $helper -PathType Container) { Copy-Item $helper $dir -Recurse -Force }
    $start = @{
        FilePath = Join-Path $dir "$name.exe"; WorkingDirectory = $dir; PassThru = $true
        RedirectStandardOutput = Join-Path $dir 'stdout.log'; RedirectStandardError = Join-Path $dir 'stderr.log'
    }
    if ($ArgumentList) { $start.ArgumentList = $ArgumentList }
    # The child inherits this process's environment; the previous values are restored once it has started.
    $saved = @{}
    try {
        foreach ($k in $Environment.Keys) {
            $old = [Environment]::GetEnvironmentVariable($k)
            [Environment]::SetEnvironmentVariable($k, $Environment[$k])
            $saved[$k] = $old
        }
        $p = Start-Process @start
    } finally {
        foreach ($k in $saved.Keys) { [Environment]::SetEnvironmentVariable($k, $saved[$k]) }
    }
    $null = $p.Handle   # keeps ExitCode readable after exit
    $window = Wait-Until -TimeoutMs $TimeoutMs -What "a window of $name (pid $($p.Id))" {
        if ($p.HasExited) { throw ("$name exited with 0x{0:X8} before showing a window. stderr:`n{1}" -f $p.ExitCode, (Get-AppLog $name -Tail 20)) }
        Get-UiaWindow -ProcessId $p.Id
    }
    [pscustomobject]@{ Name = $name; Process = $p; Pid = $p.Id; Window = $window; Dir = $dir }
}

function Stop-TestApp {
    <# Ends the processes named <name> that run from C:\test\<name>\. #>
    param([Parameter(Mandatory)][string]$Name)
    $dir = (Join-Path $script:TestRoot $Name) + '\'
    Get-Process $Name -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -and $_.Path.StartsWith($dir, [StringComparison]::OrdinalIgnoreCase) } |
        Stop-Process -Force
    Start-Sleep -Milliseconds 200
}

function Get-AppLog {
    <# The app's stderr (or stdout) tail from C:\test\<name>\. #>
    param([Parameter(Mandatory)][string]$Name, [ValidateSet('stderr', 'stdout')][string]$Stream = 'stderr', [int]$Tail = 40)
    $file = Join-Path $script:TestRoot "$Name\$Stream.log"
    if (Test-Path $file) { (Get-Content $file -Tail $Tail) -join "`n" } else { '' }
}

function Start-SandboxApp {
    <#
      Starts an isolated gpui-box and foreground gpui-box-helper under $Dir without touching
      %APPDATA%\gpui-box, %LOCALAPPDATA%\gpui-box\Logs, WinINet, or an existing gpui-box instance.
    #>
    param(
        [string]$Exe = '.\target\x86_64-pc-windows-msvc\debug\gpui-box\gpui-box.exe',
        [string]$Dir = (Join-Path $script:TestRoot 'sandbox'),
        [switch]$Fresh,
        [int]$TimeoutMs = 15000
    )
    Stop-SandboxApp -Dir $Dir
    $binDir = Join-Path $Dir 'bin'
    $dataDir = Join-Path $Dir 'data'
    $stateDir = Join-Path $Dir 'state'
    $logDir = Join-Path $Dir 'logs'
    if ($Fresh) { Remove-Item $dataDir, $stateDir, $logDir -Recurse -Force -ErrorAction SilentlyContinue }
    New-Item -ItemType Directory -Force $binDir, $dataDir, $stateDir, $logDir | Out-Null

    $resolved = (Resolve-Path $Exe).Path
    Copy-Item $resolved (Join-Path $binDir 'gpui-box.exe') -Force
    $srcHelper = Join-Path (Split-Path -Parent $resolved) 'helper'
    $dstHelper = Join-Path $binDir 'helper'
    Remove-Item $dstHelper -Recurse -Force -ErrorAction SilentlyContinue
    if (Test-Path $srcHelper -PathType Container) { Copy-Item $srcHelper $binDir -Recurse -Force }

    $helperExe = Join-Path $dstHelper 'gpui-box-helper.exe'
    $coreExe = Join-Path $dstHelper 'sing-box.exe'
    if (-not (Test-Path $helperExe)) { throw "missing $helperExe" }
    if (-not (Test-Path $coreExe)) { throw "missing $coreExe" }

    $sid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $tag = [guid]::NewGuid().ToString('N').Substring(0, 8)
    $pipe = "\\.\pipe\gpui-box-sandbox-$tag"

    $hp = Start-Process -FilePath $helperExe -WorkingDirectory $dstHelper -PassThru -WindowStyle Hidden `
        -ArgumentList @('run', '--user-sid', $sid, '--pipe', $pipe, '--state-dir', $stateDir, '--log-dir', $logDir, '--core', $coreExe) `
        -RedirectStandardOutput (Join-Path $logDir 'helperd-stdout.log') `
        -RedirectStandardError (Join-Path $logDir 'helperd-stderr.log')
    $null = $hp.Handle

    $null = Wait-Until -TimeoutMs $TimeoutMs -What "sandbox helperd on $pipe" {
        if ($hp.HasExited) {
            $err = if (Test-Path (Join-Path $logDir 'helperd-stderr.log')) { (Get-Content (Join-Path $logDir 'helperd-stderr.log') -Tail 20) -join "`n" } else { '' }
            throw ("sandbox helperd exited with 0x{0:X8}. stderr:`n{1}" -f $hp.ExitCode, $err)
        }
        & $helperExe ping $pipe *> $null
        $LASTEXITCODE -eq 0
    }

    $envMap = @{
        GPUI_BOX_DATA_DIR = $dataDir
        GPUI_BOX_LOG_DIR = $logDir
        GPUI_BOX_HELPER_ENDPOINT = $pipe
        GPUI_BOX_INSTANCE_ID = "dev.gpuibox.sandbox.$tag"
        GPUI_BOX_SANDBOX = '1'
    }
    $saved = @{}
    try {
        foreach ($k in $envMap.Keys) {
            $saved[$k] = [Environment]::GetEnvironmentVariable($k)
            [Environment]::SetEnvironmentVariable($k, $envMap[$k])
        }
        $p = Start-Process -FilePath (Join-Path $binDir 'gpui-box.exe') -WorkingDirectory $binDir -PassThru `
            -RedirectStandardOutput (Join-Path $logDir 'app-stdout.log') `
            -RedirectStandardError (Join-Path $logDir 'app-stderr.log')
    } finally {
        foreach ($k in $saved.Keys) { [Environment]::SetEnvironmentVariable($k, $saved[$k]) }
    }
    $null = $p.Handle
    $window = Wait-Until -TimeoutMs $TimeoutMs -What "sandbox gpui-box window (pid $($p.Id))" {
        if ($p.HasExited) {
            $err = if (Test-Path (Join-Path $logDir 'app-stderr.log')) { (Get-Content (Join-Path $logDir 'app-stderr.log') -Tail 20) -join "`n" } else { '' }
            throw ("sandbox gpui-box exited with 0x{0:X8}. stderr:`n{1}" -f $p.ExitCode, $err)
        }
        Get-UiaWindow -ProcessId $p.Id
    }
    [pscustomobject]@{ Process = $p; HelperProcess = $hp; Pid = $p.Id; HelperPid = $hp.Id; Window = $window; Dir = $Dir; Pipe = $pipe }
}

function Stop-SandboxApp {
    <# Ends sandbox gpui-box and gpui-box-helper processes running from $Dir\bin\. #>
    param([string]$Dir = (Join-Path $script:TestRoot 'sandbox'))
    $prefix = (Join-Path $Dir 'bin') + '\'
    foreach ($procName in @('gpui-box', 'gpui-box-helper', 'sing-box')) {
        Get-Process $procName -ErrorAction SilentlyContinue |
            Where-Object { $_.Path -and $_.Path.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase) } |
            Stop-Process -Force
    }
    Start-Sleep -Milliseconds 200
}

# ------------------------------------------------------------------ finding elements

function Get-UiaWindow {
    <# The top-level window of a process, by id or process name; $null when it has none yet. #>
    param([int]$ProcessId, [string]$ProcessName)
    if (-not $ProcessId) {
        $p = Get-Process $ProcessName -ErrorAction SilentlyContinue | Select-Object -First 1
        if (-not $p) { return $null }
        $ProcessId = $p.Id
    }
    $cond = New-Object System.Windows.Automation.PropertyCondition($script:AE::ProcessIdProperty, $ProcessId)
    $script:AE::RootElement.FindFirst([System.Windows.Automation.TreeScope]::Children, $cond)
}

function Find-UiaElement {
    <#
      The first (or -All) descendant of $Root matching every filter given. Waits up to -TimeoutMs
      for it to appear; on timeout throws with the tree it did see, so the caller can adjust.
      -Name is exact, -NameLike a wildcard, -ControlType e.g. Button, CheckBox, Edit, Text.
    #>
    param(
        [Parameter(Mandatory, Position = 0)]$Root,
        [string]$Name, [string]$NameLike, [string]$ControlType, [string]$AutomationId,
        [switch]$All, [int]$TimeoutMs = 2000
    )
    $what = ''
    if ($ControlType) { $what += " $ControlType" }
    if ($Name) { $what += " name='$Name'" }
    if ($NameLike) { $what += " name~'$NameLike'" }
    if ($AutomationId) { $what += " id='$AutomationId'" }
    $what = $what.Trim()
    $match = {
        param($e)
        $c = $e.Current
        (-not $ControlType -or $c.ControlType.ProgrammaticName -eq "ControlType.$ControlType") -and
        (-not $Name -or $c.Name -eq $Name) -and
        (-not $NameLike -or $c.Name -like $NameLike) -and
        (-not $AutomationId -or $c.AutomationId -eq $AutomationId)
    }
    try {
        Wait-Until -TimeoutMs $TimeoutMs -What $what {
            $found = @($Root.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition) |
                Where-Object { & $match $_ })
            if ($found.Count -eq 0) { $null } elseif ($All) { $found } else { $found[0] }
        }
    } catch {
        throw "$($_.Exception.Message)`nThe tree it saw:`n$(Show-UiaTree $Root -MaxLines 60)"
    }
}

# ------------------------------------------------------------------ reading state

function Get-UiaState {
    <# What a model needs to check an element: type, name, id, enabled, rect (physical px) and pattern state. #>
    param([Parameter(Mandatory, ValueFromPipeline)]$Element)
    process {
        $c = $Element.Current
        $r = $c.BoundingRectangle
        $state = [ordered]@{
            ControlType = $c.ControlType.ProgrammaticName -replace '^ControlType\.', ''
            Name = $c.Name; AutomationId = $c.AutomationId; Enabled = $c.IsEnabled; Offscreen = $c.IsOffscreen
            Rect = if ($r.IsEmpty) { $null } else { '{0},{1} {2}x{3}' -f [int]$r.X, [int]$r.Y, [int]$r.Width, [int]$r.Height }
            Patterns = ($Element.GetSupportedPatterns() | ForEach-Object { $_.ProgrammaticName -replace 'Identifiers\.Pattern$', '' -replace 'Pattern$', '' }) -join ','
        }
        $p = $null
        if ($Element.TryGetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern, [ref]$p)) { $state.Value = $p.Current.Value }
        if ($Element.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern, [ref]$p)) { $state.Toggle = "$($p.Current.ToggleState)" }
        if ($Element.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern, [ref]$p)) { $state.Selected = $p.Current.IsSelected }
        if ($Element.TryGetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern, [ref]$p)) { $state.Expand = "$($p.Current.ExpandCollapseState)" }
        if ($Element.TryGetCurrentPattern([System.Windows.Automation.RangeValuePattern]::Pattern, [ref]$p)) { $state.Range = $p.Current.Value }
        [pscustomobject]$state
    }
}

function Show-UiaTree {
    <# The subtree under $Root as indented lines: Type "Name" #id [state] @rect. #>
    param([Parameter(Mandatory, Position = 0)]$Root, [int]$MaxDepth = 30, [int]$MaxLines = 400)
    $walker = [System.Windows.Automation.TreeWalker]::ControlViewWalker
    $lines = New-Object System.Collections.Generic.List[string]
    $visit = {
        param($e, $depth)
        if ($lines.Count -ge $MaxLines -or $depth -gt $MaxDepth) { return }
        $s = Get-UiaState $e
        $line = ('  ' * $depth) + "$($s.ControlType) `"$($s.Name)`""
        if ($s.AutomationId) { $line += " #$($s.AutomationId)" }
        if (-not $s.Enabled) { $line += ' [disabled]' }
        if ($null -ne $s.Value) { $line += " value='$($s.Value)'" }
        if ($s.Toggle) { $line += " toggle=$($s.Toggle)" }
        if ($null -ne $s.Selected) { $line += " selected=$($s.Selected)" }
        if ($s.Expand) { $line += " expand=$($s.Expand)" }
        if ($s.Rect) { $line += " @$($s.Rect)" }
        $lines.Add($line)
        $child = $walker.GetFirstChild($e)
        while ($child) { & $visit $child ($depth + 1); $child = $walker.GetNextSibling($child) }
    }
    & $visit $Root 0
    if ($lines.Count -ge $MaxLines) { $lines.Add("... (cut at $MaxLines lines)") }
    $lines -join "`n"
}

# ------------------------------------------------------------------ acting

function Invoke-UiaElement {
    <#
      Activates an element through its pattern: Invoke, else Toggle, else SelectionItem.Select,
      else ExpandCollapse (expands, or collapses an expanded one). -Click falls back to a real
      mouse click at its center when it supports none of them.
    #>
    param([Parameter(Mandatory, ValueFromPipeline)]$Element, [switch]$Click)
    process {
        $p = $null
        if ($Element.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$p)) { $p.Invoke(); return }
        if ($Element.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern, [ref]$p)) { $p.Toggle(); return }
        if ($Element.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern, [ref]$p)) { $p.Select(); return }
        if ($Element.TryGetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern, [ref]$p)) {
            if ($p.Current.ExpandCollapseState -eq 'Expanded') { $p.Collapse() } else { $p.Expand() }
            return
        }
        if ($Click) { Invoke-ClickAt -Element $Element; return }
        $s = Get-UiaState $Element
        throw "$($s.ControlType) '$($s.Name)' supports none of Invoke/Toggle/SelectionItem/ExpandCollapse (patterns: $($s.Patterns)). Pass -Click to click it."
    }
}

function Set-UiaValue {
    <# Sets a text field through ValuePattern; no keystrokes involved. #>
    param([Parameter(Mandatory, ValueFromPipeline)]$Element, [Parameter(Mandatory)][AllowEmptyString()][string]$Value)
    process {
        $p = $null
        if (-not $Element.TryGetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern, [ref]$p)) {
            throw "'$($Element.Current.Name)' has no ValuePattern; focus it and use Send-Keys instead."
        }
        $p.SetValue($Value)
    }
}

function Invoke-ClickAt {
    <# Fallback: a left click at the element's center, or at physical screen pixels -X -Y. #>
    param($Element, [int]$X, [int]$Y)
    if ($Element) {
        $r = $Element.Current.BoundingRectangle
        if ($r.IsEmpty) { throw "'$($Element.Current.Name)' has no on-screen rectangle to click." }
        $X = [int]($r.X + $r.Width / 2); $Y = [int]($r.Y + $r.Height / 2)
        try { $Element.SetFocus() } catch { }
    }
    [void][GuiTest.Native]::SetCursorPos($X, $Y)
    [GuiTest.Native]::mouse_event(0x2, 0, 0, 0, [UIntPtr]::Zero)   # left down
    [GuiTest.Native]::mouse_event(0x4, 0, 0, 0, [UIntPtr]::Zero)   # left up
}

function Send-Keys {
    <# Fallback: keystrokes (SendKeys syntax, e.g. '^a', '{ENTER}') to the focused element, or $Element focused first. #>
    param([Parameter(Mandatory)][string]$Keys, $Element)
    if ($Element) { $Element.SetFocus() }
    [System.Windows.Forms.SendKeys]::SendWait($Keys)
}

# ------------------------------------------------------------------ screenshots

function Save-Screenshot {
    <#
      A PNG of the whole desktop, or of -Element's rectangle, in physical pixels. Saved as
      target\shots\<Name>.png in the repo, or at -Path. Returns the path.
    #>
    param([string]$Name = (Get-Date -Format 'HHmmss'), [string]$Path, $Element)
    if (-not $Path) {
        New-Item -ItemType Directory -Force $script:ShotDir | Out-Null
        $Path = Join-Path $script:ShotDir "$Name.png"
    }
    if ($Element) {
        $r = $Element.Current.BoundingRectangle
        if ($r.IsEmpty) { throw "'$($Element.Current.Name)' has no on-screen rectangle." }
        $rect = New-Object System.Drawing.Rectangle ([int]$r.X), ([int]$r.Y), ([int]$r.Width), ([int]$r.Height)
    } else {
        $rect = [System.Windows.Forms.SystemInformation]::VirtualScreen
    }
    $bmp = New-Object System.Drawing.Bitmap $rect.Width, $rect.Height
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    try {
        $g.CopyFromScreen($rect.Left, $rect.Top, 0, 0, $bmp.Size)
        $bmp.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
    } finally { $g.Dispose(); $bmp.Dispose() }
    $Path
}

# ------------------------------------------------------------------ waiting

function Wait-Until {
    <# Polls $Condition until it returns something truthy and returns that; throws after -TimeoutMs. #>
    param([Parameter(Mandatory, Position = 0)][scriptblock]$Condition, [int]$TimeoutMs = 5000, [int]$IntervalMs = 100, [string]$What = 'the condition')
    $deadline = [DateTime]::UtcNow.AddMilliseconds($TimeoutMs)
    while ($true) {
        $result = & $Condition
        if ($result) { return $result }
        if ([DateTime]::UtcNow -ge $deadline) { throw "Timed out after $TimeoutMs ms waiting for $What." }
        Start-Sleep -Milliseconds $IntervalMs
    }
}

Export-ModuleMember -Function Start-TestApp, Stop-TestApp, Get-AppLog, Start-SandboxApp, Stop-SandboxApp, Get-UiaWindow, Find-UiaElement,
    Get-UiaState, Show-UiaTree, Invoke-UiaElement, Set-UiaValue, Invoke-ClickAt, Send-Keys, Save-Screenshot, Wait-Until
