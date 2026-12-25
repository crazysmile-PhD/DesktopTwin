using System.IO.Pipes;
using System.Text;
using System.Text.Json;
using DesktopTwin.Diagnostics;

namespace DesktopTwin.Tests;

public sealed class AgentBridgeTests
{
    private const string State = """{"command":"state"}""";
    private const string Exit = """{"command":"exit","exitToken":"current","logoff":true}""";
    private const string Screenshot = """{"command":"screenshot"}""";

    [Fact]
    public async Task AgentModeIsExclusiveAndLeavesDiagnosticsRestricted()
    {
        var name = NewName();
        Assert.Equal(name, LocalControlBridge.ReadPipeArgument(["--agent-pipe", name]));
        Assert.Throws<ArgumentException>(() => LocalControlBridge.ReadPipeArgument(["--agent-pipe"]));
        Assert.Throws<ArgumentException>(() => LocalControlBridge.ReadPipeArgument(["--agent-pipe", @"\\server\pipe\test"]));
        Assert.Throws<ArgumentException>(() => LocalControlBridge.ReadPipeArgument(["--agent-pipe", name, "--agent-pipe", name]));
        Assert.Throws<ArgumentException>(() => LocalControlBridge.ReadPipeArgument(["--agent-pipe", name, "--control-pipe", name]));
        Assert.Throws<ArgumentException>(() => LocalControlBridge.ReadPipeArgument(["--control-pipe", name, "--agent-pipe", name]));

        using var diagnostics = new LocalControlBridge(name, (request, _) => Task.FromResult<object>(request.Command));
        Assert.False((await SendAsync(name, Screenshot)).GetProperty("ok").GetBoolean());
        Assert.False((await SendAsync(name, Exit)).GetProperty("ok").GetBoolean());
        Assert.False((await SendAsync(name, """{"command":"type","text":"abc"}""")).GetProperty("ok").GetBoolean());
        Assert.Equal("state", Result(await SendAsync(name, State)).GetString());
    }

    [Fact]
    public async Task ExitCommitsOnceOnlyAfterPositiveAcknowledgement()
    {
        var name = NewName();
        var commits = 0;
        using var bridge = LocalControlBridge.StartAgent(name, (request, _) =>
        {
            if (request.Command == "state") return Task.FromResult<object>(Volatile.Read(ref commits));
            if (request.Command != "exit" || !request.Logoff || request.ExitToken != "current")
                throw new ArgumentException("Unexpected exit request.");
            return Task.FromResult<object>(new LocalControlBridge.AfterAcknowledgement(new { accepted = true },
                () => Interlocked.Increment(ref commits)));
        });
        foreach (var acknowledgement in new byte?[] { null, 0, 2, 1 })
        {
            var response = await SendAsync(name, Exit, acknowledgement, () => Assert.Equal(0, Volatile.Read(ref commits)));
            Assert.True(Result(response).GetProperty("accepted").GetBoolean());
            var completed = Result(await SendAsync(name, State)).GetInt32();
            Assert.Equal(acknowledgement == 1 ? 1 : 0, completed);
        }
    }

    [Fact]
    public async Task RejectedRequestsDoNotBlockValidChildActions()
    {
        var name = NewName();
        var calls = 0;
        using var bridge = LocalControlBridge.StartAgent(name, (request, _) =>
        {
            Interlocked.Increment(ref calls);
            return Task.FromResult<object>(request);
        });
        foreach (var invalid in new[]
        {
            "{", "null", """{"command":"exec"}""", """{"command":"tap","y":1}""",
            """{"command":"exit"}""", """{"command":"state","exitToken":"wrong"}""",
            """{"command":"connect","logoff":true}""", """{"command":"tap","x":1,"y":1,"enableChildSessions":true}""",
            """{"command":"launch_target","path":"other.exe"}""", """{"command":"press","key":"Ctrl+Alt+Delete"}"""
        })
        {
            var rejected = await SendAsync(name, invalid);
            Assert.False(rejected.GetProperty("ok").GetBoolean());
            Assert.False(string.IsNullOrWhiteSpace(rejected.GetProperty("error").GetString()));
        }
        Assert.Equal(0, Volatile.Read(ref calls));

        var connect = Result(await SendAsync(name, """{"command":"connect","enableChildSessions":true}"""));
        Assert.True(connect.GetProperty("enableChildSessions").GetBoolean());
        var drag = Result(await SendAsync(name, """{"command":"drag","x":41,"y":17,"endX":620,"endY":300}"""));
        Assert.Equal("drag", drag.GetProperty("command").GetString());
        Assert.Equal(41, drag.GetProperty("x").GetInt32());
        Assert.Equal(17, drag.GetProperty("y").GetInt32());
        Assert.Equal(620, drag.GetProperty("endX").GetInt32());
        Assert.Equal(300, drag.GetProperty("endY").GetInt32());
        var tap = Result(await SendAsync(name, """{"command":"tap","x":0,"y":0,"button":"right","count":2}"""));
        Assert.Equal("right", tap.GetProperty("button").GetString());
        Assert.Equal(2, tap.GetProperty("count").GetInt32());
        var typed = Result(await SendAsync(name, """{"command":"type","text":"分身😀\n下一行"}"""));
        Assert.Equal("分身😀\n下一行", typed.GetProperty("text").GetString());
        Assert.Equal(4, Volatile.Read(ref calls));
    }

    [Fact]
    public async Task LargeScreenshotReplySurvivesFramingAndReconnect()
    {
        var name = NewName();
        var data = Convert.ToBase64String(new byte[1024 * 1024]);
        using var bridge = LocalControlBridge.StartAgent(name, (request, _) =>
            Task.FromResult<object>(request.Command == "screenshot" ? new { format = "png", data } : request.Command));
        var result = Result(await SendAsync(name, Screenshot));
        Assert.Equal("png", result.GetProperty("format").GetString());
        Assert.Equal(data, result.GetProperty("data").GetString());
        Assert.Equal("state", Result(await SendAsync(name, State)).GetString());
    }

    private static string NewName() => "DesktopTwin.Control." + Guid.NewGuid().ToString("N");

    private static JsonElement Result(JsonElement response)
    {
        Assert.True(response.GetProperty("ok").GetBoolean());
        return response.GetProperty("result");
    }

    private static async Task<JsonElement> SendAsync(string name, string json, byte? acknowledgement = 1,
        Action? beforeAcknowledgement = null)
    {
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(8));
        using var client = new NamedPipeClientStream(".", name, PipeDirection.InOut, PipeOptions.Asynchronous);
        await client.ConnectAsync(timeout.Token);
        await LocalControlBridge.WritePacketAsync(client, Encoding.UTF8.GetBytes(json), timeout.Token);
        var bytes = await LocalControlBridge.ReadPacketAsync(client, timeout.Token, 2 * 1024 * 1024);
        var response = JsonSerializer.Deserialize<JsonElement>(bytes);
        beforeAcknowledgement?.Invoke();
        if (acknowledgement is { } ack) await client.WriteAsync(new byte[] { ack }, timeout.Token);
        return response;
    }
}
