# Copies the Visual C++ runtime that the bundled PostgreSQL needs into
# <Stage>\vc-runtime, and fails if a shipped program would not start on a
# Windows without the redistributable. Needs Visual Studio or its Build Tools.
param([Parameter(Mandatory)][string]$Stage, [string]$VcRedist = $env:AIDRIVE_VCREDIST)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'pe-imports.ps1')
if (-not $VcRedist) {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (Test-Path $vswhere) {
        $vs = & $vswhere -latest -products * -property installationPath
        $VcRedist = Get-ChildItem (Join-Path $vs 'VC\Redist\MSVC\*\x64\Microsoft.VC14*.CRT') -Directory -ErrorAction SilentlyContinue |
            Sort-Object FullName | Select-Object -Last 1 -ExpandProperty FullName
    }
}
$runtime = 'vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll'
if (-not $VcRedist -or @($runtime | Where-Object { -not (Test-Path (Join-Path $VcRedist $_)) }).Count) {
    throw "No Visual C++ runtime DLLs at '$VcRedist' (set AIDRIVE_VCREDIST to an ...\x64\Microsoft.VC14x.CRT folder)"
}
$target = Join-Path $Stage 'vc-runtime'
New-Item -ItemType Directory -Force $target | Out-Null
foreach ($dll in $runtime) { Copy-Item (Join-Path $VcRedist $dll) $target }
# Our programs link the runtime statically: no folder may be needed for them.
Assert-Runnable (Get-ChildItem (Join-Path $Stage '*.exe') | ForEach-Object FullName) @()
