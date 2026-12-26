#Requires -Version 7.0
[CmdletBinding()]
param([Parameter(Mandatory)][string]$CSharp,[Parameter(Mandatory)][string]$Rust,
      [Parameter(Mandatory)][string]$Client,[Parameter(Mandatory)][string]$Sample,
      [Parameter(Mandatory)][string]$OutDir)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if($env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:GITHUB_ACTIONS -ne 'true' -or !$IsWindows){throw 'Use the disposable Windows runner.'}
$out=(New-Item -ItemType Directory -Path $OutDir -Force).FullName
$bins=@{Rust=(Resolve-Path -LiteralPath $Rust).Path;CSharp=(Resolve-Path -LiteralPath $CSharp).Path}
foreach($item in $bins.GetEnumerator()) {
    [pscustomobject]@{version=$item.Key;bytes=(Get-Item -LiteralPath $item.Value).Length;sha256=(Get-FileHash -LiteralPath $item.Value).Hash} | Export-Csv -Append "$out/binaries.csv"
}
$probe=& $Rust --probe | ConvertFrom-Json
if($LASTEXITCODE -ne 0 -or $null -ne $probe.child) {throw 'Expected a fresh desktop'}
function Invoke-WindowRound([string]$version,[int]$index) {
    $pipe='DesktopTwin.Control.'+[guid]::NewGuid().ToString('N')
    $clock=[Diagnostics.Stopwatch]::StartNew()
    $p=Start-Process -FilePath $bins[$version] -ArgumentList '--control-pipe',$pipe -PassThru
    try{
        $ready=$false
        do {
            $p.Refresh()
            if($p.HasExited){throw "$version exited unexpectedly ($($p.ExitCode))."}
            if($p.MainWindowHandle -ne [IntPtr]::Zero){
                try {
                    $response=& $Client -PipeName $pipe -RequestJson '{"command":"state"}' -TimeoutMilliseconds 1000 | ConvertFrom-Json
                    $ready=$response.ok -and $response.result.window.width -gt 0 -and $response.result.window.height -gt 0 -and !$response.result.loggedIn
                }catch [OperationCanceledException]{}
            }
            if(!$ready){Start-Sleep -Milliseconds 8}
        }while(!$ready -and $clock.Elapsed.TotalSeconds -lt 25)
        if(!$ready){throw "$version did not report a visible window."}
        $elapsed=$clock.Elapsed.TotalMilliseconds
        $p.Refresh()
        $cpu=$p.TotalProcessorTime.TotalMilliseconds
        Start-Sleep -Milliseconds 1000
        $p.Refresh()
        $ws=$p.WorkingSet64
        $private=$p.PrivateMemorySize64
        if($index -eq 0){
            & $Sample $p.MainWindowHandle.ToInt64() $p.Id "$out/$version.png"
            if($LASTEXITCODE -ne 0){Write-Warning 'PrintWindow not supported on this image.'; $global:LASTEXITCODE=0}
        }
        $requests=@('{"command":"resize","width":780,"height":540}','{"command":"resize","width":1024,"height":680}')
        $clock.Restart()
        $p.Refresh()
        $begin=$p.TotalProcessorTime.TotalMilliseconds
        $seen=[Collections.Generic.HashSet[int]]::new()
        for($i=0;$i -lt 20;$i++){
            $r=& $Client -PipeName $pipe -RequestJson $requests[$i%2] | ConvertFrom-Json
            if(!$r.ok -or $r.result.loggedIn -or $r.result.window.width -le 0){throw "Resize rejected by $version"}
            $null=$seen.Add($r.result.window.width)
        }
        if($seen.Count -lt 2){throw 'Window did not change width.'}
        $resize=$clock.Elapsed.TotalMilliseconds
        Start-Sleep -Milliseconds 200
        $p.Refresh()
        $used=$p.TotalProcessorTime.TotalMilliseconds-$begin
        if($index -gt 0){
            $row=[pscustomobject]@{run=$index;version=$version;visibleAndReadyMs=[math]::Round($elapsed,3);startupCpuMs=$cpu;
              hostPrivateMiB=[math]::Round($private/1MB,3);hostWorkingSetMiB=[math]::Round($ws/1MB,3)
              width=$response.result.window.width;height=$response.result.window.height
              resizeCount=20;resizeTotalMs=[math]::Round($resize,3);resizeCpuMs=$used}
            $row|Export-Csv -Append "$out/window.csv"
            Write-Host ($row|ConvertTo-Json -Compress)
        }
    } finally {
        if(!$p.HasExited){
            if(!$p.CloseMainWindow() -or !$p.WaitForExit(16500)){throw 'Window did not close cleanly.'}
        }
        $p.Dispose()
    }
}
foreach($v in 'CSharp','Rust'){Invoke-WindowRound $v 0}
$n=0
foreach($v in (@('CSharp','Rust','Rust','CSharp','Rust','CSharp','CSharp','Rust')*2)){$n++;Invoke-WindowRound $v $n}
