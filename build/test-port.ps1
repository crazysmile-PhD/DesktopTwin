#Requires -Version 7.0
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:GITHUB_ACTIONS -ne 'true' -or !$IsWindows) { throw 'Use the disposable Windows runner.' }
$out=(New-Item -ItemType Directory -Force -Path artifacts).FullName
$exe=(Resolve-Path ./dist/DesktopTwin.exe).Path
$probe = & $exe --probe | ConvertFrom-Json
if ($LASTEXITCODE -or $null -ne $probe.child -or $probe.connected -ne 0) {throw 'Expected a fresh disconnected desktop.'}
$probe | ConvertTo-Json | Set-Content "$out/probe.json"
$agent = & ./dist/agent.ps1 open
try {
    $state= & ./dist/agent.ps1 state -PipeName $agent.pipeName
    if ($state.processId -ne $agent.processId -or $state.loggedIn) {throw 'Unexpected agent instance'}
} finally {
    $stopped= & ./dist/agent.ps1 exit -PipeName $agent.pipeName
    if ($stopped.status -ne 'exited') {throw 'Agent shutdown failed'}
}
cargo build --locked --release --example window_sample
if ($LASTEXITCODE) {throw 'Window sampler build failed'}
$pipe='DesktopTwin.Control.'+[guid]::NewGuid().ToString('N')
$clock=[Diagnostics.Stopwatch]::StartNew()
$p=Start-Process -FilePath $exe -ArgumentList '--control-pipe',$pipe -PassThru
try{
    do {
        $p.Refresh()
        if($p.HasExited -or $clock.Elapsed.TotalSeconds -gt 25){throw 'No main window'}
        Start-Sleep -Milliseconds 10
    }while($p.MainWindowHandle -eq [IntPtr]::Zero)
    $widths=foreach($request in @('{"command":"state"}','{"command":"resize","width":780,"height":540}','{"command":"resize","width":1024,"height":680}','{"command":"resize","width":780,"height":540}')){
        $reply=& ./dist/control-client.ps1 -PipeName $pipe -RequestJson $request | ConvertFrom-Json
        if (!$reply.ok -or $reply.result.loggedIn -or $reply.result.window.width -le 0) {throw 'Unexpected GUI state'}
        $reply.result.window.width
    }
    if ($widths[1] -ge $widths[2] -or $widths[3] -ne $widths[1]) {throw 'Window failed to restore'}
    $widths | ConvertTo-Json | Set-Content "$out/window-widths.json"
    & ./target/release/examples/window_sample.exe $p.MainWindowHandle.ToInt64() $p.Id "$out/restored.png"
    if($LASTEXITCODE){throw 'Window sampler failed'}
} finally {
    if(!$p.HasExited){$null=$p.CloseMainWindow(); if(!$p.WaitForExit(15000)){ throw 'Application shutdown failed' }}
}
Get-FileHash ./dist/*.exe | Select-Object @{n='file';e={Split-Path -Leaf $_.Path}},Hash | Export-Csv "$out/hashes.csv"
Write-Host 'Portable GUI and automation client passed on a fresh desktop'
$PSNativeCommandUseErrorActionPreference = $false
$scratch = (New-Item -ItemType Directory -Path (Join-Path $env:RUNNER_TEMP ('fps-' + [guid]::NewGuid().ToString('N')))).FullName
$cli = Join-Path $scratch 'FrameRecorder.exe'
Copy-Item -LiteralPath ./dist/DesktopTwin.FrameRecorder.exe -Destination $cli
function Invoke-RecorderTest([string]$Path, [int]$Code, [string[]]$Arguments) {
    $lines = @(& $Path @Arguments)
    if ($LASTEXITCODE -ne $Code -or $lines.Count -ne 1) { throw "Unexpected exit code or output ($LASTEXITCODE) $lines" }
    $reply = $lines[0] | ConvertFrom-Json
    if ($reply.ok -ne ($Code -eq 0)) { throw "Unexpected result $lines" }
    if ($Code -ne 0 -and !$reply.error) { throw 'Failure lacked a reason.' }
    return $reply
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


Write-Host "FrameRecorder passed $($invalidCases.Count) original CLI rejection and report cases"
$liveReply = @(& ./dist/DesktopTwin.LiveFPS.exe)
if ($LASTEXITCODE -ne 1 -or ($liveReply | ConvertFrom-Json).error -notlike '*No active child*') { throw 'Expected an unavailable live meter on an empty runner' }
$live = Join-Path $scratch 'desktoptwin.livefps.exe'
Copy-Item -LiteralPath ./dist/DesktopTwin.LiveFPS.exe -Destination $live
$null = Invoke-RecorderTest $live 1 @()
$null = Invoke-RecorderTest $live 2 @('--seconds','1')
if (@(Get-ChildItem -LiteralPath (Join-Path $scratch 'FPS') -Filter '*.json').Count -ne $logs.Count) {
    throw 'LiveFPS must never write recording reports.'
}
$global:LASTEXITCODE=0
