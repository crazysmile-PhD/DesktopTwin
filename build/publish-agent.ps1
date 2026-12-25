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
        "/r:$fx\System.Core.dll", "/r:$fx\System.Web.Extensions.dll",
        '/win32icon:src/DesktopTwin/Assets/DesktopTwin.ico', "/out:$recorder",
        'src/FrameRecorder/Program.cs', 'src/DesktopTwin/Diagnostics/RdpFrameMeter.cs'
    )
    & $dotnet @compile
    if ($LASTEXITCODE -ne 0) { throw 'Frame recorder compilation failed.' }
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
