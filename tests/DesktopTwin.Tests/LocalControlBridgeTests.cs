using System.Buffers.Binary;
using System.IO;
using System.IO.Pipes;
using System.Text;
using System.Text.Json;
using DesktopTwin.Diagnostics;

namespace DesktopTwin.Tests;

public sealed class LocalControlBridgeTests
{
    [Fact]
    public void BridgeIsOptInAndRequiresAnUnambiguousLocalPipeName()
    {
        Assert.Null(LocalControlBridge.ReadPipeArgument([]));
        var name = "DesktopTwin.Control." + Guid.NewGuid().ToString("N");
        Assert.Equal(name, LocalControlBridge.ReadPipeArgument(["--control-pipe", name]));
        Assert.Throws<ArgumentException>(() => LocalControlBridge.ReadPipeArgument(["--control-pipe"]));
        Assert.Throws<ArgumentException>(() => LocalControlBridge.ReadPipeArgument(["--control-pipe", "\\\\other-host\\pipe\\control"]));
    }

    [Theory]
    [InlineData("powershell")]
    [InlineData("Windows")]
    [InlineData("Control+Alt+Delete")]
    [InlineData("C:\\program.exe")]
    public void InputAllowlistRejectsShellsPathsAndSystemChords(string value)
    {
        Assert.Throws<ArgumentException>(() => new DesktopControlRequest(value).Validate());
        Assert.Throws<ArgumentException>(() => new DesktopControlRequest("key", Key: value).Validate());
    }

    [Fact]
    public void MovementDurationAndResizeRequestsAreBounded()
    {
        new DesktopControlRequest("mouse", X: 100, Y: -100).Validate();
        new DesktopControlRequest("key", Key: "w", Milliseconds: 250).Validate();
        new DesktopControlRequest("resize", Width: 960, Height: 700).Validate();
        new DesktopControlRequest("probe_focus").Validate();
        new DesktopControlRequest("release_mouse", Milliseconds: 0).Validate();
        Assert.Throws<ArgumentOutOfRangeException>(() => new DesktopControlRequest("mouse", X: 501).Validate());
        Assert.Throws<ArgumentOutOfRangeException>(() => new DesktopControlRequest("key", Key: "W", Milliseconds: 1001).Validate());
        Assert.Throws<ArgumentOutOfRangeException>(() => new DesktopControlRequest("resize", Width: 100, Height: 700).Validate());
    }

    [Fact]
    public async Task FpsRequestUsesTheBridgeDeadlineAndReportsUnavailableSessions()
    {
        var name = "DesktopTwin.Control." + Guid.NewGuid().ToString("N");
        var calls = 0;
        using var bridge = new LocalControlBridge(name, (request, cancellation) =>
        {
            calls++;
            if (request.Command != "fps" || !cancellation.CanBeCanceled)
                throw new InvalidOperationException("Unexpected command or missing deadline.");
            if (calls == 1) throw new InvalidOperationException("No active child session.");
            return Task.FromResult<object>(new { InputFps = 32, OutputFps = 31 });
        });
        using var unavailable = await SendAsync(name, "{\"command\":\"fps\"}");
        Assert.False(unavailable.RootElement.GetProperty("ok").GetBoolean());
        Assert.Equal("No active child session.", unavailable.RootElement.GetProperty("error").GetString());
        using var response = await SendAsync(name, "{\"command\":\"fps\"}");
        Assert.True(response.RootElement.GetProperty("ok").GetBoolean());
        var result = response.RootElement.GetProperty("result");
        Assert.Equal(32, result.GetProperty("inputFps").GetInt32());
        Assert.Equal(31, result.GetProperty("outputFps").GetInt32());
        Assert.Equal(2, calls);
    }

    [Theory]
    [InlineData(0)]
    [InlineData(3601)]
    public void RdpFrameMeterRefusesInvalidDuration(int seconds) =>
        Assert.Throws<ArgumentOutOfRangeException>(() => RdpFrameMeter.Measure(seconds, CancellationToken.None));

    [Fact]
    public void RdpFrameMeterHonorsCancellationBeforeOpeningCounters()
    {
        using var stop = new CancellationTokenSource();
        stop.Cancel();
        Assert.Throws<OperationCanceledException>(() => RdpFrameMeter.Measure(1, stop.Token));
    }

    [Fact]
    public void RdpFrameMeterNormalizesByActualTimeAndPreservesZero()
    {
        var reading = new RdpFrameMeter.Reading([90, 60, 3, 30, 0, 0], 2, 2);
        Assert.Equal(45, reading.InputFps);
        Assert.Equal(30, reading.OutputFps);
        Assert.Equal(1.5, reading.EncodeMs);
        Assert.Equal(15, reading.ServerSkippedPerSecond);
        Assert.Equal(0, reading.ClientSkippedPerSecond);
        Assert.Equal(0, reading.NetworkSkippedPerSecond);
    }

    [Fact]
    public async Task MalformedClientDoesNotStopTheNextValidRequest()
    {
        var name = "DesktopTwin.Control." + Guid.NewGuid().ToString("N");
        var calls = 0;
        using var bridge = new LocalControlBridge(name, (request, _) =>
        {
            calls++;
            return Task.FromResult<object>(new { command = request.Command });
        });
        using var rejected = await SendAsync(name, "{\"command\":\"exec\",\"key\":\"powershell\"}");
        Assert.False(rejected.RootElement.GetProperty("ok").GetBoolean());
        Assert.Equal(0, calls);
        using var accepted = await SendAsync(name, "{\"command\":\"state\"}");
        Assert.True(accepted.RootElement.GetProperty("ok").GetBoolean());
        Assert.Equal("state", accepted.RootElement.GetProperty("result").GetProperty("command").GetString());
        Assert.Equal(1, calls);
    }

    [Theory]
    [InlineData(-1)]
    [InlineData(0)]
    [InlineData(4097)]
    public async Task InvalidPacketLengthsAreRejectedBeforeAllocation(int length)
    {
        var header = new byte[4];
        BinaryPrimitives.WriteInt32LittleEndian(header, length);
        using var stream = new MemoryStream(header);
        await Assert.ThrowsAsync<ArgumentOutOfRangeException>(() => LocalControlBridge.ReadPacketAsync(stream, CancellationToken.None));
    }

    [Fact]
    public async Task SlowReaderReceivesTheWholeReplyBeforeTheServerDisconnects()
    {
        var name = "DesktopTwin.Control." + Guid.NewGuid().ToString("N");
        using var bridge = new LocalControlBridge(name, (_, _) => Task.FromResult<object>(new { text = new string('x', 2000) }));
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        using var client = new NamedPipeClientStream(".", name, PipeDirection.InOut, PipeOptions.Asynchronous);
        await client.ConnectAsync(timeout.Token);
        await LocalControlBridge.WritePacketAsync(client, Encoding.UTF8.GetBytes("{\"command\":\"state\"}"), timeout.Token);
        await Task.Delay(150, timeout.Token);
        var bytes = await LocalControlBridge.ReadPacketAsync(client, timeout.Token);
        using var response = JsonDocument.Parse(bytes);
        Assert.Equal(2000, response.RootElement.GetProperty("result").GetProperty("text").GetString()?.Length);
        await client.WriteAsync(new byte[] { 1 }, timeout.Token);
    }

    [Fact]
    public async Task ClientDisconnectBeforeReplyDoesNotStopTheServer()
    {
        var name = "DesktopTwin.Control." + Guid.NewGuid().ToString("N");
        using var bridge = new LocalControlBridge(name, (request, _) => Task.FromResult<object>(new { command = request.Command }));
        for (var index = 0; index < 10; index++)
        {
            using (var abandoned = new NamedPipeClientStream(".", name, PipeDirection.InOut, PipeOptions.Asynchronous))
            {
                await abandoned.ConnectAsync(2000);
                await abandoned.WriteAsync(new byte[] { 10, 0 });
            }
            using var response = await SendAsync(name, "{\"command\":\"state\"}");
            Assert.True(response.RootElement.GetProperty("ok").GetBoolean());
        }
    }

    private static async Task<JsonDocument> SendAsync(string name, string json)
    {
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(5));
        using var client = new NamedPipeClientStream(".", name, PipeDirection.InOut, PipeOptions.Asynchronous);
        await client.ConnectAsync(timeout.Token);
        await LocalControlBridge.WritePacketAsync(client, Encoding.UTF8.GetBytes(json), timeout.Token);
        var bytes = await LocalControlBridge.ReadPacketAsync(client, timeout.Token);
        await client.WriteAsync(new byte[] { 1 }, timeout.Token);
        return JsonDocument.Parse(bytes);
    }
}
