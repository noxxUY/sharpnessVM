# Builds UTM's viogpu3d.sys (x64, Windows 11) from the sources that fetch.sh downloads. Installs nothing.
#   build-driver.ps1 -Source <fetch.sh directory>\viogpu-wddm [-Check]
#
# Needs Visual Studio 2022 with C++ and the Windows Driver Kit for SDK 10.0.26100 (or an EWDK prompt).
# The result is a kernel driver without the Direct3D user-mode DLLs, which come from Mesa and need Meson.
# It has no Microsoft signature: Windows loads it only in test mode. Never load it on the host.
# -Check only reports what is missing.
param([Parameter(Mandatory)][string]$Source, [switch]$Check)
$ErrorActionPreference = 'Stop'
$commit = 'd25bb08c4a9cfb034f4db9ea9e2982a8be02e86b'
$Source = (Resolve-Path $Source).Path
$missing = @()

$head = & git -C $Source rev-parse HEAD
if ($head -ne $commit) { throw "$Source is at $head, expected $commit" }

$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$vs = if (Test-Path $vswhere) { & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath }
if ($vs) { "Visual Studio: $vs" } else { $missing += 'Visual Studio 2022 with "Desktop development with C++"' }

$kits = "${env:ProgramFiles(x86)}\Windows Kits\10"
$km = Get-ChildItem "$kits\Include\*\km\ntddk.h" -ErrorAction SilentlyContinue | Select-Object -Last 1
if ($km) { "WDK headers: $($km.DirectoryName)" } else { $missing += 'Windows Driver Kit 10.0.26100 (km headers and libraries, inf2cat)' }
$toolset = if ($vs) { Get-ChildItem "$vs\MSBuild\Microsoft\VC\*\Platforms\x64\PlatformToolsets\WindowsKernelModeDriver10.0" -ErrorAction SilentlyContinue }
if ($toolset) { 'WDK toolset: found' } else { $missing += 'the "Windows Driver Kit" component of Visual Studio (WindowsKernelModeDriver10.0 toolset)' }

if ($missing) {
    'Missing:'
    $missing | ForEach-Object { "  - $_" }
    exit 1
}
if ($Check) { 'Everything needed is here.'; exit 0 }

& cmd.exe /c "`"$Source\build.bat`" viogpu3d x64 Win11 Release"
if ($LASTEXITCODE) { throw "build failed ($LASTEXITCODE)" }
Get-ChildItem $Source -Recurse -Filter viogpu3d.sys | Get-FileHash -Algorithm SHA256 | Format-List Path, Hash
