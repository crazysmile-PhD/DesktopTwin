#Requires -Version 7.0
[CmdletBinding()]
param([Parameter(Mandatory)][string]$OutDir)
$ErrorActionPreference="Stop"
Set-StrictMode -Version Latest
if($env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:GITHUB_ACTIONS -ne 'true' -or !$IsWindows){
    throw 'Only for the disposable Windows GitHub-hosted runner.'
}
$folder=(New-Item -ItemType Directory -Path $OutDir -Force).FullName
$workload=(Resolve-Path "$PSScriptRoot/Workload.exe").Path
$bin=(Resolve-Path "$PSScriptRoot/../rust-agent/DesktopTwin-AI.exe").Path
$reg='HKLM:\SYSTEM\CurrentControlSet\Control\Terminal Server\WinStations'
$name='DWMFRAMEINTERVAL'
$old=(Get-Item -LiteralPath $reg).GetValue($name,$null)
$probe=& $bin --probe | ConvertFrom-Json
if($LASTEXITCODE -or $null -eq $probe -or $null -ne $probe.child){throw 'No fresh RDP environment'}
$envinfo=[ordered]@{
  sha=$env:GITHUB_SHA;run=$env:GITHUB_RUN_ID;image=$env:ImageOS;build=$env:ImageVersion;windows=[Environment]::OSVersion.Version.ToString()
  sessionId=(Get-Process -Id $PID).SessionId;userInteractive=[Environment]::UserInteractive
  cpu=@(Get-CimInstance Win32_Processor | ForEach-Object Name);logical=[Environment]::ProcessorCount
  video=@(Get-CimInstance Win32_VideoController | ForEach-Object Name)
  mstscax=(Get-Item "$env:windir/System32/mstscax.dll").VersionInfo.FileVersion
  before=$probe;originalFrameInterval=$old;testFrameInterval=15
}
Write-Host "Interactive user session $($envinfo.sessionId)"
$envinfo | ConvertTo-Json -Depth 4 | Tee-Object -FilePath "$folder/environment.json"
$enabledHere=$false
$wrote=$false
try{
  if($envinfo.sessionId -eq 0){ throw 'Runner is in non-interactive Windows session 0' }
  if(!$probe.enabled) {
      & $workload --bench-child-sessions on | Out-Host
      if($LASTEXITCODE){throw 'Could not enable Windows child sessions'}
      $enabledHere=$true
  }
  # Both hosts see the exact same frame interval before every connection.
  if($null -ne $old -and (Get-Item -LiteralPath $reg).GetValueKind($name).ToString() -ne 'DWord'){throw 'Unexpected interval type'}
  $null=New-ItemProperty -LiteralPath $reg -Name $name -Value 15 -PropertyType DWord -Force
  $wrote=$true
  if((Get-ItemPropertyValue -LiteralPath $reg -Name $name) -ne 15){throw 'Frame interval setup failed'}
  & "$PSScriptRoot/Check-Sessions.ps1" -OutDir $folder
  & "$PSScriptRoot/Compare.ps1" -AllowFreshSessionLogoff -OutDir "$folder/live" -Seconds 15 -Cycles 2
  'complete' | Set-Content "$folder/live-status.txt"
} catch{
  $msg=($_.Exception.Message -split '\[pipeName=')[0]
  Write-Warning $msg
  $msg | Set-Content "$folder/live-status.txt"
  if(Test-Path "$env:APPDATA/DesktopTwin/logs") {
     Get-ChildItem "$env:APPDATA/DesktopTwin/logs" -File -Filter '*.log' | ForEach-Object {
        Get-Content -LiteralPath $_.FullName -Tail 6 | Where-Object { $_ -notmatch '(?i)token|password|DesktopTwin\.Control\.' }
     }
  }
  $global:LASTEXITCODE=0
  $script:LASTEXITCODE=0
} finally{
  if($wrote -and (Get-ItemPropertyValue -LiteralPath $reg -Name $name) -eq 15){
    if($null -eq $old){Remove-ItemProperty -LiteralPath $reg -Name $name}
    else{ Set-ItemProperty -LiteralPath $reg -Name $name -Value $old }
  }
  if($enabledHere){
      & $workload --bench-child-sessions off | Out-Host
      if($LASTEXITCODE){throw 'Failed to restore child session setting.'}
  }
}
