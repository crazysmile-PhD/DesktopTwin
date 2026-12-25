using System;
using System.Buffers.Binary;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.IO.Pipes;
using System.Runtime.InteropServices;
using System.Text.Json;
using System.Threading;
using System.Threading.Tasks;
using DesktopTwin.Services;

namespace DesktopTwin.Diagnostics;

internal sealed class LocalControlBridge : IDisposable
{
    private const int MaximumRequestBytes = 4096;
    private static readonly JsonSerializerOptions JsonOptions = new(JsonSerializerDefaults.Web);
    private readonly NamedPipeServerStream _pipe;
    private readonly Func<byte[], CancellationToken, Task<object>> _handle;
    private readonly CancellationTokenSource _stop = new();
    private readonly Task _loop;
    private readonly int? _clientSession;
    private int _disposed;

    internal sealed record AfterAcknowledgement(object Result, Action Commit);

    internal LocalControlBridge(string pipeName, Func<DesktopControlRequest, CancellationToken, Task<object>> handle)
        : this(pipeName, false, (bytes, token) =>
        {
            var request = Parse<DesktopControlRequest>(bytes);
            request.Validate();
            return handle(request, token);
        }) { }

    internal static LocalControlBridge StartAgent(string pipeName, Func<AgentRequest, CancellationToken, Task<object>> handle)
        => new(pipeName, true, (bytes, token) =>
        {
            var request = Parse<AgentRequest>(bytes);
            request.ValidateRequest();
            return handle(request, token);
        });

    private static T Parse<T>(byte[] bytes) where T : class =>
        JsonSerializer.Deserialize<T>(bytes, JsonOptions) ?? throw new ArgumentException("Missing control request.");

    private LocalControlBridge(string pipeName, bool agent, Func<byte[], CancellationToken, Task<object>> handle)
    {
        ValidatePipeName(pipeName);
        _handle = handle;
        if (agent)
        {
            using var self = Process.GetCurrentProcess();
            _clientSession = self.SessionId;
        }
        _pipe = LocalUserPipe.Create(pipeName);
        _loop = RunAsync();
        AppLog.Info(agent ? "本地 AI 控制已启用，仅当前用户和宿主会话。" : "本地测试桥接已启用，仅当前用户，拒绝网络登录令牌。");
    }

    internal static string? ReadPipeArgument(string[] args)
    {
        if (Array.IndexOf(args, "--agent-pipe") >= 0)
        {
            if (args is not ["--agent-pipe", var name])
                throw new ArgumentException("Use --agent-pipe <name> alone.");
            ValidatePipeName(name);
            return name;
        }
        var index = Array.IndexOf(args, "--control-pipe");
        if (index < 0) return null;
        if (index + 1 >= args.Length) throw new ArgumentException("--control-pipe requires a pipe name.");
        ValidatePipeName(args[index + 1]);
        return args[index + 1];
    }

    private static void ValidatePipeName(string value)
    {
        const string prefix = "DesktopTwin.Control.";
        if (!value.StartsWith(prefix, StringComparison.Ordinal)
            || !Guid.TryParseExact(value[prefix.Length..], "N", out _))
            throw new ArgumentException("Expected DesktopTwin.Control.<32 hex digits>.", nameof(value));
    }

    private async Task RunAsync()
    {
        try
        {
            while (!_stop.IsCancellationRequested)
            {
                await _pipe.WaitForConnectionAsync(_stop.Token).ConfigureAwait(false);
                using var requestStop = CancellationTokenSource.CreateLinkedTokenSource(_stop.Token);
                requestStop.CancelAfter(TimeSpan.FromSeconds(_clientSession is null ? 5 : 25));
                try
                {
                    if (_clientSession is { } id && (!GetNamedPipeClientSessionId(
                        _pipe.SafePipeHandle.DangerousGetHandle(), out var actual) || actual != id)) continue;
                    var (response, commit) = await HandlePacketAsync(requestStop.Token).ConfigureAwait(false);
                    await WritePacketAsync(_pipe, JsonSerializer.SerializeToUtf8Bytes(response, JsonOptions),
                        requestStop.Token).ConfigureAwait(false);
                    var acknowledgement = new byte[1];
                    await _pipe.ReadExactlyAsync(acknowledgement, requestStop.Token).ConfigureAwait(false);
                    if (acknowledgement[0] == 1 && !requestStop.IsCancellationRequested) commit?.Invoke();
                }
                catch (Exception error) when (error is IOException or OperationCanceledException)
                {
                    if (!_stop.IsCancellationRequested) AppLog.Warn("本地控制请求已中断。", error);
                }
                finally
                {
                    if (!_stop.IsCancellationRequested) _pipe.Disconnect();
                }
            }
        }
        catch (Exception error) when (_stop.IsCancellationRequested && error is (OperationCanceledException or ObjectDisposedException or IOException))
        {
        }
        catch (Exception error)
        {
            AppLog.Error("本地控制桥接已停止。", error);
        }
    }

    private async Task<(object Response, Action? Commit)> HandlePacketAsync(CancellationToken cancellationToken)
    {
        try
        {
            var bytes = await ReadPacketAsync(_pipe, cancellationToken).ConfigureAwait(false);
            var result = await _handle(bytes, cancellationToken).ConfigureAwait(false);
            if (result is AfterAcknowledgement pending)
                return (new { ok = true, result = pending.Result }, pending.Commit);
            return (new { ok = true, result }, null);
        }
        catch (Exception error) when (error is ArgumentException or JsonException or InvalidOperationException or Win32Exception
            or IOException or UnauthorizedAccessException or TimeoutException or COMException or OperationCanceledException)
        {
            return (new { ok = false, error = error.Message }, null);
        }
    }

    internal static async Task<byte[]> ReadPacketAsync(Stream stream, CancellationToken cancellationToken,
        int maximumBytes = MaximumRequestBytes)
    {
        var header = new byte[4];
        await stream.ReadExactlyAsync(header, cancellationToken).ConfigureAwait(false);
        var length = BinaryPrimitives.ReadInt32LittleEndian(header);
        if (length <= 0 || length > maximumBytes) throw new ArgumentOutOfRangeException(nameof(stream), "Invalid packet length.");
        var bytes = new byte[length];
        await stream.ReadExactlyAsync(bytes, cancellationToken).ConfigureAwait(false);
        return bytes;
    }

    internal static async Task WritePacketAsync(Stream stream, byte[] bytes, CancellationToken cancellationToken)
    {
        var header = new byte[4];
        BinaryPrimitives.WriteInt32LittleEndian(header, bytes.Length);
        await stream.WriteAsync(header, cancellationToken).ConfigureAwait(false);
        await stream.WriteAsync(bytes, cancellationToken).ConfigureAwait(false);
        await stream.FlushAsync(cancellationToken).ConfigureAwait(false);
    }

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool GetNamedPipeClientSessionId(IntPtr pipe, out uint sessionId);

    public void Dispose()
    {
        if (Interlocked.Exchange(ref _disposed, 1) != 0) return;
        _stop.Cancel();
        _pipe.Dispose();
        _ = _loop.ContinueWith(_ => _stop.Dispose(), CancellationToken.None,
            TaskContinuationOptions.ExecuteSynchronously, TaskScheduler.Default);
    }
}
