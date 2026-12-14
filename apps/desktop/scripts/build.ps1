# Builds the Windows installer:
#   apps/desktop/src-tauri/target/release/bundle/nsis/AIDrive_<version>_x64-setup.exe
# Arguments go to stage.ps1 (-PgSql, -SkipWeb, -SkipCargo).
$ErrorActionPreference = 'Stop'
# Windows PowerShell 5.1 turns a native program's stderr into a terminating
# error under 'Stop' when output is redirected; the exit code decides instead.
function Invoke-Native([string]$What, [scriptblock]$Block) {
    $saved = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try { & $Block 2>&1 | ForEach-Object { "$_" } } finally { $ErrorActionPreference = $saved }
    if ($LASTEXITCODE) { throw "$What failed (exit $LASTEXITCODE)" }
}
$desktop = Split-Path -Parent $PSScriptRoot
& (Join-Path $PSScriptRoot 'stage.ps1') @args
$repo = (Resolve-Path (Join-Path $desktop '..\..')).Path
Push-Location $desktop
$saved = $env:RUSTFLAGS, $env:CFLAGS
try {
    if (-not (Test-Path 'node_modules\.package-lock.json')) { Invoke-Native 'npm ci' { npm ci --no-audit --no-fund } }
    # As in stage.ps1: static C runtime, no build-machine paths.
    $env:RUSTFLAGS = "-C target-feature=+crt-static --remap-path-prefix=$env:USERPROFILE=~ --remap-path-prefix=$repo=aidrive"
    $env:CFLAGS = "/d1trimfile:$env:USERPROFILE\ /d1trimfile:$repo\"
    Invoke-Native 'tauri build' { npx tauri build }
} finally { $env:RUSTFLAGS, $env:CFLAGS = $saved; Pop-Location }
$app = Join-Path $desktop 'src-tauri\target\release\AIDrive.exe'
$text = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($app))
if ($text.IndexOf($env:USERPROFILE, [StringComparison]::OrdinalIgnoreCase) -ge 0) { throw "AIDrive.exe contains the build machine's user folder" }
. (Join-Path $PSScriptRoot '..\..\..\scripts\pe-imports.ps1')
Assert-Runnable @($app) @()
Get-ChildItem (Join-Path $desktop 'src-tauri\target\release\bundle\nsis\*.exe') | Format-Table Name, Length, LastWriteTime
