param(
    [string]$Output = "D:/C/PerroC/build/hue-d3d12",
    [string]$VsVars,
    [string]$DllTool
)

$ErrorActionPreference = 'Stop'
$native = (Resolve-Path (Join-Path $PSScriptRoot '../std/src/render/native')).Path
$outputPath = [IO.Path]::GetFullPath($Output)
New-Item -ItemType Directory -Force -Path $outputPath | Out-Null

if (!$VsVars) {
    $candidates = @(
        'C:/Program Files/Microsoft Visual Studio/2022/Community/VC/Auxiliary/Build/vcvars64.bat',
        'C:/Program Files/Microsoft Visual Studio/2022/BuildTools/VC/Auxiliary/Build/vcvars64.bat',
        'C:/Program Files/Microsoft Visual Studio/2022/Professional/VC/Auxiliary/Build/vcvars64.bat'
    )
    $VsVars = $candidates | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
}
if (!$VsVars -or !(Test-Path -LiteralPath $VsVars)) {
    throw 'Visual Studio vcvars64.bat is required to build the Windows D3D12 provider'
}
if (!$DllTool) { $DllTool = 'C:/msys64/mingw64/bin/dlltool.exe' }
if (!(Test-Path -LiteralPath $DllTool)) {
    throw "GNU dlltool is required to emit the MinGW import library: $DllTool"
}

$cpp = Join-Path $native 'rhi_d3d12.cpp'
$def = Join-Path $native 'hue_d3d12.def'
$dll = Join-Path $outputPath 'hue_d3d12.dll'
$lib = Join-Path $outputPath 'hue_d3d12.lib'
$obj = Join-Path $outputPath 'rhi_d3d12.obj'
$command = 'call "{0}" && cl /nologo /std:c++20 /EHsc /O2 /MT /c /I"{1}" "{2}" /Fo"{3}" && link /DLL /OUT:"{4}" /IMPLIB:"{5}" /DEF:"{6}" "{3}" d3d12.lib dxgi.lib dxguid.lib user32.lib' -f $VsVars, $native, $cpp, $obj, $dll, $lib, $def
& cmd.exe /d /c $command
if ($LASTEXITCODE -ne 0) { throw "D3D12 provider build failed with exit code $LASTEXITCODE" }

$gnuImport = Join-Path $outputPath 'libhue_d3d12.dll.a'
& $DllTool -d $def -D 'hue_d3d12.dll' -l $gnuImport
if ($LASTEXITCODE -ne 0) { throw "GNU import library build failed with exit code $LASTEXITCODE" }

Write-Output "Built $dll"
Write-Output "Built $gnuImport"
