$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$client = Join-Path $PSScriptRoot 'control-client.ps1'
$agent = Join-Path $PSScriptRoot 'agent.ps1'

function Assert-Rejected([scriptblock]$Action) {
    $rejected = $false
    try { & $Action } catch { $rejected = $true }
    if (-not $rejected) { throw 'An invalid request was accepted.' }
}

Assert-Rejected { & $client -PipeName 'other-pipe' -RequestJson '{"command":"state"}' }
$unusedName = 'DesktopTwin.Control.' + [guid]::NewGuid().ToString('N')
Assert-Rejected { & $client -PipeName $unusedName -RequestJson '{' }
Assert-Rejected { & $client -PipeName $unusedName -RequestJson ('"' + ('x' * 4096) + '"') }
Assert-Rejected { & $client -PipeName $unusedName -RequestJson '{"command":"state"}' -TimeoutMilliseconds 200 }

$name = 'DesktopTwin.Control.' + [guid]::NewGuid().ToString('N')
$job = Start-Job -ArgumentList $name -ScriptBlock {
    param($name)
    $pipe = [IO.Pipes.NamedPipeServerStream]::new($name, [IO.Pipes.PipeDirection]::InOut, 1,
        [IO.Pipes.PipeTransmissionMode]::Byte, [IO.Pipes.PipeOptions]::Asynchronous)
    try {
        foreach ($command in 'state','tap','drag','windows','state','attach','inspect_item','open_item','state','state','state','exit') {
            if (!$pipe.WaitForConnectionAsync().Wait(10000)) { throw "No client for $command." }
            $header = [byte[]]::new(4)
            $pipe.ReadExactly($header, 0, 4)
            $size = [BitConverter]::ToInt32($header, 0)
            $data = [byte[]]::new($size)
            $pipe.ReadExactly($data, 0, $size)
            $request = [Text.Encoding]::UTF8.GetString($data)
            $packet = $request | ConvertFrom-Json
            if ($packet.command -cne $command) { throw 'Unexpected command.' }
            if ($command -in 'inspect_item','open_item' -and
                (@($packet.PSObject.Properties).Count -ne 2 -or !$packet.item)) { throw 'Unexpected item fields.' }
            $answer = switch ($command) {
                'state' {
                    if ($request -cne '{"command":"state"}') { throw 'Unexpected request.' }
                    '{"ok":true,"result":{"value":42,"attached":true,"processId":777,"sessionId":5,"exitToken":"test"}}'
                }
                'attach' {
                    if ($request -cne '{"command":"attach"}') { throw 'Unexpected attach options.' }
                    '{"ok":true,"result":{"attached":true,"exitToken":"test"}}'
                }
                'exit' {
                    if (@($packet.PSObject.Properties).Count -ne 2 -or $packet.exitToken -cne 'test') {
                        throw 'Detach must contain just command and exitToken.'
                    }
                    '{"ok":true,"result":{"accepted":true}}'
                }
                'windows' { '{"ok":true,"result":{"windows":[{"title":"2025-04-01T04:00:00.000Z"}]}}' }
                default { '{"ok":true,"result":' + $request + '}' }
            }
            $reply = [Text.Encoding]::UTF8.GetBytes($answer)
            $header = [BitConverter]::GetBytes([int]$reply.Length)
            foreach ($byte in $header + $reply) { $pipe.WriteByte($byte); $pipe.Flush() }
            if ($pipe.ReadByte() -ne 1) { throw 'Missing acknowledgement.' }
            $pipe.Disconnect()
        }
        'server passed'
    } finally { $pipe.Dispose() }
}
try {
    $response = & $client -PipeName $name -RequestJson '{"command":"state"}'
    $tap = & $agent Tap -PipeName $name -X 0 -Y 1 -Button Right -Count 2
    $drag = & $agent DRAG -PipeName $name -X 1 -Y 2 -EndX 3 -EndY 4 -Button MIDDLE
    $list = & $agent windows -PipeName $name
    Assert-Rejected { & $agent attach -PipeName $name -EnableChildSessions }
    Assert-Rejected { & $agent inspect_item -PipeName $name }
    Assert-Rejected { & $agent open_item -PipeName $name -Item 'app.exe' -X 0 }
    Assert-Rejected { & $agent open_item -PipeName $name -Item '\\server\share\app.exe' }
    Assert-Rejected { & $agent open_item -PipeName $name -Item 'C:\dir\..\app.exe' }
    Assert-Rejected { & $agent state -PipeName $name -Item 'app.exe' }
    $attached = & $agent attach -PipeName $name
    if (!$attached.attached -or $attached.pipeName -cne $name) { throw 'Missing attachment details.' }
    $info = & $agent inspect_item -PipeName $name -Item 'HoYoPlay.lnk'
    $opened = & $agent open_item -PipeName $name -Item 'C:\Program Files\遊戲.exe'
    if ($info.item -cne 'HoYoPlay.lnk' -or $opened.item -cne 'C:\Program Files\遊戲.exe') { throw 'Changed item.' }
    Assert-Rejected { & $agent exit -PipeName $name -Logoff -ExitToken $attached.exitToken }
    Assert-Rejected { & $agent exit -PipeName $name }
    $closed = & {
        # Simulate a completed background host without looking up or closing any real process.
        function Get-Process([int]$Id) {
            $app = [pscustomobject]@{Id=$Id}
            $app | Add-Member -MemberType ScriptMethod -Name WaitForExit -Value { $true } -PassThru
        }
        & $agent exit -PipeName $name -ExitToken $attached.exitToken
    }
    if ($closed.status -cne 'exited' -or $closed.processId -ne 777) { throw 'Failed to detach.' }
    if (($response | ConvertFrom-Json).result.value -ne 42) { throw 'Unexpected response.' }
    if ($tap.button -cne 'right' -or $tap.count -ne 2) { throw 'Invalid double-tap request.' }
    if ($drag.button -cne 'middle' -or $drag.endY -ne 4) { throw 'Invalid drag request.' }
    if ($PSVersionTable.PSVersion -ge [version]'7.5' -and
        ($list.windows[0].title -isnot [string] -or $list.windows[0].title -cne '2025-04-01T04:00:00.000Z')) {
        throw 'Window title was changed.'
    }
    $null = $job | Wait-Job -Timeout 10
    if ($job.State -ne 'Completed') { throw "Server did not complete: $($job.State)." }
    $server = Receive-Job $job
    if ($server -ne 'server passed') { throw 'Server failed.' }
    'Framing, fragmented reply, acknowledgement and agent request tests passed.'
} finally { Remove-Job $job -Force }
