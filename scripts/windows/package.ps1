# Packs a release layout from bundle.sh (gpui-box\ with gpui-box.exe and helper\) into the Windows
# release assets: gpui-box-<version>-windows-<arch>-setup.exe and gpui-box-<version>-windows-<arch>.zip.
# The version is gpui-box.exe's ProductVersion. Prints the paths.
#
#   package.ps1 -Layout <dir> -Arch <x86_64|aarch64> -Out <dir> [-Iscc <ISCC.exe>]
param(
  [Parameter(Mandatory)] [string] $Layout,
  [Parameter(Mandatory)] [ValidateSet('x86_64', 'aarch64')] [string] $Arch,
  [Parameter(Mandatory)] [string] $Out,
  [string] $Iscc
)
$ErrorActionPreference = 'Stop'

$Layout = (Resolve-Path $Layout).Path
$exe = Join-Path $Layout 'gpui-box.exe'
foreach ($file in $exe, (Join-Path $Layout 'helper\gpui-box-helper.exe'), (Join-Path $Layout 'helper\sing-box.exe')) {
  if (-not (Test-Path $file -PathType Leaf)) { throw "missing $file" }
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
$name = "gpui-box-$version-windows-$Arch"
$setup = Join-Path $Out "$name-setup.exe"
$zip = Join-Path $Out "$name.zip"
Remove-Item -Force -ErrorAction SilentlyContinue $setup, $zip

& $Iscc /Q "/DSourceDir=$Layout" "/DArch=$Arch" "/DOutputDir=$Out" (Join-Path $PSScriptRoot 'installer.iss')
if ($LASTEXITCODE -ne 0) { throw "ISCC.exe exited with $LASTEXITCODE" }
if (-not (Test-Path $setup)) { throw "ISCC.exe did not write $setup" }

# The archive holds the layout as a gpui-box folder.
$stage = Join-Path ([IO.Path]::GetTempPath()) ([IO.Path]::GetRandomFileName())
try {
  New-Item -ItemType Directory -Path $stage | Out-Null
  Copy-Item -Recurse $Layout (Join-Path $stage 'gpui-box')
  & tar.exe -a -c -f $zip -C $stage gpui-box
  if ($LASTEXITCODE -ne 0) { throw "tar.exe exited with $LASTEXITCODE" }
} finally {
  Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $stage
}

$setup
$zip
