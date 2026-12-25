#Requires -Version 7.0
param([string]$Recorder)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$PSNativeCommandUseErrorActionPreference = $false
$repo = Split-Path -Parent $PSScriptRoot
$artifacts = (New-Item -ItemType Directory -Path (Join-Path $repo 'artifacts') -Force).FullName
$scratch = (New-Item -ItemType Directory -Path (Join-Path $artifacts ('meter-' + [guid]::NewGuid().ToString('N')))).FullName
$csc = Join-Path $env:SystemRoot 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
$sources = @((Join-Path $repo 'src\DesktopTwin\Diagnostics\RdpFrameMeter.cs'))
$sources += Get-ChildItem -LiteralPath (Join-Path $repo 'src/FrameRecorder') -Filter '*.cs' -File | Sort-Object Name | Select-Object -ExpandProperty FullName
$flags = @('/nologo','/langversion:5','/warnaserror+','/platform:x64','/target:exe','/r:System.Web.Extensions.dll','/r:System.Management.dll')

function Invoke-RecorderTest([string]$Path, [int]$Code, [string[]]$Arguments) {
    $lines = @(& $Path @Arguments)
    if ($LASTEXITCODE -ne $Code -or $lines.Count -ne 1) { throw "Unexpected exit code or output ($LASTEXITCODE) $lines" }
    $reply = $lines[0] | ConvertFrom-Json
    if ($reply.ok -ne ($Code -eq 0)) { throw "Unexpected result $lines" }
    if ($Code -ne 0 -and !$reply.error) { throw 'Failure lacked a reason.' }
    return $reply
}

function Assert-GameUnavailable($Result, [string]$Status) {
    $rows = @(Import-Csv -LiteralPath $Result.csv)
    $saved = Get-Content -LiteralPath ([IO.Path]::ChangeExtension($Result.csv, '.json')) -Raw | ConvertFrom-Json
    if ($Result.gameStatus -cne $Status -or $null -ne $Result.gameFps -or
        $saved.ok -or $saved.gameStatus -cne $Status -or $null -ne $saved.gameFps -or !$saved.error -or
        $Result.sampleCount -ne 2 -or $Result.inputFps -ne 45.5 -or $Result.outputFps -ne 40 -or $rows.Count -ne 2) {
        throw "Missing game data must retain both RDP samples and report $Status."
    }
    foreach ($row in $rows) {
        if ($row.inputFps -ne '45.5' -or $row.outputFps -ne '40' -or $row.gameFps -ne '' -or $row.gameStatus -cne $Status) {
            throw 'Unavailable game FPS must be blank in the CSV, with valid RDP counters.'
        }
    }
}

try {
    $cli = Join-Path $scratch 'FrameRecorder.exe'
    if ($Recorder) {
        Copy-Item -LiteralPath $Recorder -Destination $cli
    } else {
        & $csc @flags "/out:$cli" @sources
        if ($LASTEXITCODE) { throw 'Failed to compile the recorder.' }
    }
    $invalidCases = @(
        @('--seconds','0'), @('--seconds','3601'), @('--seconds','0.5'), @('--seconds','1','--seconds','2'),
        @('--process','C:\test.exe'), @('--process','*'), @('--process','.exe'), @('--out','--seconds'),
        @('--command','connect'), @('--out'),
        @('--game'), @('--game','C:\test.exe'), @('--game','*.exe'), @('--game','.exe'),
        @('--game','a.exe','--game','b.exe'), @('--game-pid'), @('--game-pid','0'), @('--game-pid','-1'),
        @('--game-pid','3.5'), @('--game-pid','2147483648'), @('--game-pid','42','--game-pid','42'),
        @('--game','a.exe','--game-pid','42'), @('--process','a','--game','b.exe'),
        @('--game-pid','42','--process','a'), @('--list','--seconds','2'), @('--list','--list')
    )
    foreach ($invalid in $invalidCases) {
        $null = Invoke-RecorderTest $cli 2 $invalid
    }
    $logs = @(Get-ChildItem -LiteralPath (Join-Path $scratch 'FPS') -Filter '*.json')
    if ($logs.Count -ne $invalidCases.Count) { throw 'Argument failures must write distinct logs next to the executable.' }

    $probeDir = (New-Item -ItemType Directory -Path (Join-Path $scratch 'fixture')).FullName
    $probeSource = Join-Path $probeDir 'Probe.cs'
    $probe = Join-Path $probeDir 'Probe.exe'
    @'
using System;
using System.Diagnostics;
using System.Globalization;
using System.Linq;
using System.Threading;
using DesktopTwin.FrameRecorder;
using Reading = DesktopTwin.Diagnostics.RdpFrameMeter.Reading;
using Snapshot = DesktopTwin.FrameRecorder.GameIdentity.Snapshot;
class Probe
{
    static int CheckIdentity()
    {
        const string created = "20260101120000.123456+000";
        var original = new Snapshot(30, 42, "GAME.ExE", created);
        Snapshot current = original;
        int reads = 0, checks = 0;
        bool exists = true;
        Func<GameIdentity> create = () => new GameIdentity(30, 42, "Game",
            pid => { reads++; return pid == 42 ? current : null; },
            (sid, name, pid) => { checks++; return exists && sid == 30 && pid == 42 && string.Equals(name, "Game", StringComparison.OrdinalIgnoreCase); });

        var identity = create();
        if (identity.Begin() != null || reads != 1) return 1;
        for (int i = 0; i < 60; i++) if (identity.Check() != null) return 2;
        if (reads != 1 || checks < 60) return 3;
        current = new Snapshot(30, 42, "Game.exe", created);
        if (identity.Finish() != null || reads != 2) return 4;

        foreach (string date in new[] { null, "", "invalid", "20260230120000.123456+000", "20260101120000.******+000" })
        {
            current = new Snapshot(30, 42, "Game.exe", date);
            if (create().Begin() != "inaccessible") return 5;
        }
        current = null;
        if (create().Begin() != "inaccessible") return 6;
        foreach (var replacement in new Snapshot[] {
            new Snapshot(31, 42, "Game.exe", created), new Snapshot(30, 43, "Game.exe", created),
            new Snapshot(30, 42, "Other.exe", created), new Snapshot(30, 42, "Game.exe", "20260101120000.123457+000"), null })
        {
            current = original;
            identity = create();
            if (identity.Begin() != null) return 7;
            current = replacement;
            if (identity.Finish() != (replacement == null ? "inaccessible" : "identityChanged")) return 8;
        }
        current = original;
        identity = create();
        if (identity.Begin() != null) return 9;
        exists = false;
        return identity.Check() == "identityChanged" ? 0 : 10;
    }

    static int CheckFrames()
    {
        var frames = new GameFrames(42);
        frames.Accept("Application,ProcessID,SwapChainAddress,PresentRuntime,FrameType,TimeInQPC,MsBetweenPresents");
        frames.Accept("Game,DX.exe,42,0xA,DXGI,Application,5000000070,16.4");
        frames.Accept("Game.exe,42,0xA,DXGI,Application,5000000000,16.4");
        frames.Accept("Game.exe,42,0xA,DXGI,Application,4999999999,16.4");
        frames.Accept("Game.exe,42,0xA,DXGI,Application,5000000100,16.4");
        frames.Accept("Game.exe,42,0xB,DXGI,Application,5000000030,16.4");
        frames.Accept("Game.exe,43,0xA,DXGI,Application,5000000040,16.4");
        frames.Accept("Game.exe,42,0xA,DXGI,Intel XeSS-FG,5000000041,16.4");
        frames.Accept("Game.exe,42,0xA,DXGI,AMD AFMF,5000000042,16.4");
        frames.Accept("Game.exe,42,0xA,DXGI,Unknown,5000000043,16.4");
        frames.AddInterval(5000000000L, 5000000100L);
        frames.AddInterval(5000000100L, 5000000200L);
        frames.AddInterval(5000000200L, 5000000300L);
        if (frames.Count(0) != 2 || frames.Count(1) != 1 || frames.Count(2) != 0) return 1;

        frames.Accept("Game.exe,42,0xB,DXGI,Application,5000000199,16.4");
        frames.Accept("Game.exe,42,0xB,DXGI,Application,5000000105,16.4");
        frames.Accept("Game.exe,42,0xA,DXGI,Application,5000000070,16.4");
        frames.Accept("Game.exe,42,0xA,DXGI,Application,5000000099,16.4");
        frames.Accept("Game.exe,42,0xB,DXGI,Application,5000000105,16.4");
        frames.Accept("Game.exe,42,0xB,DXGI,Application,5000000300,16.4");
        if (frames.Count(0) != 3 || frames.Count(1) != 2 || frames.Count(2) != 0 || frames.Failure != null) return 2;

        var malformed = new GameFrames(42);
        malformed.Accept("Application,ProcessID,SwapChainAddress,FrameType,CPUStartQPC");
        if (malformed.Failure != "invalidTrace") return 3;
        var reordered = new GameFrames(42);
        reordered.Accept("Application,TimeInQPC,FrameType,SwapChainAddress,ProcessID");
        reordered.AddInterval(100, 200);
        reordered.Accept("Game.exe,150,Application,0xFF,42");
        if (reordered.Count(0) != 1) return 4;
        reordered.Accept("<unknown>,160,Application,0xFF,43");
        if (reordered.Count(0) != 1) return 5;
        reordered.Accept("<unknown>,170,Application,0xFF,42");
        if (reordered.Count(0) != 2) return 6;
        reordered.Accept("Game.exe,NA,Application,0xFF,42");
        if (reordered.Failure != "invalidTrace") return 7;

        var delayed = new GameFrames(42);
        delayed.Accept("Application,ProcessID,SwapChainAddress,FrameType,TimeInQPC");
        for (int i = 0; i < 60; ++i) delayed.AddInterval(i * 100, (i + 1) * 100);
        delayed.Accept("<unknown>,42,0xA,Application,25");
        delayed.Accept("<unknown>,42,0xA,Application,25");
        delayed.Accept("<unknown>,42,0xA,Application,5999");
        if (delayed.Failure != null || delayed.Count(0) != 1 || delayed.Count(59) != 1) return 8;

        // Long captures retain finalized counts. Once deduplication data has
        // been evicted a late event must not silently double count a frame.
        var full = new GameFrames(42);
        full.Accept("Application,ProcessID,SwapChainAddress,FrameType,TimeInQPC");
        for (int i = 0; i < 257; i++)
        {
            full.AddInterval(1 + i * 256, 257 + i * 256);
            for (int j = 1; j <= 256; j++)
                full.Accept("Game.exe,42,0xA,Application," + (i * 256 + j).ToString(CultureInfo.InvariantCulture));
        }
        if (full.Failure != null || full.Count(0) != 256 || full.Count(256) != 256) return 9;
        full.Accept("Game.exe,42,0xA,Application,1");
        if (full.Failure != "traceDelayed") return 10;
        return 0;
    }

    static int Main(string[] args)
    {
        Thread.CurrentThread.CurrentCulture = CultureInfo.GetCultureInfo("fr-FR");
        if (args[0] == "frames") return CheckFrames();
        if (args[0] == "identity") return CheckIdentity();
        int check = 0;
        string[] options = args.Skip(1).ToArray();
        uint session = 30;
        if (args[0] == "list") session = int.MaxValue;
        if (args[0] == "self")
        {
            using (var process = Process.GetCurrentProcess())
            {
                session = (uint)process.SessionId;
                options = options.Concat(new[] { "--game-pid", process.Id.ToString(CultureInfo.InvariantCulture) }).ToArray();
            }
        }
        return Program.Run(options, delegate {
            if (args[0] == "missing") throw new InvalidOperationException("no session");
            return args[0] == "changed" && ++check > 2 ? 31u : session;
        }, delegate(int seconds, Action<Reading> emit, CancellationToken token) {
            if (args[0] == "list") throw new InvalidOperationException("listing must not sample counters");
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

    & $probe frames
    if ($LASTEXITCODE) { throw "PresentMon frame attribution failed in phase $LASTEXITCODE." }
    & $probe identity
    if ($LASTEXITCODE) { throw "Game identity fallback failed in phase $LASTEXITCODE." }
    $list = Invoke-RecorderTest $probe 0 @('list','--list')
    if ($list.sessionId -ne [int]::MaxValue -or $list.processes.Count -ne 0 -or
        (Get-ChildItem -LiteralPath $probeDir -Force | Where-Object Name -NotIn 'Probe.cs','Probe.exe')) {
        throw 'Listing an empty synthetic session must return only stdout and leave no files or directories.'
    }
    $missingGame = 'DesktopTwin-Missing-' + [guid]::NewGuid().ToString('N') + '.exe'
    $noMatch = Invoke-RecorderTest $probe 1 @('game','--game',$missingGame,'--seconds','2')
    Assert-GameUnavailable $noMatch 'notFound'
    if (Test-Path -LiteralPath (Join-Path $probeDir 'PresentMon')) { throw 'The synthetic fixture must not contain PresentMon.' }
    $noMeter = Invoke-RecorderTest $probe 1 @('self','--seconds','2')
    Assert-GameUnavailable $noMeter 'presentMonMissing'
    $sidecar = (New-Item -ItemType Directory -Path (Join-Path $probeDir 'PresentMon')).FullName
    Set-Content -LiteralPath (Join-Path $sidecar 'PresentMon-2.6.1-x64.exe') -Value 'invalid package' -Encoding ascii
    $wrongDigest = Invoke-RecorderTest $probe 1 @('self','--seconds','2')
    Assert-GameUnavailable $wrongDigest 'presentMonMismatch'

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
