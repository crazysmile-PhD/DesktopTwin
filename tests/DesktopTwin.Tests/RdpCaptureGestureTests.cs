using System.Runtime.ExceptionServices;
using System.Runtime.InteropServices;
using DesktopTwin.Interop;

namespace DesktopTwin.Tests;

[Collection(WindowsDesktopTestGroup.Name)]
public sealed class RdpCaptureGestureTests
{
    [Fact]
    public void NativeObserverKeepsReceivingReleasedClicksAndDetachesFromReplacedWindows() => RunOnSta(CheckObserver);

    [Fact]
    public void MessageFilterObservesNestedRdpMouseWindowsBeforeNativePreprocessing() => RunOnSta(CheckNestedFilter);

    [Fact]
    public void PassiveObserverForwardsNonInputMessagesWithoutChangingTheGesture() => RunOnSta(() =>
    {
        using var window = new System.Windows.Forms.Control { Text = "capture" };
        var observed = new List<int>();
        using var capture = new RelativeMouseCapture(_ => throw new InvalidOperationException("Unexpected input"),
            (message, _, _) => observed.Add(message));
        capture.Observe(window.Handle, window.Handle);
        SendMessage(window.Handle, 0x201, 1, 0);
        Assert.Equal(window.Text.Length, (int)SendMessage(window.Handle, 0x000E, 0, 0));
        Assert.True(capture.HasLegacyButtons);
        SendMessage(window.Handle, 0x202, 0, 0);
        Assert.False(capture.HasLegacyButtons);
        Assert.Equal(new[] { 0x201 }, observed);
    });

    [Fact]
    public void PassiveMovesTrackAllLegacyButtonsWithoutSuppressingMessagesOrObservingGestures() => RunOnSta(() =>
    {
        using var host = new System.Windows.Forms.Control();
        using var child = new System.Windows.Forms.Control { Parent = host };
        var gestures = 0;
        var injections = 0;
        using var capture = new RelativeMouseCapture(_ => { injections++; return false; }, (_, _, _) => gestures++);
        capture.Observe(host.Handle, host.Handle);
        foreach (var button in new[] { 1, 2, 0x10, 0x20, 0x40 })
        {
            var move = System.Windows.Forms.Message.Create(child.Handle, 0x200, button, 0);
            Assert.False(capture.PreFilterMessage(ref move));
            Assert.True(capture.HasLegacyButtons);
            SendMessage(host.Handle, 0x200, 0x0C, 0);
            Assert.False(capture.HasLegacyButtons);
            SendMessage(host.Handle, 0x200, button, 0);
            Assert.True(capture.HasLegacyButtons);
            move.WParam = 0;
            Assert.False(capture.PreFilterMessage(ref move));
            Assert.False(capture.HasLegacyButtons);
        }
        Assert.Equal(0, gestures);
        Assert.Equal(0, injections);
    });

    [Fact]
    public void CachedInputLookupAllocatesNothingAndRejectsReparentedWindows() => RunOnSta(() =>
    {
        using var host = new System.Windows.Forms.Control();
        using var other = new System.Windows.Forms.Control();
        using var target = new System.Windows.Forms.Control { Parent = host, Text = "Input Capture Window" };
        using var decoy = new System.Windows.Forms.Control { Parent = host, Text = "Input Capture Window extra" };
        var expected = target.Handle;
        _ = decoy.Handle;
        var parent = host.Handle;
        try
        {
            Assert.Equal(expected, ChildSessionNativeMethods.GetRdpInputWindow(parent));
            for (var i = 0; i < 1000; i++) _ = ChildSessionNativeMethods.GetRdpInputWindow(parent);
            var before = GC.GetAllocatedBytesForCurrentThread();
            for (var i = 0; i < 10000; i++)
                if (ChildSessionNativeMethods.GetRdpInputWindow(parent) != expected)
                    throw new InvalidOperationException("The cached input window changed.");
            Assert.Equal(0, GC.GetAllocatedBytesForCurrentThread() - before);
            _ = other.Handle;
            target.Parent = other;
            Assert.Equal(IntPtr.Zero, ChildSessionNativeMethods.GetRdpInputWindow(parent));
            target.Parent = host;
            Assert.Equal(target.Handle, ChildSessionNativeMethods.GetRdpInputWindow(parent));
        }
        finally { ChildSessionNativeMethods.ClearRdpInputWindowCache(parent); }
    });

    private static void RunOnSta(Action action)
    {
        ExceptionDispatchInfo? failure = null;
        var thread = new Thread(() =>
        {
            try { action(); }
            catch (Exception error) { failure = ExceptionDispatchInfo.Capture(error); }
        }) { IsBackground = true };
        thread.SetApartmentState(ApartmentState.STA);
        thread.Start();
        Assert.True(thread.Join(TimeSpan.FromSeconds(10)), "Native gesture observation did not finish.");
        failure?.Throw();
    }

    private static void CheckNestedFilter()
    {
        var root = new System.Windows.Forms.NativeWindow();
        var child = new System.Windows.Forms.NativeWindow();
        root.CreateHandle(new System.Windows.Forms.CreateParams { Parent = (nint)(-3) });
        try
        {
            child.CreateHandle(new System.Windows.Forms.CreateParams { Parent = root.Handle, Style = 0x40000000 });
            try
            {
                var observed = new List<int>();
                using var capture = new RelativeMouseCapture(_ => false, (message, _, _) => observed.Add(message));
                capture.Observe(root.Handle, root.Handle);
                var raw = System.Windows.Forms.Message.Create(child.Handle, 0xFF, 0, 0);
                Assert.False(capture.PreFilterMessage(ref raw));
                Assert.False(capture.HasLegacyButtons);
                Assert.Empty(observed);
                foreach (var code in new[] { 0x100, 0x101, 0x104, 0x105 })
                {
                    var key = System.Windows.Forms.Message.Create(child.Handle, code, 0x11, 0);
                    Assert.False(capture.PreFilterMessage(ref key));
                }
                Assert.Equal(4, capture.ObservedKeys);
                Assert.Equal(new[] { 0x100, 0x101, 0x104, 0x105 }, observed);
                observed.Clear();
                var message = System.Windows.Forms.Message.Create(child.Handle, 0x201, 1, 0);
                Assert.False(System.Windows.Forms.Application.FilterMessage(ref message));
                Assert.Equal(new[] { 0x201 }, observed);
                Assert.True(capture.HasLegacyButtons);
                var rightDown = System.Windows.Forms.Message.Create(child.Handle, 0x204, 2, 0);
                System.Windows.Forms.Application.FilterMessage(ref rightDown);
                var leftUp = System.Windows.Forms.Message.Create(child.Handle, 0x202, 0, 0);
                System.Windows.Forms.Application.FilterMessage(ref leftUp);
                Assert.True(capture.HasLegacyButtons);
                var rightUp = System.Windows.Forms.Message.Create(child.Handle, 0x205, 0, 0);
                System.Windows.Forms.Application.FilterMessage(ref rightUp);
                Assert.False(capture.HasLegacyButtons);
                var outside = System.Windows.Forms.Message.Create(0, 0x201, 1, 0);
                Assert.False(System.Windows.Forms.Application.FilterMessage(ref outside));
                Assert.Single(observed);
                capture.Stop();
                Assert.False(System.Windows.Forms.Application.FilterMessage(ref message));
                Assert.Equal(new[] { 0x201, 0x201 }, observed);
                Assert.True(capture.HasLegacyButtons);
                capture.Detach();
                Assert.False(capture.HasLegacyButtons);
                Assert.False(System.Windows.Forms.Application.FilterMessage(ref message));
                Assert.Equal(new[] { 0x201, 0x201 }, observed);
            }
            finally { child.DestroyHandle(); }
        }
        finally { root.DestroyHandle(); }
    }

    private static void CheckObserver()
    {
        var first = new System.Windows.Forms.NativeWindow();
        var second = new System.Windows.Forms.NativeWindow();
        first.CreateHandle(new System.Windows.Forms.CreateParams { Parent = (nint)(-3) });
        try
        {
            second.CreateHandle(new System.Windows.Forms.CreateParams { Parent = (nint)(-3) });
            try
            {
                var observed = new List<int>();
                using var capture = new RelativeMouseCapture(_ => throw new InvalidOperationException("Unexpected injection"),
                    (message, _, _) => observed.Add(message));
                capture.Observe(first.Handle, first.Handle);
                capture.Stop();
                SendMessage(first.Handle, 0x201, 1, 0);
                SendMessage(first.Handle, 0x202, 0, 0);
                Assert.False(capture.Active);
                Assert.Equal(new[] { 0x201 }, observed);
                capture.Observe(second.Handle, second.Handle);
                SendMessage(first.Handle, 0x201, 1, 0);
                SendMessage(second.Handle, 0x104, 0x12, 0);
                Assert.Equal(new[] { 0x201, 0x104 }, observed);
                capture.Detach();
                SendMessage(second.Handle, 0x201, 1, 0);
                Assert.Equal(2, observed.Count);
            }
            finally { second.DestroyHandle(); }
        }
        finally { first.DestroyHandle(); }
    }

    [DllImport("user32.dll", CharSet = CharSet.Auto)]
    private static extern nint SendMessage(nint window, int message, nint wParam, nint lParam);
}
