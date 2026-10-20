# Smoke test of scripts/windows/GuiTest.psm1 against the release gpui-hello, run on the VM:
# start it, dump its UIA tree, click the button twice through UIA and once with the mouse, read the label back, screenshot.
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot '..\..\scripts\windows\GuiTest.psm1') -Force

$app = Start-TestApp (Join-Path $PSScriptRoot 'target\aarch64-pc-windows-msvc\release\gpui-hello.exe') -Environment @{ RUST_LOG = 'info' }
"started pid=$($app.Pid)"
'--- tree:'
Show-UiaTree $app.Window

$button = Find-UiaElement $app.Window -ControlType Button -NameLike 'Clicked*'
1..2 | ForEach-Object { $button | Invoke-UiaElement }
$after = Find-UiaElement $app.Window -ControlType Button -Name 'Clicked 2 times' -TimeoutMs 3000
'--- after 2 invokes:'
Get-UiaState $after | Format-List | Out-String
"window shot: $(Save-Screenshot -Element $app.Window -Name gpui-hello-window)"
"desktop shot: $(Save-Screenshot -Name gpui-hello-desktop)"

'--- fallback: a real mouse click at its center:'
Invoke-ClickAt -Element $after
(Find-UiaElement $app.Window -ControlType Button -Name 'Clicked 3 times' -TimeoutMs 3000).Current.Name

'--- a missing element fails with the tree it saw:'
try { Find-UiaElement $app.Window -Name 'No such thing' -TimeoutMs 300 | Out-Null } catch { ($_.Exception.Message -split "`n" | Select-Object -First 3) -join "`n" }
Stop-TestApp $app.Name
'ok'
