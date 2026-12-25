using System.Reflection;
using System.Runtime.ExceptionServices;
using System.Runtime.InteropServices;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Forms.Integration;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Threading;
using DesktopTwin.Interop;
using DesktopTwin.View;
using DesktopTwin.View.Behaviors;
using DesktopTwin.Models;
using Microsoft.Xaml.Behaviors;

namespace DesktopTwin.Tests;

[Collection(WindowsDesktopTestGroup.Name)]
public sealed class DesktopViewportTests
{
    [Theory]
    [InlineData(300)]
    [InlineData(6000)]
    public void RepeatedChangesPostOneOperationAndWaitForTheLastChange(int milliseconds) => RunOnSta(() =>
    {
        var dispatcher = Dispatcher.CurrentDispatcher;
        var time = new ManualSessionTime();
        var delay = TimeSpan.FromMilliseconds(milliseconds);
        var calls = 0;
        var posted = 0;
        var aborted = 0;
        var timer = new DispatcherDebounce(dispatcher, delay, () => calls++, time);
        dispatcher.Hooks.OperationPosted += (_, _) => posted++;
        dispatcher.Hooks.OperationAborted += (_, _) => aborted++;

        timer.Queue();
        time.Advance(delay - TimeSpan.FromMilliseconds(1));
        for (var i = 0; i < 999; i++) timer.Queue();
        Assert.Equal(1, posted);
        Assert.Equal(0, aborted);

        time.Advance(TimeSpan.FromMilliseconds(1));
        timer.Tick();
        Assert.Equal(0, calls);
        time.Advance(delay - TimeSpan.FromMilliseconds(1));
        timer.Tick();
        Assert.Equal(1, calls);

        timer.Queue();
        timer.Stop();
        time.Advance(delay);
        timer.Tick();
        Assert.Equal(1, calls);
    });

    [Theory]
    [InlineData(960, 1000, 16, 9, 960, 540, 0, 230)]
    [InlineData(2560, 1080, 16, 9, 1920, 1080, 320, 0)]
    [InlineData(960, 1000, 16, 10, 960, 600, 0, 200)]
    [InlineData(640, 960, 4, 3, 640, 480, 0, 240)]
    [InlineData(960, 1000, 9, 16, 562.5, 1000, 198.75, 0)]
    [InlineData(1920, 1080, 16, 9, 1920, 1080, 0, 0)]
    [InlineData(0, 1000, 16, 9, 0, 0, 0, 500)]
    [InlineData(960, 0, 16, 9, 0, 0, 480, 0)]
    public void DesktopFitsWithoutStretchingOrCropping(double width, double height,
        double ratioWidth, double ratioHeight, double expectedWidth, double expectedHeight,
        double expectedX, double expectedY) => RunOnSta(() =>
    {
        var child = new Border();
        var viewport = new DesktopViewport { Child = child, AspectRatio = ratioWidth / ratioHeight };
        var size = new Size(width, height);
        viewport.Measure(size);
        viewport.Arrange(new Rect(size));

        AssertClose(expectedWidth, child.ActualWidth);
        AssertClose(expectedHeight, child.ActualHeight);
        var origin = child.TranslatePoint(new Point(), viewport);
        AssertClose(expectedX, origin.X);
        AssertClose(expectedY, origin.Y);
        Assert.Equal(size, viewport.RenderSize);
    });

    [Fact]
    public void TitleBarRespectsCollapseOrderMarginsAndChangingChildren() => RunOnSta(() =>
    {
        var panel = new StackPanel();
        var behavior = new ResponsiveTitleBarBehavior();
        Interaction.GetBehaviors(panel).Add(behavior);
        var last = new Border { Width = 50 };
        var first = new Border { Width = 20, Margin = new Thickness(5) };
        var second = new Border { Width = 30 };
        ResponsiveTitleBarBehavior.SetCollapseOrder(last, 2);
        ResponsiveTitleBarBehavior.SetCollapseOrder(first, 1);
        ResponsiveTitleBarBehavior.SetCollapseOrder(second, 1);
        panel.Children.Add(last);
        panel.Children.Add(first);
        panel.Children.Add(second);
        panel.Children.Add(new Border { Width = 40 });

        behavior.ApplyAvailableWidth(140);
        Assert.Equal(Visibility.Collapsed, first.Visibility);
        Assert.Equal(Visibility.Visible, second.Visibility);
        Assert.Equal(Visibility.Visible, last.Visibility);
        behavior.ApplyAvailableWidth(90);
        Assert.Equal(Visibility.Collapsed, second.Visibility);
        Assert.Equal(Visibility.Visible, last.Visibility);
        behavior.ApplyAvailableWidth(35);
        Assert.Equal(Visibility.Collapsed, last.Visibility);
        Assert.True(panel.ClipToBounds);
        Assert.Equal(35, panel.MaxWidth);

        panel.Children.Remove(first);
        panel.Children.Add(new Border { Width = 10 });
        behavior.ApplyAvailableWidth(129);
        Assert.False(panel.ClipToBounds);
        Assert.Equal(double.PositiveInfinity, panel.MaxWidth);
        Assert.Equal(Visibility.Collapsed, second.Visibility);
        Assert.Equal(Visibility.Visible, last.Visibility);
        behavior.ApplyAvailableWidth(130);
        Assert.Equal(Visibility.Visible, second.Visibility);
    });

    [Fact]
    public void ResizeAndResolutionChangesPreserveWindowPlacement() => RunOnSta(() =>
    {
        var child = new Border();
        var viewport = new DesktopViewport { Child = child };
        using var fixture = new WindowFixture(viewport);
        fixture.Window.Width = 600;
        fixture.Window.Height = 700;
        DrainDispatcher();
        var left = fixture.Window.Left;
        var top = fixture.Window.Top;

        AssertClose(600, fixture.Window.ActualWidth);
        AssertClose(700, fixture.Window.ActualHeight);
        AssertClose(600, child.ActualWidth);
        AssertClose(337.5, child.ActualHeight);

        viewport.AspectRatio = 4d / 3d;
        DrainDispatcher();
        AssertClose(600, child.ActualWidth);
        AssertClose(450, child.ActualHeight);
        AssertClose(600, fixture.Window.ActualWidth);
        AssertClose(700, fixture.Window.ActualHeight);
        AssertClose(left, fixture.Window.Left);
        AssertClose(top, fixture.Window.Top);

        viewport.Visibility = Visibility.Collapsed;
        DrainDispatcher();
        viewport.Visibility = Visibility.Visible;
        fixture.Window.Width = 800;
        fixture.Window.Height = 500;
        DrainDispatcher();
        AssertClose(2000d / 3d, child.ActualWidth);
        AssertClose(500, child.ActualHeight);
        AssertClose(800, fixture.Window.ActualWidth);
        AssertClose(500, fixture.Window.ActualHeight);
    });

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void OnlyUnattendedConnectionsSuppressNativeCredentialPromptsOnEveryHost(bool unattended) => RunOnSta(() =>
    {
        using var container = new RdpControlContainer(
            unattended ? new RdpActiveXHost(suppressCredentialPrompts: true) : new RdpActiveXHost());
        using var host = new WindowsFormsHost { Child = container };
        using var fixture = new WindowFixture(host);
        for (var attempt = 0; attempt < 2; attempt++)
        {
            var current = Assert.IsType<RdpActiveXHost>(container.PrepareHost());
            var ocx = current.GetOcx();
            Assert.NotNull(ocx);
            var client = (RdpActiveXHost.IMsRdpClientNonScriptable5)ocx;
            foreach (var initial in new[] { false, true })
            {
                client.put_AllowPromptingForCredentials(initial);
                Assert.Equal(initial, client.get_AllowPromptingForCredentials());
                current.ApplyCredentialPromptPolicy();
                Assert.Equal(initial && !unattended, client.get_AllowPromptingForCredentials());
                Assert.Equal(0, current.ConnectedState);
            }
        }
    });

    [Fact]
    public void ReconnectReplacesOnlyTheOcxAndDropsEventsFromRetiredControls() => RunOnSta(() =>
    {
        using var container = new RdpControlContainer(new RdpActiveXHost());
        using var host = new WindowsFormsHost { Child = container };
        using var fixture = new WindowFixture(host);
        var original = container.Host;
        Assert.Same(original, container.PrepareHost());
        container.SetSmartSizing(false);
        container.SetAudioMuted(true);
        container.SetSendSystemShortcutsToRemote(false);
        container.SetInputBlocked(true);
        var changes = 0;
        var states = 0;
        var failures = 0;
        container.DesktopSizeChanged += (_, _) => changes++;
        container.ConnectionStateChanged += (_, _) => states++;
        container.ConnectionFailed += (_, _) => failures++;

        const BindingFlags flags = BindingFlags.Instance | BindingFlags.NonPublic;
        static object Read(RdpActiveXHost client, string field) =>
            typeof(RdpActiveXHost).GetField(field, flags)!.GetValue(client)!;
        static void Notify(object sink, int width)
        {
            sink.GetType().GetMethod("OnConnecting")!.Invoke(sink, null);
            sink.GetType().GetMethod("OnRemoteDesktopSizeChange")!.Invoke(sink, [width, 720]);
            sink.GetType().GetMethod("OnFatalError")!.Invoke(sink, [1]);
        }

        for (var i = 0; i < 3; i++)
        {
            var old = container.Host;
            var staleSink = Read(old, "_eventSink");
            if (i == 1) fixture.Window.Hide();
            var next = Assert.IsType<RdpActiveXHost>(container.PrepareHost());
            Assert.True(old.IsDisposed);
            Assert.NotSame(old, next);
            Assert.True(next.IsHandleCreated);
            Assert.Equal(0, container.ConnectedState);
            Assert.Same(next, Assert.Single(container.Controls.Cast<System.Windows.Forms.Control>()));
            Assert.Null(next.ReportedDesktopSize);
            Assert.False(next.LoginComplete);
            Assert.False((bool)Read(next, "_smartSizingEnabled"));
            Assert.False((bool)Read(next, "_sendSystemShortcutsToRemote"));
            Assert.True((bool)Read(next, "_audioMuted"));
            Assert.True((bool)Read(next, "_inputBlocked"));
            Notify(staleSink, 1600);
            Notify(Read(next, "_eventSink"), 1280);
            Assert.Equal(i + 1, changes);
            Assert.Equal(i + 1, states);
            Assert.Equal(i + 1, failures);
            Assert.Equal(new System.Drawing.Size(1280, 720), next.ReportedDesktopSize);
            if (i == 1) fixture.Window.Show();
            DrainDispatcher();
            Assert.Equal(container.ClientSize, next.ClientSize);
        }
        host.Child = null;
        container.Dispose();
        Assert.True(container.Host.IsDisposed);
        Assert.Throws<ObjectDisposedException>(() => container.PrepareHost());
    });

    [Fact]
    public void ConfirmedDesktopReachesTheNativeWindowWithoutLosingAnEdgePixel() => RunOnSta(() =>
    {
        using var rdp = new RdpActiveXHost();
        using var container = new RdpControlContainer(rdp);
        using var host = new WindowsFormsHost { Child = container };
        var viewport = new DesktopViewport { Child = host };
        using var fixture = new WindowFixture(new Canvas { Children = { viewport } });
        var dpi = VisualTreeHelper.GetDpi(viewport);
        foreach (var desktop in new[] { new System.Drawing.Size(1018, 697), new System.Drawing.Size(1280, 720) })
        {
            viewport.Width = desktop.Width / dpi.DpiScaleX;
            viewport.Height = desktop.Height / dpi.DpiScaleY;
            viewport.AspectRatio = (double)desktop.Width / desktop.Height;
            viewport.ReportedDesktopSize = desktop;
            DrainDispatcher();
            Assert.Equal(desktop, rdp.ClientSize);
            Assert.Equal(desktop, container.ClientSize);
            Assert.True(WindowNativeMethods.TryGetWindowRect(rdp.Handle, out var bounds));
            Assert.Equal(desktop.Width, bounds.Right - bounds.Left);
            Assert.Equal(desktop.Height, bounds.Bottom - bounds.Top);
            Assert.Equal(0, rdp.ConnectedState);
        }
        host.Child = null;
    });

    [Fact]
    public void FixedDesktopFitsAndCentersAcrossWindowSizesAndFractionalDpi() => RunOnSta(() =>
    {
        var desktop = new System.Drawing.Size(1920, 1080);
        foreach (var scale in new[] { 1, 1.25, 1.5, 1.75, 2 })
        {
            using var rdp = new RdpActiveXHost();
            using var container = new RdpControlContainer(rdp);
            using var host = new WindowsFormsHost { Child = container };
            var viewport = new DesktopViewport { Child = host, ReportedDesktopSize = desktop };
            VisualTreeHelper.SetRootDpi(viewport, new DpiScale(scale, scale));
            foreach (var (size, fitted) in new[]
            {
                (new Size(960, 721), new Rect(0, 90.5, 960, 540)),
                (new Size(1280, 720), new Rect(0, 0, 1280, 720)),
                (new Size(1019, 540), new Rect(29.5, 0, 960, 540)),
                (new Size(960, 721), new Rect(0, 90.5, 960, 540))
            })
            {
                viewport.Measure(size);
                viewport.Arrange(new Rect(size));
                var pixels = new System.Drawing.Size((int)(fitted.Width * scale), (int)(fitted.Height * scale));
                Assert.Equal(desktop, viewport.ReportedDesktopSize);
                Assert.Equal(fitted.Location, host.TranslatePoint(new Point(), viewport));
                Assert.Equal(fitted.Size, host.RenderSize);
                Assert.Equal(pixels, container.ClientSize);
                Assert.Equal(pixels, rdp.ClientSize);
                Assert.Equal(0, rdp.ConnectedState);
            }
            host.Child = null;
        }
    });

    [Fact]
    public void SameLogicalWindowUpdatesNativeBoundsOnEveryDpiTransition() => RunOnSta(() =>
    {
        using var rdp = new RdpActiveXHost();
        using var container = new RdpControlContainer(rdp);
        using var host = new WindowsFormsHost { Child = container };
        var desktop = new System.Drawing.Size(1920, 1080);
        var viewport = new DesktopViewport { Child = host, ReportedDesktopSize = desktop };
        var size = new Size(1280, 720);
        foreach (var scale in new[] { 1, 1.5, 1.25, 2, 1.75, 1 })
        {
            VisualTreeHelper.SetRootDpi(viewport, new DpiScale(scale, scale));
            var pixels = new System.Drawing.Size((int)(1280 * scale), (int)(720 * scale));
            viewport.Measure(size);
            viewport.Arrange(new Rect(size));
            Assert.Equal(desktop, viewport.ReportedDesktopSize);
            Assert.Equal(pixels, rdp.ClientSize);
            Assert.Equal(pixels, container.ClientSize);
            Assert.Equal(size, host.RenderSize);
        }
        host.Child = null;
    });

    [Fact]
    public void UnconfirmedOrMismatchedDesktopStillFitsAndCenters() => RunOnSta(() =>
    {
        var child = new Border();
        var viewport = new DesktopViewport { Child = child, AspectRatio = 16d / 9d };
        var size = new Size(960, 720);
        foreach (var desktop in new System.Drawing.Size?[] { null, new(1920, 1080), new(640, 360), null })
        {
            viewport.ReportedDesktopSize = desktop;
            viewport.Measure(size);
            viewport.Arrange(new Rect(size));
            Assert.Equal(new Size(960, 540), child.RenderSize);
            Assert.Equal(new Point(0, 90), child.TranslatePoint(new Point(), viewport));
        }
    });

    [Fact]
    public void NativeRdpControlReceivesTheFittedRectangleWithoutConnecting() => RunOnSta(() =>
    {
        using var rdp = new RdpActiveXHost();
        rdp.Size = new System.Drawing.Size(1920, 1080);
        using var container = new RdpControlContainer(rdp);
        using var host = new WindowsFormsHost { Child = container };
        var viewport = new DesktopViewport { Child = host };
        using var fixture = new WindowFixture(viewport);

        foreach (var size in new[] { new Size(600, 700), new Size(800, 400), new Size(640, 360) })
        {
            fixture.Window.Width = size.Width;
            fixture.Window.Height = size.Height;
            DrainDispatcher();

            Assert.True(WindowNativeMethods.TryGetWindowRect(rdp.Handle, out var bounds));
            var topLeft = host.PointToScreen(new Point());
            var bottomRight = host.PointToScreen(new Point(host.ActualWidth, host.ActualHeight));
            Assert.InRange(Math.Abs(bounds.Left - topLeft.X), 0, 1);
            Assert.InRange(Math.Abs(bounds.Top - topLeft.Y), 0, 1);
            Assert.InRange(Math.Abs(bounds.Right - bottomRight.X), 0, 1);
            Assert.InRange(Math.Abs(bounds.Bottom - bottomRight.Y), 0, 1);
            Assert.InRange(Math.Abs((bounds.Right - bounds.Left) / viewport.AspectRatio
                - (bounds.Bottom - bounds.Top)), 0, 1);
            Assert.Equal(0, rdp.ConnectedState);
        }

        host.Child = null;
    });

    [Fact]
    public void NativeControlKeepsItsOriginAndBoundsAcrossAspectAndInternalSizeChanges() => RunOnSta(() =>
    {
        using var rdp = new RdpActiveXHost();
        using var container = new RdpControlContainer(rdp);
        using var host = new WindowsFormsHost { Child = container };
        var viewport = new DesktopViewport { Child = host };
        using var fixture = new WindowFixture(viewport);
        foreach (var ratio in new[] { 954d / 997, 1198d / 643, 1920d / 1080, 954d / 997, 1920d / 1080 })
        {
            viewport.AspectRatio = ratio;
            fixture.Window.Width = 900;
            fixture.Window.Height = 640;
            DrainDispatcher();
            rdp.Bounds = new System.Drawing.Rectangle(50, 0, 700, 500);
            DrainDispatcher();
            Assert.Equal(System.Drawing.Point.Empty, rdp.Location);
            Assert.Equal(container.ClientRectangle, rdp.Bounds);
            Assert.True(WindowNativeMethods.TryGetWindowRect(rdp.Handle, out var bounds));
            var expectedOrigin = host.PointToScreen(new Point());
            var expectedEnd = host.PointToScreen(new Point(host.ActualWidth, host.ActualHeight));
            Assert.InRange(Math.Abs(bounds.Left - expectedOrigin.X), 0, 1);
            Assert.InRange(Math.Abs(bounds.Top - expectedOrigin.Y), 0, 1);
            Assert.InRange(Math.Abs(bounds.Right - expectedEnd.X), 0, 1);
            Assert.InRange(Math.Abs(bounds.Bottom - expectedEnd.Y), 0, 1);
            Assert.Equal(0, rdp.ConnectedState);
        }
        host.Child = null;
    });

    [Fact]
    public void StartupRestoresSavedPositionFitsTheWorkAreaAndConstrainsDragging() => RunOnSta(() =>
    {
        var grid = new Grid();
        var area = System.Windows.Forms.Screen.PrimaryScreen!.WorkingArea;
        var savedTop = area.Top - 59;
        var savedLeft = area.Left + Math.Min(300, area.Width / 4);
        var behavior = new WindowResizeBehavior
        {
            TargetWidth = 1280, AspectRatio = 16d / 9d,
            NormalWindowPosition = new WindowPosition(savedLeft, savedTop)
        };
        Interaction.GetBehaviors(grid).Add(behavior);
        using var fixture = new WindowFixture(grid, ResizeMode.CanResize);
        var handle = new WindowInteropHelper(fixture.Window).Handle;
        Assert.True(WindowNativeMethods.TryGetWindowRect(handle, out var restored));
        Assert.True(restored.Top >= area.Top);
        Assert.True(restored.Left >= area.Left);
        Assert.True(restored.Right <= area.Right + 1);
        Assert.True(restored.Bottom <= area.Bottom + 1);
        Assert.Equal(restored.Left, behavior.NormalWindowPosition!.Left);
        Assert.Equal(restored.Top, behavior.NormalWindowPosition.Top);

        var proposed = new WindowNativeMethods.NativeRect
        {
            Left = restored.Left, Top = area.Top - 200,
            Right = restored.Right, Bottom = area.Top - 200 + restored.Bottom - restored.Top
        };
        var pointer = Marshal.AllocHGlobal(Marshal.SizeOf<WindowNativeMethods.NativeRect>());
        try
        {
            Marshal.StructureToPtr(proposed, pointer, false);
            Assert.Equal((nint)1, SendMessage(handle, 0x0216, 0, pointer));
            var constrained = Marshal.PtrToStructure<WindowNativeMethods.NativeRect>(pointer);
            Assert.Equal(area.Top, constrained.Top);
            Assert.Equal(proposed.Bottom - proposed.Top, constrained.Bottom - constrained.Top);
        }
        finally { Marshal.FreeHGlobal(pointer); }
    });

    [DllImport("user32.dll", CharSet = CharSet.Auto)]
    private static extern nint SendMessage(nint hwnd, int message, nint wParam, nint lParam);

    private static void AssertClose(double expected, double actual) =>
        Assert.InRange(Math.Abs(expected - actual), 0, 0.01);

    private static void DrainDispatcher()
    {
        var frame = new DispatcherFrame();
        Dispatcher.CurrentDispatcher.BeginInvoke(DispatcherPriority.ApplicationIdle,
            new Action(() => frame.Continue = false));
        Dispatcher.PushFrame(frame);
    }

    private static void RunOnSta(Action action)
    {
        ExceptionDispatchInfo? failure = null;
        var thread = new Thread(() =>
        {
            try { action(); }
            catch (Exception exception) { failure = ExceptionDispatchInfo.Capture(exception); }
            finally { Dispatcher.CurrentDispatcher.InvokeShutdown(); }
        }) { IsBackground = true };
        thread.SetApartmentState(ApartmentState.STA);
        thread.Start();
        Assert.True(thread.Join(TimeSpan.FromSeconds(30)), "WPF layout test did not complete.");
        failure?.Throw();
    }

    private sealed class WindowFixture : IDisposable
    {
        internal Window Window { get; }

        internal WindowFixture(UIElement content, ResizeMode resizeMode = ResizeMode.NoResize)
        {
            Window = new Window
            {
                Width = 640, Height = 420, Left = 20, Top = 20,
                WindowStyle = WindowStyle.None, ResizeMode = resizeMode,
                ShowActivated = false, ShowInTaskbar = false, Opacity = 0, Content = content
            };
            Window.Show();
            DrainDispatcher();
        }

        public void Dispose() => Window.Close();
    }
}
