using System;
using System.Buffers.Binary;
using System.Diagnostics;
using System.IO;
using System.IO.Pipes;
using System.Runtime.InteropServices;
using System.Security.Principal;
using System.Text.Json;
using System.Threading;
using System.Threading.Tasks;
using DesktopTwin.Agent;
using DesktopTwin.Diagnostics;
using DesktopTwin.Launching;

namespace DesktopTwin.Services;

internal sealed class AgentChannel : IDisposable
{
    private readonly string _name = "DesktopTwin.Agent." + Guid.NewGuid().ToString("N");
    private readonly NamedPipeServerStream _pipe;
    internal uint SessionId { get; }
    internal bool Connected => _pipe.IsConnected;

    internal AgentChannel(uint sessionId)
    {
        using var self = Process.GetCurrentProcess();
        if (sessionId == 0 || sessionId == self.SessionId)
            throw new InvalidOperationException("Expected a separate child session.");
        SessionId = sessionId;
        _pipe = LocalUserPipe.Create(_name);
    }

    internal async Task ConnectAsync(CancellationToken cancellationToken)
    {
        using var budget = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        budget.CancelAfter(TimeSpan.FromSeconds(18));
        var token = budget.Token;
        try
        {
            var path = await Task.Run(() => SessionLaunchChannel.EnsureEmbeddedProgram("DesktopTwin.AgentReceiver.exe"),
                token).ConfigureAwait(false);
            var arguments = $"--child-desktop {_name} {Environment.ProcessId} {SessionId}";
            var launch = ChildSessionProcessLauncher.LaunchReceiverAsync(SessionId, path, arguments, false, token);
            await launch.WaitAsync(token).ConfigureAwait(false);
            await _pipe.WaitForConnectionAsync(token).ConfigureAwait(false);
            var hello = new byte[4];
            await _pipe.ReadExactlyAsync(hello, token).ConfigureAwait(false);
            if (BinaryPrimitives.ReadUInt32LittleEndian(hello) != SessionId)
                throw new IOException("Child desktop handshake mismatch.");
            VerifyReceiver(path);
        }
        catch (OperationCanceledException) when (!cancellationToken.IsCancellationRequested)
        {
            throw new TimeoutException("The standard-user receiver did not start in the child session.");
        }
    }

    private void VerifyReceiver(string path)
    {
        if (!GetNamedPipeClientProcessId(_pipe.SafePipeHandle.DangerousGetHandle(), out var pid))
            throw new IOException("Cannot identify the child desktop receiver.");
        using var receiver = Process.GetProcessById(checked((int)pid));
        if (receiver.SessionId != SessionId || receiver.HasExited
            || !string.Equals(ProcessCreationIdentity.ReadImagePath(receiver.Id), path, StringComparison.OrdinalIgnoreCase))
            throw new IOException("Child desktop receiver process or session mismatch.");
        using var identity = WindowsIdentity.GetCurrent();
        SecurityIdentifier? peerUser = null;
        _pipe.RunAsClient(() => { using var peer = WindowsIdentity.GetCurrent(); peerUser = peer.User; });
        if (identity.User is null || identity.User != peerUser)
            throw new IOException("Child desktop receiver user mismatch.");
    }

    internal async Task<JsonElement> ExecuteAsync(AgentAction action, CancellationToken token)
    {
        var bytes = JsonSerializer.SerializeToUtf8Bytes(action);
        if (bytes.Length > 4096) throw new ArgumentException("Encoded action too large.");
        await LocalControlBridge.WritePacketAsync(_pipe, bytes, token).ConfigureAwait(false);
        var reply = await LocalControlBridge.ReadPacketAsync(_pipe, token, 48 * 1024 * 1024).ConfigureAwait(false);
        var response = JsonSerializer.Deserialize<JsonElement>(reply);
        if (!response.GetProperty("ok").GetBoolean())
            throw new InvalidOperationException(response.GetProperty("error").GetString());
        return response.GetProperty("result");
    }

    public void Dispose() => _pipe.Dispose();

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool GetNamedPipeClientProcessId(IntPtr pipe, out uint pid);
}
