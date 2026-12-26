# Gives Windows modern OpenGL (4.6) and Vulkan inside the VM, drawn by the processor. Without it Windows only has
# OpenGL 1.1 and programs such as Blender do not open. Run it as administrator, once. DirectX works without it.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$version = '26.3.3'
$sha256 = '13e1eac06eae95235d9fc539479e76249aae620073db2a9f3724c25a4d92f48c'
$url = "https://github.com/pal1000/mesa-dist-win/releases/download/$version/mesa3d-$version-release-msvc.7z"

$admin = [Security.Principal.WindowsBuiltInRole]::Administrator
if (-not ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole($admin)) {
    throw 'Hay que ejecutarlo como administrador.'
}
$dir = Join-Path $env:TEMP "mesa-$version"
New-Item -ItemType Directory -Force $dir | Out-Null
& curl.exe -sSL --fail --retry 5 -o "$dir\mesa.7z" $url
if ($LASTEXITCODE) { throw "No se pudo bajar Mesa (curl $LASTEXITCODE)." }
if ((Get-FileHash "$dir\mesa.7z").Hash -ne $sha256) { throw 'El archivo de Mesa no es el esperado.' }
& "$env:SystemRoot\System32\tar.exe" -xf "$dir\mesa.7z" -C $dir
if ($LASTEXITCODE) { throw "No se pudo descomprimir Mesa (tar $LASTEXITCODE)." }

# The files go in under the names Mesa's own system-wide installer uses, so that one can update or remove them.
foreach ($a in @(@{ from = 'x64'; to = 'System32'; reg = 'HKLM:\SOFTWARE'; view = 'x86_64' }, @{ from = 'x86'; to = 'SysWOW64'; reg = 'HKLM:\SOFTWARE\WOW6432Node'; view = 'x86' })) {
    $to = Join-Path $env:SystemRoot $a.to
    Copy-Item "$dir\$($a.from)\libgallium_wgl.dll" "$to\mesadrv.dll" -Force
    Copy-Item "$dir\$($a.from)\dxil.dll", "$dir\$($a.from)\vulkan_lvp.dll", "$dir\$($a.from)\lvp_icd.$($a.view).json" $to -Force
    $gl = "$($a.reg)\Microsoft\Windows NT\CurrentVersion\OpenGLDrivers\MSOGL"
    New-Item $gl -Force | Out-Null
    foreach ($v in @{ DriverVersion = 1; Flags = 1; Version = 2 }.GetEnumerator()) { Set-ItemProperty $gl $v.Key $v.Value -Type DWord }
    Set-ItemProperty $gl DLL 'mesadrv.dll'
    $vk = "$($a.reg)\Khronos\Vulkan\Drivers"
    New-Item $vk -Force | Out-Null
    Set-ItemProperty $vk "$to\lvp_icd.$($a.view).json" 0 -Type DWord
}
# Plain software drawing: the other choice, over DirectX 12, would go through Windows' own software DirectX.
[Environment]::SetEnvironmentVariable('GALLIUM_DRIVER', 'llvmpipe', 'Machine')
Remove-Item $dir -Recurse -Force
'Listo: OpenGL y Vulkan por software. Los programas que ya estaban abiertos hay que abrirlos de nuevo.'
