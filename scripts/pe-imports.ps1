# Which DLLs a Windows program needs, and whether a clean Windows has them.
# Dot-sourced by vc-runtime.ps1 and apps/desktop/scripts/{stage,build}.ps1:
#   Get-PeImports <file>       the DLL names in its import and delay-import tables
#   Assert-Runnable <files> <dirs>
#       throws unless every DLL that <files> import is in one of <dirs> or
#       ships with Windows. The Visual C++ runtime does not ship with Windows,
#       so it must be in <dirs> even when this computer happens to have it.

function Get-PeImports([string]$Path) {
    $b = [IO.File]::ReadAllBytes($Path)
    if ($b.Length -lt 64 -or [BitConverter]::ToUInt16($b, 0) -ne 0x5A4D) { return @() }
    $pe = [BitConverter]::ToInt32($b, 0x3C)
    if ([BitConverter]::ToUInt32($b, $pe) -ne 0x4550) { return @() }
    $sections = [BitConverter]::ToUInt16($b, $pe + 6)
    $optSize = [BitConverter]::ToUInt16($b, $pe + 20)
    $opt = $pe + 24
    $dirs = $opt + $(if ([BitConverter]::ToUInt16($b, $opt) -eq 0x20B) { 112 } else { 96 })
    $table = $opt + $optSize
    $toOffset = {
        param([uint32]$rva)
        for ($i = 0; $i -lt $sections; $i++) {
            $s = $table + 40 * $i
            $va = [BitConverter]::ToUInt32($b, $s + 12)
            $size = [Math]::Max([BitConverter]::ToUInt32($b, $s + 8), [BitConverter]::ToUInt32($b, $s + 16))
            if ($rva -ge $va -and $rva -lt $va + $size) { return [int]($rva - $va + [BitConverter]::ToUInt32($b, $s + 20)) }
        }
        return -1
    }
    $readName = {
        param([uint32]$rva)
        $o = & $toOffset $rva
        if ($o -lt 0) { return $null }
        $end = [Array]::IndexOf($b, [byte]0, $o)
        [Text.Encoding]::ASCII.GetString($b, $o, $end - $o)
    }
    $names = New-Object System.Collections.Generic.List[string]
    # Import directory (index 1, 20-byte entries, name at +12) and delay
    # imports (index 13, 32-byte entries, name at +4).
    foreach ($d in @(@{ Index = 1; Entry = 20; Name = 12 }, @{ Index = 13; Entry = 32; Name = 4 })) {
        $rva = [BitConverter]::ToUInt32($b, $dirs + 8 * $d.Index)
        if ($rva -eq 0) { continue }
        $o = & $toOffset $rva
        if ($o -lt 0) { continue }
        while ($true) {
            $nameRva = [BitConverter]::ToUInt32($b, $o + $d.Name)
            if ($nameRva -eq 0) { break }
            $n = & $readName $nameRva
            if ($n) { $names.Add($n.ToLowerInvariant()) }
            $o += $d.Entry
        }
    }
    $names | Select-Object -Unique
}

# The Visual C++ runtime and its relatives: never assume Windows has them.
$script:Redistributable = '^(vcruntime|msvcp|concrt|vccorlib|vcomp|mfc|ucrtbased)'

function Assert-Runnable([string[]]$Files, [string[]]$Dirs) {
    $system = Join-Path $env:SystemRoot 'System32'
    $missing = @()
    foreach ($f in $Files) {
        foreach ($dll in Get-PeImports $f) {
            if ($dll -match '^(api|ext)-ms-') { continue }
            if (@($Dirs | Where-Object { Test-Path (Join-Path $_ $dll) }).Count) { continue }
            if ($dll -notmatch $script:Redistributable -and (Test-Path (Join-Path $system $dll))) { continue }
            $missing += "$(Split-Path -Leaf $f) needs $dll"
        }
    }
    if ($missing) { throw "Not bundled and not part of Windows:`n  " + ($missing -join "`n  ") }
}
