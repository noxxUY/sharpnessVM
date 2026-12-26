# Builds and runs the loopback test with Visual Studio's cl.exe. Installs nothing.
#   build.ps1 -Virgl <utmapp/virglrenderer checkout> -Mesa <utmapp/mesa checkout> -Out <new or own directory>
param([Parameter(Mandatory)][string]$Virgl, [Parameter(Mandatory)][string]$Mesa, [Parameter(Mandatory)][string]$Out, [switch]$NoRun)
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$vs = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (-not $vs) { throw 'Visual Studio with the C++ tools was not found' }
New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path $Out).Path
$hostInc = "$((Resolve-Path $Virgl).Path)\src\neptune"
$guestInc = "$((Resolve-Path $Mesa).Path)\src\virtio\neptune"
$flags = '/nologo /c /std:c11 /Od /MT /utf-8 /W1 /wd4068 /D_CRT_SECURE_NO_WARNINGS'
$cmd = @"
@echo off
call "$vs\VC\Auxiliary\Build\vcvars64.bat" >nul || exit /b 1
cd /d "$Out"
cl $flags /I"$here\host" /I"$hostInc" "$here\host.c" || exit /b 1
cl $flags /I"$here\guest" /I"$guestInc" "$here\guest.c" || exit /b 1
cl $flags "$here\native.c" || exit /b 1
link /nologo /out:loopback.exe host.obj guest.obj native.obj d3d11.lib d3d12.lib dxgi.lib dxguid.lib || exit /b 1
"@
Set-Content -Encoding ascii "$Out\build.cmd" $cmd
& cmd.exe /c "$Out\build.cmd"
if ($LASTEXITCODE) { throw "build failed ($LASTEXITCODE)" }
if (-not $NoRun) { & "$Out\loopback.exe"; exit $LASTEXITCODE }
