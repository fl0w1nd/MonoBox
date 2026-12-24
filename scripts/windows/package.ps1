param(
  [Parameter(Mandatory)] [string] $Layout,
  [Parameter(Mandatory)] [ValidateSet('x86_64', 'aarch64')] [string] $Arch,
  [Parameter(Mandatory)] [string] $Out,
  [string] $Iscc
)
$ErrorActionPreference = 'Stop'

$Layout = (Resolve-Path $Layout).Path
$exe = Join-Path $Layout 'monobox.exe'
$files = @(
  'monobox.exe', 'helper\monobox-helper.exe', 'helper\sing-box.exe'
  'docs\monobox\agent.md', 'docs\sing-box\LICENSE', 'docs\sing-box\SOURCE', 'docs\sing-box\configuration\index.md'
)
foreach ($file in $files) {
  if (-not (Test-Path (Join-Path $Layout $file) -PathType Leaf)) { throw "missing $file in $Layout" }
}
$version = (Get-Item $exe).VersionInfo.ProductVersion
if (-not $version) { throw "$exe has no ProductVersion" }

if (-not $Iscc) {
  $Iscc = @(
    (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
  ) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
  if (-not $Iscc) { throw 'ISCC.exe not found (pass -Iscc)' }
}

New-Item -ItemType Directory -Force -Path $Out | Out-Null
$Out = (Resolve-Path $Out).Path
$name = "MonoBox-$version-windows-$Arch"
$setup = Join-Path $Out "$name-setup.exe"
$zip = Join-Path $Out "$name.zip"
Remove-Item -Force -ErrorAction SilentlyContinue $setup, $zip

& $Iscc /Q "/DSourceDir=$Layout" "/DArch=$Arch" "/DOutputDir=$Out" (Join-Path $PSScriptRoot 'installer.iss')
if ($LASTEXITCODE -ne 0) { throw "ISCC.exe exited with $LASTEXITCODE" }
if (-not (Test-Path $setup)) { throw "ISCC.exe did not write $setup" }

$stage = Join-Path ([IO.Path]::GetTempPath()) ([IO.Path]::GetRandomFileName())
try {
  New-Item -ItemType Directory -Path $stage | Out-Null
  Copy-Item -Recurse $Layout (Join-Path $stage 'monobox')
  & tar.exe -a -c -f $zip -C $stage monobox
  if ($LASTEXITCODE -ne 0) { throw "tar.exe exited with $LASTEXITCODE" }
} finally {
  Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $stage
}

$setup
$zip
