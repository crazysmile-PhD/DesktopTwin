#Requires -Version 7.0
[CmdletBinding()]
param([string]$Destination=(Join-Path $PSScriptRoot 'dist'), [switch]$UseCachedPresentMon, [switch]$IncludeBenchmark)
$ErrorActionPreference="Stop"
Set-StrictMode -Version Latest
Push-Location $PSScriptRoot
try {
    if (!$IsWindows -or ![Environment]::Is64BitProcess) { throw 'Use Windows x64.' }
    $out=(New-Item -ItemType Directory -Path $Destination -Force).FullName
    $version='2.6.1'
    $presentMonHash=(Get-Content -LiteralPath 'assets/PresentMon.sha256' -Raw -ErrorAction Stop).Trim()
    if ($presentMonHash -cnotmatch '^[0-9a-fA-F]{64}$') { throw 'Invalid SHA-256 in assets/PresentMon.sha256' }
    $source="https://raw.githubusercontent.com/GameTechDev/PresentMon/v$version"
    $pm=(New-Item -ItemType Directory -Path (Join-Path $out 'PresentMon') -Force).FullName
    $cache=(New-Item -ItemType Directory -Path "target/PresentMon/$version" -Force).FullName
    foreach ($file in @(
        @{Name="PresentMon-$version-x64.exe"; Base="https://github.com/GameTechDev/PresentMon/releases/download/v$version"; Hash=$presentMonHash}
        @{Name="LICENSE.txt"; Base=$source; Hash='4C949341B1893C8C6AD82F7FB4EEDF622CD1FD9C22A9AF8F19B2DAC19D1947B6'}
        @{Name="THIRD_PARTY.txt"; Base=$source; Hash='E039937F1A2FC2EB8F24A25B4229551A5A8056026D2DA878507E20269EB56267'}
    )) {
        $path=Join-Path $cache $file.Name
        if(!(Test-Path -LiteralPath $path) -or (Get-FileHash -LiteralPath $path).Hash -ne $file.Hash){
            if($UseCachedPresentMon){ throw "Cache miss: $($file.Name)" }
            Invoke-WebRequest -Uri "$($file.Base)/$($file.Name)" -OutFile $path
        }
        if((Get-FileHash -LiteralPath $path).Hash -ne $file.Hash){ throw "PresentMon hash mismatch: $($file.Name)" }
        Copy-Item -LiteralPath $path -Destination $pm
    }
    cargo build --release --locked
    if($LASTEXITCODE){throw 'Build failed'}
    $target=if($env:CARGO_TARGET_DIR){$env:CARGO_TARGET_DIR}else{'target'}
    $bin=Join-Path $target 'release/DesktopTwin.exe'
    Copy-Item -LiteralPath (Join-Path $target 'release/FrameRecorder.exe') -Destination (Join-Path $out 'DesktopTwin.FrameRecorder.exe')
    Copy-Item -LiteralPath (Join-Path $target 'release/FrameRecorder.exe') -Destination (Join-Path $out 'DesktopTwin.LiveFPS.exe')
    foreach($name in 'DesktopTwin.exe','DesktopTwin-AI.exe','DesktopTwin-HoYoPlay.exe'){
        Copy-Item -LiteralPath $bin -Destination (Join-Path $out $name)
    }
    Copy-Item -LiteralPath 'build/agent.ps1','build/control-client.ps1','LICENSE','THIRD-PARTY-NOTICES.md','README.md' -Destination $out
    if(Test-Path -LiteralPath 'notices'){ Copy-Item -LiteralPath 'notices' -Destination $out -Recurse -Force }
    if($IncludeBenchmark){
        cargo build --release --locked --features bench
        if($LASTEXITCODE){throw 'Fixture build failed'}
        Copy-Item -LiteralPath $bin -Destination (Join-Path $out 'Workload.exe')
    }
    Write-Host "Output: $out"
}finally{ Pop-Location }
