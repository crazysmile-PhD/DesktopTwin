#Requires -Version 7.0
# Run just the regression suites for a set of audit IDs on Windows.
# Example from the repository root: ./build/test-state-machines.ps1 -Id F01,A11,B02
[CmdletBinding()]
param(
    [string[]] $Id = @(),
    [switch] $Release,
    [switch] $IncludeNative
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$map = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'state-machine-tests.json') -Raw |
    ConvertFrom-Json -AsHashtable
$selected = @($Id -split ',' | ForEach-Object { $_.Trim().ToUpperInvariant() } | Sort-Object -Unique)
if ($Id.Count -eq 0) { $selected = @($map.Keys) }
foreach ($key in $selected) {
    if (!$map.Contains($key)) { throw "Unknown state-machine ID '$key'." }
}

$tests = @($selected | ForEach-Object { $map[$_] } | Sort-Object -Unique -CaseSensitive)
if (!$tests.Count) { throw 'No regression tests selected.' }
$cargoArgs = @('test', '--locked', '--all-features', '--bin', 'DesktopTwin')
if ($Release) { $cargoArgs += '--release' }

Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    # Rust test filters can silently match zero tests after a rename. Check
    # every mapping against the compiled test binary before selecting cases.
    $listing = @(& cargo @cargoArgs -- --list)
    if ($LASTEXITCODE) { throw "Cannot list tests (cargo exit $LASTEXITCODE)." }
    $known = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    foreach ($line in $listing) {
        if ($line -cmatch '^(\S+): test$') { $null = $known.Add($Matches[1]) }
    }
    foreach ($key in $map.Keys) {
        if (!$map[$key].Count) { throw "Empty test suite for $key." }
        foreach ($test in $map[$key]) {
            if (!$known.Contains($test)) { throw "Missing regression test for $key - $test" }
        }
    }
    $filters = @('--test-threads=1', '--exact')
    if ($IncludeNative) { $filters += '--include-ignored' }
    Write-Host "Selected $($selected.Count) state machines and $($tests.Count) distinct tests."
    & cargo @cargoArgs -- @filters @tests
    if ($LASTEXITCODE) { throw "Regression tests failed (cargo exit $LASTEXITCODE)." }
}
finally {
    Pop-Location
}
