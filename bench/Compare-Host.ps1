#Requires -Version 7.0
[CmdletBinding()]
param([string]$OutDir=(Join-Path $PSScriptRoot ("test-"+(Get-Date -Format 'yyyyMMdd-HHmmss'))),
      [ValidateRange(1,8)][int]$Cycles=4,[ValidateRange(1,500)][int]$Queries=40)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$folder=(New-Item -ItemType Directory -Force -Path $OutDir).FullName
$client=(Resolve-Path "$PSScriptRoot/../csharp-agent/control-client.ps1").Path
$agent=(Resolve-Path "$PSScriptRoot/../csharp-agent/agent.ps1").Path
$bins=@{}
foreach($v in 'CSharp','Rust'){
    $bins[$v]=(Resolve-Path "$PSScriptRoot/../$v-agent/DesktopTwin-AI.exe").Path
}
function Measure-DesktopTwinHost([string]$version,[int]$index) {
    $sw=[Diagnostics.Stopwatch]::StartNew()
    $s=& $agent open -Exe $bins[$version] -TimeoutSeconds 25
    $ms=$sw.Elapsed.TotalMilliseconds
    if($null -ne $s.sessionId) {throw 'Existing session. No action taken.'}
    $p=Get-Process -Id $s.processId
    try {
        if ($s.loggedIn -or $s.connected -ne 0) { throw 'Host unexpectedly connected' }
        $p.Refresh()
        $startCPU=$p.TotalProcessorTime.TotalMilliseconds
        Start-Sleep -Milliseconds 650
        $p.Refresh()
        $ws=$p.WorkingSet64
        $pv=$p.PrivateMemorySize64
        $time=$p.TotalProcessorTime.TotalMilliseconds
        $sw.Restart()
        Start-Sleep -Milliseconds 1000
        $idle=$sw.Elapsed.TotalMilliseconds
        $p.Refresh()
        $t0=$p.TotalProcessorTime.TotalMilliseconds
        $durations=[Collections.Generic.List[double]]::new()
        for($i=0; $i -lt $Queries; $i++){
            $sw.Restart()
            $reply=& $client -PipeName $s.pipeName -RequestJson '{"command":"state"}'
            $durations.Add($sw.Elapsed.TotalMilliseconds)
            $value=$reply | ConvertFrom-Json
            if (!$value.ok -or $value.result.processId -ne $p.Id -or $value.result.loggedIn) {throw 'State identity mismatch'}
        }
        $p.Refresh()
        $t1=$p.TotalProcessorTime.TotalMilliseconds
        if($index -gt 0){
            for($j=0;$j -lt $durations.Count;$j++){
                [pscustomobject]@{run=$index;version=$version;query=$j+1;roundTripMs=$durations[$j]} |
                    Export-Csv -Append -LiteralPath "$folder/queries.csv"
            }
            $durations.Sort()
            $row=[pscustomobject][ordered]@{
                run=$index;version=$version;startToAgentMs=[math]::Round($ms,3);startCpuMs=$startCPU
                hostPrivateMiB=[math]::Round($pv/1MB,3);hostWorkingSetMiB=[math]::Round($ws/1MB,3)
                idleOneCorePct=[math]::Round(100*($t0-$time)/$idle,3);queryCount=$Queries
                queryP50Ms=$durations[[math]::Ceiling($Queries*0.5)-1];queryP95Ms=$durations[[math]::Ceiling($Queries*0.95)-1]
                queryCpuMs=$t1-$t0
            }
            $row | Export-Csv -Append -LiteralPath "$folder/host.csv"
            Write-Host ($row | ConvertTo-Json -Compress)
        }
    }finally{
        $null=& $agent exit -PipeName $s.pipeName -TimeoutSeconds 25
    }
}
foreach($v in 'CSharp','Rust') { Measure-DesktopTwinHost $v 0 }
$n=0
for($cycle=0;$cycle -lt $Cycles;$cycle++) {
    $plan=if ($cycle % 2 -eq 0) { 'CSharp','Rust','Rust','CSharp' } else { 'Rust','CSharp','CSharp','Rust' }
    foreach($v in $plan){ $n++; Measure-DesktopTwinHost $v $n }
}
