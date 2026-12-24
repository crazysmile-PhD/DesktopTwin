using System.Drawing;
using DesktopTwin.View.Behaviors;

namespace DesktopTwin.Tests;

public sealed class WindowPlacementTests
{
    [Fact]
    public void SavedNegativeTopIsRestoredWithTheWholeWindowInsideTheWorkArea()
    {
        var area = new Rectangle(0, 0, 1920, 1040);
        var result = WindowPlacement.Constrain(new Rectangle(581, -59, 1280, 752), [area], true);
        Assert.Equal(new Rectangle(581, 0, 1280, 752), result);
    }

    [Theory]
    [InlineData(1)]
    [InlineData(1.5)]
    [InlineData(2)]
    public void DraggingAboveTheScreenKeepsTheTitleBarReachable(double dpi)
    {
        var area = new Rectangle(0, 0, 1920, 1040);
        var result = WindowPlacement.Constrain(new Rectangle(300, -200, 750, 500), [area], false, dpi);
        Assert.Equal(0, result.Top);
        Assert.Equal(new Size(750, 500), result.Size);
    }

    [Fact]
    public void ValidNegativeCoordinatesOnAnUpperMonitorArePreserved()
    {
        Rectangle[] areas = [new(0, 0, 1920, 1040), new(0, -1080, 1920, 1040)];
        var bounds = new Rectangle(100, -1000, 1000, 700);
        Assert.Equal(bounds, WindowPlacement.Constrain(bounds, areas, false, 1.5));
    }

    [Fact]
    public void RemovedMonitorAndOversizedHighDpiWindowAreRecovered()
    {
        var area = new Rectangle(-1280, 100, 1280, 680);
        var result = WindowPlacement.Constrain(new Rectangle(3000, -500, 2560, 1504), [area], true, 2);
        Assert.Equal(area, result);
    }

    [Fact]
    public void SnapRectangleIsNotResizedWhenItsTitleBarIsReachable()
    {
        var area = new Rectangle(0, 0, 1920, 1040);
        var bounds = new Rectangle(960, 0, 960, 1040);
        Assert.Equal(bounds, WindowPlacement.Constrain(bounds, [area], false));
    }

    [Fact]
    public void RestorePrefersLargestOverlapThenNearestMonitorThenOriginalOrder()
    {
        var left = new Rectangle(0, 0, 200, 100);
        var right = new Rectangle(300, 0, 200, 100);
        var between = new Rectangle(230, 20, 40, 40);
        Assert.Equal(between, WindowPlacement.Constrain(between, [], true));
        Assert.Equal(160, WindowPlacement.Constrain(between, [right, left], true).Left);
        Assert.Equal(300, WindowPlacement.Constrain(between with { Width = 120 }, [left, right], true).Left);
        Assert.Equal(300, WindowPlacement.Constrain(between with { X = 250 }, [right, left], true).Left);
        Assert.Equal(160, WindowPlacement.Constrain(between with { X = 250 }, [left, right], true).Left);
    }

    [Fact]
    public void RepeatedDragAndCorrectionUseNoTemporaryCollections()
    {
        Rectangle[] areas = [new(0, 0, 1920, 1040), new(1920, 0, 1920, 1040)];
        var bounds = new Rectangle(2000, -100, 750, 500);
        var corrected = WindowPlacement.Constrain(bounds, areas, false);
        Assert.Equal(new Rectangle(2000, 0, 750, 500), corrected);

        var before = GC.GetAllocatedBytesForCurrentThread();
        for (var i = 0; i < 10_000; i++)
        {
            corrected = WindowPlacement.Constrain(bounds, areas, false);
            corrected = WindowPlacement.Constrain(corrected, areas, false);
        }
        var allocated = GC.GetAllocatedBytesForCurrentThread() - before;
        Assert.Equal(new Rectangle(2000, 0, 750, 500), corrected);
        Assert.Equal(0, allocated);
    }
}
