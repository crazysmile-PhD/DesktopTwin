namespace DesktopTwin.Input;

internal sealed class InputPacketQueue
{
    private readonly object _gate = new();
    private const int Capacity = 128;
    private const int IndexMask = Capacity - 1;
    private readonly InputPacket[] _pending = new InputPacket[Capacity];
    private int _head;
    private int _count;
    private long _revocationVersion;
    internal long RevocationVersion { get { lock (_gate) return _revocationVersion; } }
    internal bool TryAdd(InputPacket packet) => TryAdd(packet, out _);

    internal bool TryAdd(InputPacket packet, out bool requiresWake)
    {
        lock (_gate)
        {
            requiresWake = false;
            var tail = (_head + _count) & IndexMask;
            var last = (tail - 1) & IndexMask;
            if (packet.Operation == InputOperation.Move && _count != 0 && _pending[last].Operation == InputOperation.Move)
            {
                var x = _pending[last].X + packet.X;
                var y = _pending[last].Y + packet.Y;
                if (!InputPacket.IsValidMovement(x, y)) return false;
                _pending[last] = new InputPacket(InputOperation.Move, x, y);
                return true;
            }
            if (_count == Capacity) return false;
            requiresWake = _count == 0;
            _pending[tail] = packet;
            _count++;
            return true;
        }
    }
    internal bool TryTake(out InputPacket packet)
    {
        lock (_gate) return TakeCore(out packet);
    }
    internal bool TryTake(long expectedRevocation, out InputPacket packet)
    {
        lock (_gate)
        {
            if (_revocationVersion != expectedRevocation) { packet = default; return false; }
            return TakeCore(out packet);
        }
    }
    private bool TakeCore(out InputPacket packet)
    {
        if (_count == 0) { packet = default; return false; }
        packet = _pending[_head];
        _head = (_head + 1) & IndexMask;
        _count--;
        return true;
    }
    internal void Clear() { lock (_gate) { _head = 0; _count = 0; } }

    internal void Revoke() { lock (_gate) { _head = 0; _count = 0; _revocationVersion++; } }

    internal void Clear(long expectedRevocation)
    {
        lock (_gate)
        {
            if (_revocationVersion == expectedRevocation) { _head = 0; _count = 0; }
        }
    }
}
