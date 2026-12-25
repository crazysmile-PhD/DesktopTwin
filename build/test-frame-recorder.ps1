#Requires -Version 7.0
param([string]$Recorder)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$PSNativeCommandUseErrorActionPreference = $false
$repo = Split-Path -Parent $PSScriptRoot
$artifacts = (New-Item -ItemType Directory -Path (Join-Path $repo 'artifacts') -Force).FullName
$scratch = (New-Item -ItemType Directory -Path (Join-Path $artifacts ('meter-' + [guid]::NewGuid().ToString('N')))).FullName
$csc = Join-Path $env:SystemRoot 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
$sources = @((Join-Path $repo 'src\FrameRecorder\Program.cs'), (Join-Path $repo 'src\DesktopTwin\Diagnostics\RdpFrameMeter.cs'))
$flags = @('/nologo','/langversion:5','/warnaserror+','/platform:x64','/target:exe','/r:System.Web.Extensions.dll')

function Invoke-RecorderTest([string]$Path, [int]$Code, [string[]]$Arguments) {
    $lines = @(& $Path @Arguments)
    if ($LASTEXITCODE -ne $Code -or $lines.Count -ne 1) { throw "Unexpected exit code or output ($LASTEXITCODE) $lines" }
    $reply = $lines[0] | ConvertFrom-Json
    if ($reply.ok -ne ($Code -eq 0)) { throw "Unexpected result $lines" }
    if ($Code -ne 0 -and !$reply.error) { throw 'Failure lacked a reason.' }
    return $reply
}

try {
    $cli = Join-Path $scratch 'FrameRecorder.exe'
    if ($Recorder) {
        Copy-Item -LiteralPath $Recorder -Destination $cli
    } else {
        & $csc @flags "/out:$cli" @sources
        if ($LASTEXITCODE) { throw 'Failed to compile the recorder.' }
    }
    foreach ($invalid in @(
        @('--seconds','0'), @('--seconds','3601'), @('--seconds','0.5'), @('--seconds','1','--seconds','2'),
        @('--process','C:\test.exe'), @('--process','*'), @('--process','.exe'), @('--out','--seconds'),
        @('--command','connect'), @('--out')
    )) {
        $null = Invoke-RecorderTest $cli 2 $invalid
    }
    $logs = @(Get-ChildItem -LiteralPath (Join-Path $scratch 'FPS') -Filter '*.json')
    if ($logs.Count -ne 10) { throw 'Argument failures must write distinct logs next to the executable.' }

    $probeSource = Join-Path $scratch 'Probe.cs'
    $probe = Join-Path $scratch 'Probe.exe'
    @'
using System;
using System.Globalization;
using System.Linq;
using System.Threading;
using DesktopTwin.FrameRecorder;
using Reading = DesktopTwin.Diagnostics.RdpFrameMeter.Reading;
class Probe
{
    static int Main(string[] args)
    {
        Thread.CurrentThread.CurrentCulture = CultureInfo.GetCultureInfo("fr-FR");
        int check = 0;
        return Program.Run(args.Skip(1).ToArray(), delegate {
            if (args[0] == "missing") throw new InvalidOperationException("no session");
            return args[0] == "changed" && ++check > 2 ? 31u : 30u;
        }, delegate(int seconds, Action<Reading> emit, CancellationToken token) {
            if (args[0] == "ambiguous") throw new InvalidOperationException("multiple counters");
            double[] counters = { 45.5, 40, 1.5, 0, 1, 2 };
            for (int i = 0; i < seconds; i++) emit(new Reading(counters, 1, 1));
            return new Reading(counters.Select(value => value * seconds).ToArray(), seconds, seconds);
        }, delegate(string name, uint id) {
            if (id != 30 || name != "Game") throw new InvalidOperationException("wrong target");
            return args[0] == "absent" ? ",," : ",9|40,8192|16384";
        });
    }
}
'@ | Set-Content -LiteralPath $probeSource -Encoding utf8
    & $csc @flags "/out:$probe" /main:Probe @sources $probeSource
    if ($LASTEXITCODE) { throw 'Failed to compile the synthetic sampler.' }

    $default = Invoke-RecorderTest $probe 0 @('default')
    if ($default.sampleCount -ne 60 -or @(Import-Csv -LiteralPath $default.csv).Count -ne 60) { throw 'Incorrect default duration.' }
    $folder = Join-Path $scratch 'recordings with spaces'
    $options = @('--seconds','2','--out',$folder,'--process','Game.EXE')
    $success = Invoke-RecorderTest $probe 0 (@('ok') + $options)
    $rows = @(Import-Csv -LiteralPath $success.csv)
    $log = Get-Content -LiteralPath ([IO.Path]::ChangeExtension($success.csv, '.json')) -Raw | ConvertFrom-Json
    if ($log.csv -ne $success.csv -or (Split-Path -Parent $success.csv) -ne $folder -or $log.sampleCount -ne 2 -or
        $rows.Count -ne 2 -or $rows[0].utc -notmatch 'Z$' -or $rows[0].sessionId -ne '30' -or $rows[0].inputFps -ne '45.5' -or
        $log.inputFps -ne 45.5 -or $rows[0].outputFps -ne '40' -or $rows[0].encodeMs -ne '1.5' -or
        $rows[0].serverSkippedPerSecond -ne '0' -or $rows[0].clientSkippedPerSecond -ne '1' -or
        $rows[0].networkSkippedPerSecond -ne '2' -or $rows[0].processId -ne '9|40' -or
        $rows[0].workingSetBytes -ne '8192|16384') { throw 'Unexpected summary or CSV values.' }
    $absent = Invoke-RecorderTest $probe 0 (@('absent') + $options)
    $row = @(Import-Csv -LiteralPath $absent.csv)[0]
    if ($row.processId -or $row.workingSetBytes) { throw 'An absent process must have blank fields.' }
    $missing = Invoke-RecorderTest $probe 1 @('missing','--seconds','3600')
    if ($missing.csv -or $missing.sessionId -or $missing.error -ne 'no session') { throw 'Missing session was misreported.' }
    $ambiguous = Invoke-RecorderTest $probe 1 @('ambiguous')
    if ($ambiguous.sampleCount -ne 0 -or $ambiguous.error -ne 'multiple counters') { throw 'Ambiguous counters were accepted.' }
    $changed = Invoke-RecorderTest $probe 1 @('changed')
    if ($changed.sampleCount -ne 1 -or @(Import-Csv -LiteralPath $changed.csv).Count -ne 1) { throw 'Mixed-session sample was retained.' }
    'Frame recorder CLI and synthetic sampling tests passed. No real desktop or counter was accessed.'
}
finally {
    $target = (Resolve-Path -LiteralPath $scratch).Path
    if ((Split-Path -Parent $target) -eq $artifacts -and (Split-Path -Leaf $target) -cmatch '^meter-[a-f0-9]{32}$') {
        Remove-Item -LiteralPath $target -Recurse -Force
    }
}
exit 0
