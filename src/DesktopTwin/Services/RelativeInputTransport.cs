using System;
using System.IO;
using System.IO.Pipes;
using System.Runtime.CompilerServices;
using System.Threading;
using System.Threading.Tasks;
using DesktopTwin.Input;

namespace DesktopTwin.Services;

internal sealed class RelativeInputTransport : IDisposable
{
    private readonly Stream _stream;
    private Stream? _io;
    private readonly InputExchangeDeadline _deadline;
    private readonly byte[] _requestBytes = new byte[RelativeInputProtocol.PacketBytes];
    private readonly byte[] _statusBytes = new byte[RelativeInputProtocol.StatusBytes];

    internal RelativeInputTransport(Stream stream, CancellationToken stop)
    {
        ArgumentNullException.ThrowIfNull(stream);
        _stream = stream;
        if (stream is not PipeStream { IsAsync: true }) _io = stream;
        _deadline = new InputExchangeDeadline(stop);
    }

    [AsyncMethodBuilder(typeof(PoolingAsyncValueTaskMethodBuilder<>))]
    internal async ValueTask<RelativeInputStatus> ExchangeAsync(InputPacket packet, uint sessionId, bool armed = false)
    {
        var io = _io ??= new InputPipeStream((PipeStream)_stream, _requestBytes, _statusBytes, _deadline.Token);
        if (io is InputPipeStream && !InputPipeStream.IsIoWorker)
            await Task.CompletedTask.ConfigureAwait(ConfigureAwaitOptions.ForceYielding);
        var keepTimer = false;
        _deadline.Begin();
        try
        {
            RelativeInputProtocol.WritePacket(_requestBytes, packet);
            await io.WriteAsync(_requestBytes, _deadline.Token).ConfigureAwait(false);
            var received = io is InputPipeStream pipe ? await pipe.ReadReplyAsync().ConfigureAwait(false)
                : await io.ReadAsync(_statusBytes, _deadline.Token).ConfigureAwait(false);
            if (received == 0) throw new EndOfStreamException();
            if (received < _statusBytes.Length)
                await io.ReadExactlyAsync(_statusBytes.AsMemory(received), _deadline.Token).ConfigureAwait(false);
            var status = RelativeInputStatus.Read(_statusBytes);
            if (status.SessionId != sessionId) throw new IOException("Input receiver session changed.");
            keepTimer = armed;
            return status;
        }
        finally { _deadline.End(keepTimer); }
    }

    public void Dispose()
    {
        if (_io != _stream) _io?.Dispose();
        _deadline.Dispose();
    }
}
