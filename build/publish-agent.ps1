#Requires -Version 7.0
[CmdletBinding()]
param(
    [string]$OutputDirectory = (Join-Path $PSScriptRoot '../artifacts/publish/agent'),
    [switch]$RecorderOnly,
    [switch]$SelfContained
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$root = Split-Path -Parent $PSScriptRoot
$destination = (New-Item -ItemType Directory -Path $OutputDirectory -Force).FullName

function Copy-PresentMonPackage {
    $version = '2.6.1'
    $release = "https://github.com/GameTechDev/PresentMon/releases/download/v$version"
    $source = "https://raw.githubusercontent.com/GameTechDev/PresentMon/v$version"
    $files = @(
        @{ Name = 'LICENSE.txt'; Base = $source; Sha256 = '4C949341B1893C8C6AD82F7FB4EEDF622CD1FD9C22A9AF8F19B2DAC19D1947B6' }
        @{ Name = 'THIRD_PARTY.txt'; Base = $source; Sha256 = 'E039937F1A2FC2EB8F24A25B4229551A5A8056026D2DA878507E20269EB56267' }
        @{ Name = "PresentMon-$version-x64.exe"; Base = $release; Sha256 = '809C339627136CB618B1C702A330045614D90BED42A9A4C74F0D817D8142845A' }
    )
    $cache = (New-Item -ItemType Directory -Path (Join-Path $root "artifacts/cache/PresentMon/$version") -Force).FullName
    $package = (New-Item -ItemType Directory -Path (Join-Path $destination 'PresentMon') -Force).FullName
    foreach ($file in $files) {
        $cached = Join-Path $cache $file.Name
        if (!(Test-Path -LiteralPath $cached -PathType Leaf) -or
            (Get-FileHash -LiteralPath $cached -Algorithm SHA256).Hash -ne $file.Sha256) {
            $temporary = Join-Path $cache ([guid]::NewGuid().ToString('N') + '.tmp')
            try {
                $url = "$($file.Base)/$($file.Name)"
                Invoke-WebRequest -Uri $url -OutFile $temporary -TimeoutSec 60 -MaximumRetryCount 2 -RetryIntervalSec 2
                if ((Get-FileHash -LiteralPath $temporary -Algorithm SHA256).Hash -ne $file.Sha256) {
                    throw "SHA-256 mismatch for $url"
                }
                Move-Item -LiteralPath $temporary -Destination $cached -Force
            }
            finally {
                if (Test-Path -LiteralPath $temporary) { Remove-Item -LiteralPath $temporary -Force }
            }
        }
        $target = Join-Path $package $file.Name
        Copy-Item -LiteralPath $cached -Destination $target -Force
        if ((Get-FileHash -LiteralPath $target -Algorithm SHA256).Hash -ne $file.Sha256) {
            throw "SHA-256 mismatch for $target"
        }
    }
}

Push-Location -LiteralPath $root
try {
    $fx = Join-Path $env:windir 'Microsoft.NET\Framework64\v4.0.30319'
    $sdk = (Get-Content -LiteralPath global.json -Raw | ConvertFrom-Json).sdk.version
    $dotnet = (Get-Command dotnet.exe).Source
    $compiler = Join-Path (Split-Path $dotnet) "sdk/$sdk/Roslyn/bincore/csc.dll"
    $recorder = Join-Path $destination 'DesktopTwin.FrameRecorder.exe'
    $compile = @(
        $compiler, '/nologo', '/noconfig', '/nostdlib', '/langversion:5', '/target:exe', '/platform:x64',
        '/warnaserror', '/deterministic', '/optimize+', "/r:$fx\mscorlib.dll", "/r:$fx\System.dll",
        "/r:$fx\System.Core.dll", "/r:$fx\System.Web.Extensions.dll", "/r:$fx\System.Management.dll",
        '/win32icon:src/DesktopTwin/Assets/DesktopTwin.ico', "/out:$recorder",
        'src/DesktopTwin/Diagnostics/RdpFrameMeter.cs'
    )
    $compile += Get-ChildItem -LiteralPath 'src/FrameRecorder' -Filter '*.cs' -File | Sort-Object Name | Select-Object -ExpandProperty FullName
    & $dotnet @compile
    if ($LASTEXITCODE -ne 0) { throw 'Frame recorder compilation failed.' }
    Copy-PresentMonPackage
    if (!$RecorderOnly) {
        $publish = Join-Path $root 'artifacts/agent-host'
        $arguments = @(
            'publish','src/DesktopTwin/DesktopTwin.csproj','-c','Release','-r','win-x64','-warnaserror',
            "-p:SelfContained=$($SelfContained.IsPresent)",'-p:AgentBuild=true','-p:PublishSingleFile=true',
            '-p:IncludeNativeLibrariesForSelfExtract=true','-p:RestoreLockedMode=true','-p:DebugType=none','-o',$publish
        )
        & $dotnet @arguments
        if ($LASTEXITCODE -ne 0) { throw 'Agent host publish failed.' }
        Copy-Item -LiteralPath (Join-Path $publish 'DesktopTwin.exe') -Destination (Join-Path $destination 'DesktopTwin-AI.exe')
        Copy-Item -LiteralPath 'build/agent.ps1','build/control-client.ps1' -Destination $destination
        Copy-Item -LiteralPath 'docs/agent.md' -Destination (Join-Path $destination 'README.md')
    }
    Copy-Item -LiteralPath 'LICENSE','THIRD-PARTY-NOTICES.md' -Destination $destination
}
finally { Pop-Location }
