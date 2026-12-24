using System;
using System.Drawing;
using DesktopTwin.Models;

namespace DesktopTwin.Interop;

internal readonly record struct RdpDisplaySettings(Size DesktopSize, uint ScaleFactor)
{
    internal static uint GetScaleFactor(double dpiScale) =>
        double.IsFinite(dpiScale) ? (uint)Math.Clamp(Math.Round(dpiScale * 100), 100, 500) : 100;

    internal static RdpDisplaySettings FromViewport(double width, double height, double dpiScale)
    {
        if (!double.IsFinite(dpiScale) || dpiScale <= 0) dpiScale = 1;
        // MS-RDPEDISP 2.2.2.2.1 requires an even monitor width.
        var pixelWidth = (int)Math.Clamp(Math.BitIncrement(width * dpiScale),
            SessionSettings.MinDesktopWidth, SessionSettings.MaxDesktopWidth) & ~1;
        var pixelHeight = (int)Math.Clamp(Math.BitIncrement(height * dpiScale),
            SessionSettings.MinDesktopHeight, SessionSettings.MaxDesktopHeight);
        return new(new Size(pixelWidth, pixelHeight), GetScaleFactor(dpiScale));
    }

    internal uint PhysicalWidth => (uint)Math.Max(10, Math.Round(DesktopSize.Width * 25.4 / (96 * ScaleFactor / 100d)));
    internal uint PhysicalHeight => (uint)Math.Max(10, Math.Round(DesktopSize.Height * 25.4 / (96 * ScaleFactor / 100d)));
}
