using System;
using System.Drawing;

namespace DesktopTwin.Input;

internal sealed class RawMouseDeltas(Func<bool, Size> displaySize)
{
    private (nint Device, Size Display, bool Virtual, int X, int Y)? _last;
    internal (int X, int Y) Read(nint device, ushort flags, int x, int y)
    {
        if ((flags & 1) == 0) { _last = null; return (x, y); }
        var virtualDesktop = (flags & 2) != 0;
        var size = displaySize(virtualDesktop);
        if (size.Width < 1 || size.Height < 1 || x is < 0 or > 65535 || y is < 0 or > 65535)
        { _last = null; return (0, 0); }
        var pointX = (int)((long)x * (size.Width - 1) / 65535);
        var pointY = (int)((long)y * (size.Height - 1) / 65535);
        var delta = _last is { } last && last.Device == device && last.Display == size && last.Virtual == virtualDesktop
            ? (pointX - last.X, pointY - last.Y) : (0, 0);
        _last = (device, size, virtualDesktop, pointX, pointY);
        return delta;
    }
    internal void Reset() => _last = null;
}
