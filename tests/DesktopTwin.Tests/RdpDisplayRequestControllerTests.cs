using System.Drawing;
using System.Runtime.InteropServices;
using DesktopTwin.Interop;

namespace DesktopTwin.Tests;

public sealed class RdpDisplayRequestControllerTests
{
    private static readonly RdpDisplaySettings Requested = new(new Size(1280, 720), 100);

    [Fact]
    public void RejectedRequestCanRetryTheSameResolution()
    {
        var calls = 0;
        var controller = new RdpDisplayRequestController(() => true, _ =>
        {
            if (++calls == 1) throw new COMException("synthetic display rejection");
        }, new ManualSessionTime());
        Assert.Throws<COMException>(() => controller.Request(Requested, null));
        Assert.True(controller.Request(Requested, null));
        Assert.False(controller.Request(Requested, null));
        Assert.Equal(2, calls);
    }

    [Fact]
    public void FailedChangeCannotReuseThePreviousCachedSuccess()
    {
        var calls = 0;
        var controller = new RdpDisplayRequestController(() => true, value =>
        {
            calls++;
            if (value.ScaleFactor == 150) throw new COMException("synthetic display rejection");
        }, new ManualSessionTime());
        Assert.True(controller.Request(Requested, Requested.DesktopSize));
        Assert.Throws<COMException>(() => controller.Request(Requested with { ScaleFactor = 150 }, Requested.DesktopSize));
        Assert.True(controller.Request(Requested, Requested.DesktopSize));
        Assert.Equal(3, calls);
    }

    [Fact]
    public void UnconfirmedRequestCoalescesOnlyUntilItsDeadline()
    {
        var time = new ManualSessionTime();
        var calls = new List<RdpDisplaySettings>();
        var controller = new RdpDisplayRequestController(() => true, calls.Add, time);
        Assert.True(controller.Request(Requested, new Size(1920, 1080)));
        time.Advance(TimeSpan.FromMilliseconds(1999));
        Assert.False(controller.Request(Requested, null));
        time.Advance(TimeSpan.FromMilliseconds(1));
        Assert.True(controller.Request(Requested, new Size(1920, 1080)));
        Assert.Equal(2, calls.Count);
    }

    [Fact]
    public void ConfirmedSizeCoalescesUntilTheDesktopChangesOrTheConnectionResets()
    {
        var time = new ManualSessionTime();
        var calls = new List<RdpDisplaySettings>();
        var controller = new RdpDisplayRequestController(() => true, calls.Add, time);
        Assert.True(controller.Request(Requested, null));
        time.Advance(TimeSpan.FromMinutes(1));
        Assert.False(controller.Request(Requested, Requested.DesktopSize));
        Assert.True(controller.Request(Requested, new Size(1920, 1080)));
        controller.Reset();
        Assert.True(controller.Request(Requested, Requested.DesktopSize));
        Assert.True(controller.Request(Requested with { ScaleFactor = 150 }, Requested.DesktopSize));
        Assert.Equal(4, calls.Count);
    }

    [Fact]
    public void DuplicateResizeEventsSkipConnectionProbesWhilePendingAndAfterConfirmation()
    {
        var time = new ManualSessionTime();
        var probes = 0;
        var calls = new List<RdpDisplaySettings>();
        var controller = new RdpDisplayRequestController(() => { probes++; return true; }, calls.Add, time);

        Assert.True(controller.Request(Requested, null));
        for (var i = 0; i < 500; i++) Assert.False(controller.Request(Requested, null));
        time.Advance(TimeSpan.FromMinutes(1));
        for (var i = 0; i < 500; i++) Assert.False(controller.Request(Requested, Requested.DesktopSize));
        Assert.Equal(1, probes);
        Assert.Equal(Requested, Assert.Single(calls));

        Assert.True(controller.Request(Requested with { ScaleFactor = 150 }, Requested.DesktopSize));
        Assert.Equal(2, probes);
        Assert.Equal(2, calls.Count);
    }

    [Fact]
    public void SizeReversalDuringCoalescingRestoresConfirmationWithoutResubmitting()
    {
        var time = new ManualSessionTime();
        var calls = new List<RdpDisplaySettings>();
        var controller = new RdpDisplayRequestController(() => true, calls.Add, time);
        var previous = new Size(1920, 1080);
        Assert.True(controller.Request(Requested, previous));
        Assert.False(controller.NeedsConfirmation(Requested, Requested.DesktopSize));
        time.Advance(TimeSpan.FromMilliseconds(300));
        Assert.False(controller.Request(Requested, previous));
        Assert.True(controller.NeedsConfirmation(Requested, previous));
        Assert.Equal(Requested, Assert.Single(calls));
        controller.Reset();
        Assert.False(controller.NeedsConfirmation(Requested, previous));
    }

    [Fact]
    public void DisconnectedRequestDoesNotPreventRetryAtTheSameSize()
    {
        var connected = false;
        var calls = new List<RdpDisplaySettings>();
        var controller = new RdpDisplayRequestController(() => connected, calls.Add, new ManualSessionTime());

        Assert.False(controller.Request(Requested, null));
        Assert.Empty(calls);
        connected = true;
        Assert.True(controller.Request(Requested, null));
        Assert.Equal(Requested, Assert.Single(calls));
    }
}
