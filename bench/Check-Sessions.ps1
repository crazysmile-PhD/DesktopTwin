#Requires -Version 7.0
[CmdletBinding()]
param([Parameter(Mandatory)][string]$OutDir)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if($env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:GITHUB_ACTIONS -ne 'true' -or !$IsWindows){throw 'Use an ephemeral GitHub-hosted runner.'}
$client=(Resolve-Path "$PSScriptRoot/../csharp-agent/agent.ps1").Path
$probe=(Resolve-Path "$PSScriptRoot/../rust-agent/DesktopTwin-AI.exe").Path
function Read-Machine {
  $v=& $probe --probe | ConvertFrom-Json
  if($LASTEXITCODE -or $null -eq $v){throw 'Child session state unavailable.'}
  $v
}
function Test-Login([string]$variant) {
  if($null -ne (Read-Machine).child) {throw 'Unexpected child desktop.'}
  $exe=(Resolve-Path "$PSScriptRoot/../$variant-agent/DesktopTwin-AI.exe").Path
  $s=& $client open -Exe $exe -TimeoutSeconds 25
  if($null -ne $s.sessionId) {throw 'Session changed before request'}
  $current=$null
  $reason=''
  $ok=$false
  $elapsed=[Diagnostics.Stopwatch]::StartNew()
  try {
      $current=& $client connect -EnableChildSessions -PipeName $s.pipeName -TimeoutSeconds 65
      $ok=$current.loggedIn -and $current.processId -eq $s.processId -and $current.sessionId -eq (Read-Machine).child -and $current.sessionId -gt 0
  }catch{
      $reason=(($_.Exception.Message -split '\[pipeName=')[0] -replace '\s+',' ').Trim()
  }finally{
      $elapsed.Stop()
      $last=& $client state -PipeName $s.pipeName
      if($last.processId -ne $s.processId){throw 'Unexpected process'}
      if($null -eq $last.sessionId){
          $null=& $client exit -PipeName $s.pipeName -TimeoutSeconds 25
      }elseif($ok -and $last.sessionId -eq $current.sessionId -and $last.exitToken -eq $current.exitToken){
          $null=& $client exit -PipeName $s.pipeName -Logoff -ExitToken $current.exitToken -TimeoutSeconds 25
      }else{throw 'Unexpected session. No logoff.'}
      $timer=[Diagnostics.Stopwatch]::StartNew()
      while ($null -ne (Read-Machine).child) {
          if($timer.Elapsed.TotalSeconds -gt 45){throw 'Child cleanup pending.'}
          Start-Sleep -Milliseconds 500
      }
  }
  $row=[pscustomobject]@{version=$variant;loggedIn=$ok;connectMs=[Math]::Round($elapsed.Elapsed.TotalMilliseconds,2);reason=$reason}
  $row|Export-Csv -Append -LiteralPath "$OutDir/login.csv"
  Write-Host ($row|ConvertTo-Json -Compress)
  return $ok
}
$rust=Test-Login Rust
$cs=Test-Login CSharp
if(!$rust -or !$cs) {throw 'One or both hosts have no interactive child desktop. Skipping the frame benchmark.'}
