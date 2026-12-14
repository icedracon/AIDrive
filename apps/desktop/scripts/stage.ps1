# Collects what the installer ships into apps/desktop/stage/stack:
#   bin/       aidrive-api.exe (no embedded PostgreSQL), aidrive-db.exe, and
#              aidrive-extract.exe with PDFium's pdfium.dll beside the API, and
#              aidrive-mcp-server.exe (connects Claude Code, Codex and OpenCode)
#   pgsql/     the PostgreSQL server programs, libraries and share files
#   web/       the dashboard as static files (next build, AIDRIVE_WEB_EXPORT=1)
#   migrations/, db/bootstrap.sql, db/app-password.sql
#   licenses/  AIDrive's, PostgreSQL's, and PDFium's in licenses/pdfium/
# Needs Rust, Node.js, Python 3, an EDB PostgreSQL 17 Windows folder (-PgSql), the dist
# folder of bblanchon/pdfium-binaries chromium/8206 for win-x64 (-Pdfium) and the
# Visual C++ redistributable folder of Visual Studio or its Build Tools
# (-VcRedist, found with vswhere when not given).
param(
    [string]$PgSql = $(if ($env:AIDRIVE_PGSQL) { $env:AIDRIVE_PGSQL } else { Join-Path $env:USERPROFILE '.aidrive\pgsql' }),
    [string]$VcRedist = $env:AIDRIVE_VCREDIST,
    [string]$Pdfium = $(if ($env:AIDRIVE_PDFIUM_DIST) { $env:AIDRIVE_PDFIUM_DIST } else { Join-Path $env:USERPROFILE '.aidrive\tools\pdfium\chromium-8206\dist' }),
    [string]$Python = 'python',
    [switch]$SkipWeb,
    [switch]$SkipCargo
)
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
. (Join-Path $PSScriptRoot '..\..\..\scripts\pe-imports.ps1')
$repo = (Resolve-Path (Join-Path $desktop '..\..')).Path
$stage = Join-Path $desktop 'stage\stack'
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $repo 'target' }

if (-not (Test-Path (Join-Path $PgSql 'bin\postgres.exe'))) { throw "No PostgreSQL at $PgSql (set -PgSql or AIDRIVE_PGSQL)" }
# PostgreSQL's programs need the Visual C++ runtime, which a clean Windows
# does not have. Microsoft allows shipping these DLLs beside the programs
# that use them ("app-local"); our own programs link it statically instead.
if (-not $VcRedist) {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (Test-Path $vswhere) {
        $vs = & $vswhere -latest -products * -property installationPath
        $VcRedist = Get-ChildItem (Join-Path $vs 'VC\Redist\MSVC\*\x64\Microsoft.VC14*.CRT') -Directory -ErrorAction SilentlyContinue |
            Sort-Object FullName | Select-Object -Last 1 -ExpandProperty FullName
    }
}
# The DLL that THIRD-PARTY-NOTICES.md names, and the PDFium build the API's
# text profile (apps/api/src/text.rs) promises: stored text is tagged with it.
$pdfiumSha256 = '6cf559f7cfc9b780802a2416494b3b3043f67be8e09b08037a3b35e6a7002f8b'
$pdfiumDll = Join-Path $Pdfium 'bin\pdfium.dll'
if (-not (Test-Path $pdfiumDll)) { throw "No PDFium at $Pdfium (set -Pdfium or AIDRIVE_PDFIUM_DIST to the dist folder of pdfium-win-x64.tgz)" }
if ((Get-FileHash -Algorithm SHA256 $pdfiumDll).Hash -ne $pdfiumSha256) { throw "$pdfiumDll is not the pdfium.dll named in THIRD-PARTY-NOTICES.md" }
$profileBuild = [regex]::Match((Get-Content -Raw (Join-Path $repo 'apps\api\src\text.rs')), 'PROFILE: &str = "pdfium-(\d+)').Groups[1].Value
$pdfiumBuild = [regex]::Match((Get-Content -Raw (Join-Path $Pdfium 'VERSION')), 'BUILD=(\d+)').Groups[1].Value
if (-not $profileBuild -or $profileBuild -ne $pdfiumBuild) { throw "PDFium build $pdfiumBuild does not match the API's text profile (pdfium-$profileBuild)" }

$runtime = 'vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll'
if (-not $VcRedist -or @($runtime | Where-Object { -not (Test-Path (Join-Path $VcRedist $_)) }).Count) {
    throw "No Visual C++ runtime DLLs at '$VcRedist' (set -VcRedist or AIDRIVE_VCREDIST to an ...\x64\Microsoft.VC143.CRT folder)"
}

if (-not $SkipWeb) {
    Push-Location (Join-Path $repo 'apps\web')
    try {
        if (-not (Test-Path 'node_modules\.package-lock.json')) { Invoke-Native 'npm ci' { npm ci --no-audit --no-fund } }
        if (Test-Path 'out') { Remove-Item -Recurse -Force 'out' }
        $env:AIDRIVE_WEB_EXPORT = '1'; $env:NEXT_TELEMETRY_DISABLED = '1'
        Invoke-Native 'next build' { npx next build --webpack }
    } finally {
        Remove-Item Env:AIDRIVE_WEB_EXPORT -ErrorAction SilentlyContinue
        Pop-Location
    }
}
if (-not (Test-Path (Join-Path $repo 'apps\web\out\index.html'))) { throw 'apps/web/out is missing; run without -SkipWeb' }

if (-not $SkipCargo) {
    Push-Location $repo
    try {
        # Without the embedded-db feature: the desktop app runs its own PostgreSQL.
        # Panic messages (Rust) and __FILE__ (C, through MSVC) carry source
        # paths; trim them so the build machine's user folder and checkout
        # location do not ship.
        $saved = $env:RUSTFLAGS, $env:CFLAGS
        # RUSTFLAGS replaces .cargo/config.toml's flags, so it repeats the
        # static C runtime from there.
        $env:RUSTFLAGS = "-C target-feature=+crt-static --remap-path-prefix=$env:USERPROFILE=~ --remap-path-prefix=$repo=aidrive"
        $env:CFLAGS = "/d1trimfile:$env:USERPROFILE\ /d1trimfile:$repo\"
        try {
            Invoke-Native 'cargo build' { cargo build --release --locked -p aidrive-api -p aidrive-db -p aidrive-extract -p aidrive-mcp-server --no-default-features }
        } finally { $env:RUSTFLAGS, $env:CFLAGS = $saved }
    } finally { Pop-Location }
}

if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
foreach ($d in 'bin', 'pgsql\bin', 'pgsql\lib', 'pgsql\share', 'db', 'licenses') {
    New-Item -ItemType Directory -Force (Join-Path $stage $d) | Out-Null
}
$ours = 'aidrive-api.exe', 'aidrive-db.exe', 'aidrive-extract.exe', 'aidrive-mcp-server.exe'
foreach ($exe in $ours) { Copy-Item (Join-Path $target "release\$exe") (Join-Path $stage 'bin') }
# The API looks for the helper and PDFium beside its own program.
Copy-Item $pdfiumDll (Join-Path $stage 'bin')
foreach ($exe in $ours) {
    $text = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes((Join-Path $stage "bin\$exe")))
    if ($text.IndexOf($env:USERPROFILE, [StringComparison]::OrdinalIgnoreCase) -ge 0) {
        throw "$exe contains the build machine's user folder; rebuild without -SkipCargo"
    }
}
Copy-Item -Recurse (Join-Path $repo 'apps\web\out') (Join-Path $stage 'web')
Copy-Item -Recurse (Join-Path $repo 'migrations') (Join-Path $stage 'migrations')
Copy-Item (Join-Path $repo 'db\bootstrap.sql') (Join-Path $stage 'db')
Copy-Item (Join-Path $desktop 'stack\db\app-password.sql') (Join-Path $stage 'db')

# Server programs only: no pgAdmin, StackBuilder (wx*), headers, docs or
# message translations.
foreach ($exe in 'postgres.exe', 'pg_ctl.exe', 'initdb.exe', 'psql.exe') {
    Copy-Item (Join-Path $PgSql "bin\$exe") (Join-Path $stage 'pgsql\bin')
}
Get-ChildItem (Join-Path $PgSql 'bin\*.dll') | Where-Object { $_.Name -notlike 'wx*' } |
    Copy-Item -Destination (Join-Path $stage 'pgsql\bin')
foreach ($dll in $runtime) { Copy-Item (Join-Path $VcRedist $dll) (Join-Path $stage 'pgsql\bin') }
# PL/Perl, PL/Python and PL/Tcl need a Perl, Python or Tcl install that the
# bundle does not have; leave them and their transforms out.
$languages = 'pl(perl|python|tcl)'
Get-ChildItem (Join-Path $PgSql 'lib\*.dll') | Where-Object { $_.Name -notmatch $languages } |
    Copy-Item -Destination (Join-Path $stage 'pgsql\lib')
Get-ChildItem (Join-Path $PgSql 'share') | Where-Object { $_.Name -notin 'locale', 'doc' } |
    Copy-Item -Recurse -Destination (Join-Path $stage 'pgsql\share')
Get-ChildItem (Join-Path $stage 'pgsql\share\extension') | Where-Object { $_.Name -match $languages } | Remove-Item

$licenses = Join-Path $stage 'licenses'
$pythonExe = (Get-Command $Python -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
Invoke-Native 'collect third-party notices' {
    & $pythonExe -I -B (Join-Path $repo 'scripts\third-party-licenses.py') (Join-Path $licenses 'THIRD-PARTY-LICENSES.txt') --desktop --target x86_64-pc-windows-msvc
}
Copy-Item (Join-Path $PgSql 'server_license.txt') (Join-Path $licenses 'PostgreSQL-LICENSE.txt')
Copy-Item (Join-Path $PgSql 'commandlinetools_3rd_party_licenses.txt') (Join-Path $licenses 'PostgreSQL-third-party-licenses.txt')
foreach ($f in 'LICENSE-APACHE', 'LICENSE-MIT', 'THIRD-PARTY-NOTICES.md') { Copy-Item (Join-Path $repo $f) $licenses }
# PDFium's notices and those of the libraries compiled into it, plus the MIT
# licence of the pdfium-binaries build.
$pdfiumLicenses = Join-Path $licenses 'pdfium'
Copy-Item -Recurse (Join-Path $Pdfium 'licenses') $pdfiumLicenses
Copy-Item (Join-Path $Pdfium 'LICENSE') (Join-Path $pdfiumLicenses 'pdfium-binaries-LICENSE.txt')
if (-not (Test-Path (Join-Path $pdfiumLicenses 'pdfium.txt'))) { throw "No licenses\pdfium.txt in $Pdfium" }

# Every DLL a shipped program or library loads is in the bundle or part of
# Windows, judged from the files, not from what this computer has installed.
Assert-Runnable (Get-ChildItem -Recurse -File (Join-Path $stage 'pgsql') -Include *.exe, *.dll | ForEach-Object FullName) @(Join-Path $stage 'pgsql\bin')
# pdfium.dll is loaded at run time, so no import table names it; list it.
Assert-Runnable (Get-ChildItem (Join-Path $stage 'bin') -Include *.exe, *.dll -Recurse | ForEach-Object FullName) @(Join-Path $stage 'bin')
# A missing DLL shows up here, not on the owner's first start.
foreach ($exe in 'postgres.exe', 'initdb.exe', 'pg_ctl.exe', 'psql.exe') {
    $out = & (Join-Path $stage "pgsql\bin\$exe") --version
    if ($LASTEXITCODE) { throw "$exe does not run from the stage folder" }
    Write-Host "$exe : $out"
}
# The API resolves the helper and PDFium beside aidrive-api.exe unless
# AIDRIVE_EXTRACT_BIN or AIDRIVE_PDFIUM_DLL point elsewhere. Resolve them the
# same way with those variables cleared, so a development PDFium set in this
# shell cannot stand in for the staged one, and read one PDF and one XLSX.
$api = Join-Path $stage 'bin\aidrive-api.exe'
$saved = $env:AIDRIVE_EXTRACT_BIN, $env:AIDRIVE_PDFIUM_DLL
Remove-Item Env:AIDRIVE_EXTRACT_BIN, Env:AIDRIVE_PDFIUM_DLL -ErrorAction SilentlyContinue
try {
    $beside = Split-Path -Parent $api
    $helper = Join-Path $beside 'aidrive-extract.exe'
    $dll = Join-Path $beside 'pdfium.dll'
    foreach ($sample in 'p1-report.pdf', 'x1-budget.xlsx') {
        $json = & $helper --pdfium $dll (Join-Path $repo "apps\extract\tests\corpus\$sample")
        if ($LASTEXITCODE) { throw "aidrive-extract.exe failed on $sample from the stage folder (exit $LASTEXITCODE)" }
        $out = $json | ConvertFrom-Json
        if ($out.status -ne 'done' -or -not @($out.units).Count) { throw "aidrive-extract.exe read no text from $sample with the staged pdfium.dll (status $($out.status))" }
        Write-Host ("aidrive-extract.exe : {0} -> {1} units" -f $sample, @($out.units).Count)
    }
} finally { $env:AIDRIVE_EXTRACT_BIN, $env:AIDRIVE_PDFIUM_DLL = $saved }
# The installer's connect step runs this program from the stage folder.
# Without --client it prints its usage and exits 1; stderr must not stop the script.
$saved = $ErrorActionPreference; $ErrorActionPreference = 'Continue'
try { $help = & (Join-Path $stage 'bin\aidrive-mcp-server.exe') connect 2>&1 | Out-String } finally { $ErrorActionPreference = $saved }
if ($help -notmatch '--client') { throw 'aidrive-mcp-server.exe does not run from the stage folder' }
Write-Host 'aidrive-mcp-server.exe : runs'
$size = (Get-ChildItem -Recurse -File $stage | Measure-Object Length -Sum).Sum / 1MB
Write-Host ("Staged {0:N0} MB in {1}" -f $size, $stage)
