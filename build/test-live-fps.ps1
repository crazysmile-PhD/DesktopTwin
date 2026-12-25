#Requires -Version 7.0
param([Parameter(Mandatory)][string]$PipeName)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$client = Join-Path $PSScriptRoot 'control-client.ps1'
$response = & $client -PipeName $PipeName -RequestJson '{"command":"fps"}' | ConvertFrom-Json
if ($response.ok -isnot [bool] -or -not $response.ok) { throw $response.error }

$reading = $response.result
foreach ($field in 'sampleCount', 'elapsedSeconds', 'inputFps', 'outputFps') {
    $value = $reading.$field
    if (($value -isnot [long] -and $value -isnot [int] -and $value -isnot [double]) -or
        -not [double]::IsFinite($value) -or $value -lt 0) {
        throw "Invalid FPS response field '$field'."
    }
}
if ($reading.sampleCount -ne 1 -or $reading.elapsedSeconds -lt 0.5 -or $reading.elapsedSeconds -gt 1.5) {
    throw 'Expected one sample lasting 0.5 to 1.5 seconds.'
}
$reading
