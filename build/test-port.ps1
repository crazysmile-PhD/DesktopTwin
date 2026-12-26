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
