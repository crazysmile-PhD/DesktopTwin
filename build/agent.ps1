#Requires -Version 7.0
[CmdletBinding()]
param(
    [Parameter(Mandatory,Position=0)]
    [ValidateSet('open','start','connect','state','game_status','fps','screenshot','windows','activate','tap','move','drag','scroll','type','press','launch_target','exit')]
    [string]$Action,
    [string]$PipeName,
    [string]$Exe = (Join-Path $PSScriptRoot 'DesktopTwin-AI.exe'),
    [switch]$EnableChildSessions,
    [switch]$AttachExisting,
    [int]$X = -1, [int]$Y = -1, [int]$EndX = -1, [int]$EndY = -1, [int]$Delta,
    [ValidateSet('left','right','middle')][string]$Button = 'left',
    [ValidateRange(1,2)][int]$Count = 1,
    [string]$Text, [string]$Key, [long]$WindowId, [int]$ProcessId,
    [string]$OutFile, [string]$ExitToken, [switch]$Logoff,
    [ValidateRange(1,300)][int]$TimeoutSeconds = 90,
    [switch]$Json
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$client = Join-Path $PSScriptRoot 'control-client.ps1'
$action = $Action.ToLowerInvariant()
# Preserve literal window titles that look like ISO dates on PowerShell 7.5+.
$jsonOptions = @{}
if ($PSVersionTable.PSVersion -ge [version]'7.5') { $jsonOptions.DateKind = 'String' }

function Invoke-DesktopTwinRequest([hashtable]$Body, [int]$Timeout = 30000) {
    $packet = ConvertTo-Json $Body -Compress
    $response = & $client -PipeName $PipeName -RequestJson $packet -TimeoutMilliseconds $Timeout | ConvertFrom-Json @jsonOptions
    if (!$response.ok) { throw $response.error }
    $response.result
}

function Read-DesktopTwinState([int]$Timeout = 5000) {
    $state = Invoke-DesktopTwinRequest @{command='state'} $Timeout
    $state | Add-Member -NotePropertyName pipeName -NotePropertyValue $PipeName -PassThru
}

function Wait-DesktopTwinStartup([Diagnostics.Process]$App) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    do {
        if ($App.HasExited) {
            if ($App.ExitCode -eq 3) { throw 'DesktopTwin is already running. Use its original agent pipe or close it first.' }
            throw "DesktopTwin stopped before startup completed (code $($App.ExitCode))."
        }
        try { $state = Read-DesktopTwinState 1000 }
        catch [OperationCanceledException] { continue }
        if ($state.processId -ne $App.Id) { throw 'Unexpected DesktopTwin process.' }
        return $state
    } while ($clock.Elapsed.TotalSeconds -lt $TimeoutSeconds)
    throw 'Timed out waiting for the agent pipe.'
}

function Connect-DesktopTwinSession($Initial) {
    if ($null -ne $Initial.sessionId -and !$Initial.loggedIn -and !$AttachExisting) {
        throw 'An existing child desktop was found. Use connect -AttachExisting only if you intend to control it.'
    }
    $null = Invoke-DesktopTwinRequest @{command='connect';enableChildSessions=[bool]$EnableChildSessions}
    $clock = [Diagnostics.Stopwatch]::StartNew()
    do {
        $state = Read-DesktopTwinState
        if ($state.status -eq 'error') { throw $state.error }
        if ($state.status -eq 'ready') { return $state }
        Start-Sleep -Milliseconds 250
    } while ($clock.Elapsed.TotalSeconds -lt $TimeoutSeconds)
    throw 'Login is not confirmed. Check state before continuing.'
}

function Stop-DesktopTwinSession {
    $state = Read-DesktopTwinState
    if ($state.sessionId -and (!$ExitToken -or !$Logoff)) {
        throw 'Save work first. Supply the exitToken returned by start or state and -Logoff to end the child session.'
    }
    $app = Get-Process -Id $state.processId
    $confirmation = if ($ExitToken) { $ExitToken } else { $state.exitToken }
    $null = Invoke-DesktopTwinRequest @{command='exit';exitToken=$confirmation;logoff=[bool]$Logoff}
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while (!$app.WaitForExit(500)) {
        if ($clock.Elapsed.TotalSeconds -gt $TimeoutSeconds) { throw 'Exit has not completed. Check state.' }
        try { $current = Read-DesktopTwinState 1500 }
        catch { if ($app.WaitForExit(2000)) { break }; throw }
        if ($current.status -eq 'error') { throw $current.error }
    }
    [pscustomobject]@{status='exited';processId=$app.Id;sessionId=$state.sessionId}
}

function Save-DesktopTwinFrame {
    $frame = Invoke-DesktopTwinRequest @{command='screenshot'}
    if ($frame.format -notin 'png','jpeg') { throw 'Unexpected image format.' }
    $path = if ($OutFile) { $OutFile } else { 'DesktopTwin-' + [guid]::NewGuid().ToString('N') + '.' + $frame.format }
    $full = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($path)
    $data = [Convert]::FromBase64String($frame.data)
    $file = [IO.File]::Open($full,[IO.FileMode]::CreateNew,[IO.FileAccess]::Write)
    try { $file.Write($data,0,$data.Length) } finally { $file.Dispose() }
    [pscustomobject]@{path=$full;width=$frame.width;height=$frame.height;format=$frame.format}
}

try {
    if ($action -in 'open','start') {
        if ($PipeName) { throw 'open and start create their own pipe.' }
        $appPath = (Resolve-Path -LiteralPath $Exe).Path
        $PipeName = 'DesktopTwin.Control.' + [guid]::NewGuid().ToString('N')
        $process = Start-Process -FilePath $appPath -ArgumentList '--agent-pipe',$PipeName -PassThru -WindowStyle Hidden
        $initial = Wait-DesktopTwinStartup $process
        $result = if ($action -eq 'open') { $initial } else { Connect-DesktopTwinSession $initial }
    }
    else {
        if (!$PipeName) { throw 'Supply the -PipeName returned by open or start.' }
        $body = @{command=$action}
        if ($PSBoundParameters.ContainsKey('Button')) { $body.button = $Button.ToLowerInvariant() }
        foreach ($field in 'X','Y','EndX','EndY','Delta','Count','Key','Text','WindowId','ProcessId') {
            if ($PSBoundParameters.ContainsKey($field)) { $body[$field] = $PSBoundParameters[$field] }
        }
        $result = switch ($action) {
            'connect' { Connect-DesktopTwinSession (Read-DesktopTwinState) }
            'state' { Read-DesktopTwinState }
            'exit' { Stop-DesktopTwinSession }
            'screenshot' { Save-DesktopTwinFrame }
            default { Invoke-DesktopTwinRequest $body }
        }
    }
    if ($Json) { $result | ConvertTo-Json -Depth 8 -Compress } else { $result }
}
catch {
    if ($Json) {
        [pscustomobject]@{status='error';error=$_.Exception.Message;pipeName=$PipeName} | ConvertTo-Json -Compress
        exit 1
    }
    throw "$($_.Exception.Message) [pipeName=$PipeName]"
}
