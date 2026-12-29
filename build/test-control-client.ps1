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
        foreach ($command in 'state','tap','drag','windows') {
            if (!$pipe.WaitForConnectionAsync().Wait(10000)) { throw "No client for $command." }
            $header = [byte[]]::new(4)
            $pipe.ReadExactly($header, 0, 4)
            $size = [BitConverter]::ToInt32($header, 0)
            $data = [byte[]]::new($size)
            $pipe.ReadExactly($data, 0, $size)
            $request = [Text.Encoding]::UTF8.GetString($data)
            if (($request | ConvertFrom-Json).command -cne $command) { throw 'Unexpected command.' }
            $answer = switch ($command) {
                'state' {
                    if ($request -cne '{"command":"state"}') { throw 'Unexpected request.' }
                    '{"ok":true,"result":{"value":42}}'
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
