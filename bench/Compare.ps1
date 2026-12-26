#Requires -Version 7.0
[CmdletBinding()]
param([Parameter(Mandatory)][switch]$AllowFreshSessionLogoff, [ValidateRange(6,60)][int]$Seconds=15,
      [ValidateRange(1,3)][int]$Cycles=2, [string]$OutDir=(Join-Path $PSScriptRoot ("test-"+(Get-Date -Format "yyyyMMdd-HHmmss"))))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if (!$AllowFreshSessionLogoff) {throw "This benchmark creates and logs off new child desktops. Explicit opt-in required."}
$probe=(Resolve-Path "$PSScriptRoot/../rust-agent/DesktopTwin-AI.exe").Path
$stimulus=(Resolve-Path "$PSScriptRoot/Workload.exe").Path
$recorder=(Resolve-Path "$PSScriptRoot/../csharp-agent/DesktopTwin.FrameRecorder.exe").Path
$agent=(Resolve-Path "$PSScriptRoot/../csharp-agent/agent.ps1").Path
$exe=@{CSharp=(Resolve-Path "$PSScriptRoot/../csharp-agent/DesktopTwin-AI.exe").Path;Rust=$probe}
$OutDir=(New-Item -ItemType Directory -Path $OutDir).FullName
$programs=$exe.Clone(); $programs.Workload=$stimulus; $programs.Recorder=$recorder
$programs.Keys | ForEach-Object {[pscustomobject]@{Name=$_;Sha256=(Get-FileHash -LiteralPath $programs[$_]).Hash;Bytes=(Get-Item -LiteralPath $programs[$_]).Length}} | Export-Csv "$OutDir/binaries.csv"
function Read-ChildId{
    $v = & $probe --probe | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0 -or !$v.enabled -or $v.connected -ne 0) {throw 'Child sessions must already be enabled.'}
    return $v.child
}
function Wait-Clean {
    $deadline=[Diagnostics.Stopwatch]::StartNew()
    do {
        if ($null -eq (Read-ChildId)) {return}
        Start-Sleep -Milliseconds 600
    } while($deadline.Elapsed.TotalSeconds -lt 50)
    throw 'A child desktop is still present. Stopping.'
}
if($null -ne (Read-ChildId)){throw 'Child desktop already in use. No changes.'}
$clock=[Diagnostics.Stopwatch]
$plan=@()
for($i=0;$i -lt $Cycles;$i++){
    if($i%2 -eq 0){$plan+=@('CSharp','Rust','Rust','CSharp')}else{$plan+=@('Rust','CSharp','CSharp','Rust')}
}
foreach($v in 'CSharp','Rust'){
    $r=& $agent open -Exe $exe[$v] -TimeoutSeconds 20
    if($null -ne $r.sessionId){throw 'Unexpected active session.'}
    $null=& $agent exit -PipeName $r.pipeName -TimeoutSeconds 15
}
$index=0
foreach($v in $plan){
    $index++
    Wait-Clean
    $sid=$null
    $active=$null
    $opened=$null
    $line=$null
    $tag=('{0:d2}-{1}' -f $index,$v)
    $run=(New-Item -ItemType Directory -Path (Join-Path $OutDir $tag)).FullName
    Write-Host "Starting $tag at $(Get-Date -Format HH:mm:ss)"
    $time=$clock::StartNew()
    $opened=& $agent open -Exe $exe[$v] -TimeoutSeconds 30
    $start=$time.Elapsed.TotalMilliseconds
    $sessionArgs=@{PipeName=$opened.pipeName}
    if ($null -ne $opened.sessionId) {throw 'An existing session appeared before connection. No logoff.'}
    try {
        $hostproc=Get-Process -Id $opened.processId
        $time.Restart()
        $active=& $agent connect @sessionArgs -EnableChildSessions -TimeoutSeconds 65
        $login=$time.Elapsed.TotalMilliseconds
        $sid=$active.sessionId
        if (!$sid -or !$active.loggedIn -or $active.processId -ne $opened.processId) {throw 'Wrong session.'}
        Start-Sleep -Seconds 7
        $token="dt_"+[guid]::NewGuid().ToString("N")
        $path=Join-Path $PSScriptRoot "$token.csv"
        $launch=& $stimulus --bench-start $sid $token ($Seconds+20) | Out-String
        if($LASTEXITCODE -ne 0 -or $launch -notmatch 'PID (\d+)'){throw "Unable to start fixture. $launch"}
        $p=Get-Process -Id ([int]$Matches[1])
        if($p.SessionId -ne $sid){throw 'Wrong fixture session.'}
        Start-Sleep -Seconds 5
        if(!(Test-Path -LiteralPath $path) -or $p.HasExited){throw 'Fixture not running.'}
        $hostproc.Refresh()
        $before=$hostproc.TotalProcessorTime.TotalMilliseconds
        $time.Restart()
        $begin=$clock::GetTimestamp()
        $sample=& $recorder --seconds $Seconds --out $run | ConvertFrom-Json
        $finish=$clock::GetTimestamp()
        $duration=$time.Elapsed.TotalMilliseconds
        $hostproc.Refresh()
        $used=$hostproc.TotalProcessorTime.TotalMilliseconds-$before
        if(!$sample.ok -or $sample.sessionId -ne $sid -or $sample.sampleCount -ne $Seconds -or $p.HasExited){throw 'Missing or mismatched measurement.'}
        $capture = @(Import-Csv -LiteralPath $path)
        $capture | Export-Csv "$run/source.csv"
        $rows = @($capture | Where-Object { [long]$_.qpc -gt $begin+$clock::Frequency -and [long]$_.qpc -le $finish })
        $items = @(Import-Csv -LiteralPath $sample.csv)
        $items | Export-Csv "$run/remote.csv"
        if ($rows.Count -lt $Seconds-3 -or ($rows|Where-Object occluded -ne 0)){throw 'Invalid presentation rate.'}
        $report=[ordered]@{
          run=$index;version=$v; sessionId=$sid; startToAgentMs=[math]::Round($start,2);connectToReadyMs=[math]::Round($login,2)
          width=$rows[0].width;height=$rows[0].height;driver=$rows[0].driver;sourceFps=[math]::Round(($rows|Measure-Object -Property rate -Average).Average,3)
          inputFps=$sample.inputFps;outputFps=$sample.outputFps;encodeMs=$sample.encodeMs;clientSkipped=$sample.clientSkippedPerSecond
          serverSkipped=$sample.serverSkippedPerSecond;networkSkipped=$sample.networkSkippedPerSecond
          minOutputFps=($items|Measure-Object -Property outputFps -Minimum).Minimum
          maxOutputFps=($items|Measure-Object -Property outputFps -Maximum).Maximum
          hostPrivateMiB=[math]::Round($hostproc.PrivateMemorySize64/1MB,2);hostWorkingSetMiB=[math]::Round($hostproc.WorkingSet64/1MB,2)
          hostCpuMs=$used;sampleWallMs=[math]::Round($duration,4);hostOneCorePct=[math]::Round($used*100/$duration,3);sampleSeconds=$sample.elapsedSeconds
          qpcBegin=$begin;qpcEnd=$finish;qpcHz=$clock::Frequency
        }
        $line=[pscustomobject]$report
    }finally{
        $last=& $agent state @sessionArgs
        if (!$last.sessionId -and !$sid) {
            $null=& $agent exit @sessionArgs -TimeoutSeconds 15
        }elseif($sid -and $last.loggedIn -and $last.sessionId -eq $sid -and $last.processId -eq $opened.processId -and $last.exitToken -eq $active.exitToken) {
            $null=& $agent exit @sessionArgs -Logoff -ExitToken $active.exitToken -TimeoutSeconds 20
        }else{throw 'Session identity changed. Will not log off.'}
    }
    $line | Export-Csv -Append -Path "$OutDir/results.csv"
    Write-Host ($line|ConvertTo-Json -Compress)
    Wait-Clean
    Start-Sleep -Seconds 5
}
Write-Host "Finished $OutDir"


