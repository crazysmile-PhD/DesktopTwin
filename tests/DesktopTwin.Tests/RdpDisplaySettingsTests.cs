using DesktopTwin.Interop;

namespace DesktopTwin.Tests;

public sealed class RdpDisplaySettingsTests
{
    [Theory]
    [InlineData(954, 1005, 1, 954, 1005, 100)]
    [InlineData(954, 650, 1.5, 1430, 975, 150)]
    [InlineData(1274, 717, 1.5, 1910, 1075, 150)]
    [InlineData(1274, 717, 1.25, 1592, 896, 125)]
    [InlineData(1281, 721, 1, 1280, 721, 100)]
    [InlineData(750, 450, 2, 1500, 900, 200)]
    [InlineData(200, 100, 1, 640, 480, 100)]
    [InlineData(10000, 10000, 2, 7680, 4320, 200)]
    [InlineData(800, 600, double.NaN, 800, 600, 100)]
    [InlineData(800, 600, 6, 4800, 3600, 500)]
    public void RemoteResolutionUsesTheAvailablePhysicalPixelsAndLocalDpi(double width, double height,
        double dpi, int expectedWidth, int expectedHeight, uint expectedScale)
    {
        var settings = RdpDisplaySettings.FromViewport(width, height, dpi);
        Assert.Equal(expectedWidth, settings.DesktopSize.Width);
        Assert.Equal(expectedHeight, settings.DesktopSize.Height);
        Assert.Equal(expectedScale, settings.ScaleFactor);
        Assert.Equal(expectedScale, RdpDisplaySettings.GetScaleFactor(dpi));
        Assert.InRange(settings.PhysicalWidth, 10u, 10000u);
        Assert.InRange(settings.PhysicalHeight, 10u, 10000u);
    }
}
