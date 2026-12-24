using System.Drawing;
using System.Runtime.InteropServices;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Interop;
using System.Windows.Threading;
using DesktopTwin.Interop;
using DesktopTwin.Models;
using DesktopTwin.Tests;
using DesktopTwin.View;
using DesktopTwin.ViewModel;

internal static class FullscreenWindowProbe
{
    private static readonly System.Drawing.Size FixedDesktop = new(7680, 4320);

    internal static int Run(bool smallWindow)
    {
        var application = new System.Windows.Application { ShutdownMode = ShutdownMode.OnExplicitShutdown };
        application.Resources.MergedDictionaries.Add(new Wpf.Ui.Markup.ThemesDictionary { Theme = Wpf.Ui.Appearance.ApplicationTheme.Dark });
        application.Resources.MergedDictionaries.Add(new Wpf.Ui.Markup.ControlsDictionary());
        application.Resources["BooleanToVisibilityConverter"] = new BooleanToVisibilityConverter();
        application.Resources["BooleanToVisibilityRevertConverter"] = new DesktopTwin.View.Converters.BooleanToVisibilityRevertConverter();
        try
        {
            CheckRoundTrip(smallWindow);
            Console.WriteLine("PASS: fixed resolution, bottom-right resize, fullscreen bounds, placement and restore; Connected=0.");
            return 0;
        }
        finally { application.Shutdown(); }
    }

    private static void CheckRoundTrip(bool smallWindow)
    {
        using var rig = new SessionTestRig();
        var area = System.Windows.Forms.Screen.PrimaryScreen!.WorkingArea;
        rig.Settings.Update(settings => settings with
        {
            Session = settings.Session with { DesktopWidth = FixedDesktop.Width, DesktopHeight = FixedDesktop.Height },
            Window = settings.Window with
            {
                SmallWindowMode = smallWindow,
                NormalPosition = new WindowPosition(area.Left + 30, area.Top + 40),
                SmallPosition = new WindowPosition(area.Left + 60, area.Top + 70)
            }
        });
        rig.Service.SetSmartSizing(false);
        var viewModel = new MainWindowViewModel(rig.Service, rig.Settings);
        var window = new MainWindow(rig.Service, rig.Settings, viewModel)
        {
            ShowActivated = false, ShowInTaskbar = false, Opacity = 0,
            WindowStartupLocation = WindowStartupLocation.Manual
        };
        try
        {
            window.Show();
            viewModel.IsConnectionPromptVisible = false;
            Drain();
            window.MaxWidth = Math.Max(window.Width, 1300);
            window.MaxHeight = Math.Max(window.Height, 900);
            var maxWidth = window.MaxWidth;
            var maxHeight = window.MaxHeight;
            var before = GetBounds(window);
            var positions = rig.Settings.Current.Window;
            CheckCornerResize(window, rig, before);
            window.EnterFullscreen();
            window.EnterFullscreen();
            PumpPlacementTimer();
            CheckFullscreen(window);
            Require(!rig.View.Client.SmartSizing, "Fullscreen overrode the selected 1:1 scaling.");
            Require(!window.Topmost, "Disconnected fullscreen forced topmost.");
            CheckPositions(rig, positions);

            window.Hide();
            Drain();
            CheckPositions(rig, positions);
            Require(!window.FullscreenBarPopup.IsOpen, "Hidden fullscreen left its toolbar visible.");
            window.Show();
            Drain();
            CheckFullscreen(window);
            window.WindowState = WindowState.Minimized;
            Drain();
            Require(!window.FullscreenBarPopup.IsOpen, "Minimized fullscreen left its toolbar visible.");
            window.WindowState = WindowState.Normal;
            Drain();
            CheckFullscreen(window);
            window.WindowState = WindowState.Maximized;
            Drain();
            CheckFullscreen(window);
            Require(window.WindowState == WindowState.Normal, "Maximizing fullscreen left it limited to the work area.");

            foreach (var screen in System.Windows.Forms.Screen.AllScreens)
            {
                WindowNativeMethods.SetWindowBounds(new WindowInteropHelper(window).Handle,
                    screen.Bounds.Left + 20, screen.Bounds.Top + 20, 640, 480);
                Drain();
                CheckFullscreen(window);
            }
            CheckPositions(rig, positions);

            rig.Service.SetSmartSizing(true);
            rig.Service.SetTopmost(true);
            Drain();
            Require(window.Topmost, "Fullscreen did not follow the explicit topmost setting.");
            window.ExitFullscreen();
            window.ExitFullscreen();
            Drain();
            Require(GetBounds(window) == before, $"Restore changed window bounds: {before} -> {GetBounds(window)}.");
            Require(rig.Service.DesktopSize == FixedDesktop,
                "Fullscreen changed the selected desktop resolution.");
            Require(window.MaxWidth == maxWidth && window.MaxHeight == maxHeight
                && window.MinWidth == 415 && window.MinHeight == 120,
                "Fullscreen did not restore the original size constraints.");
            Require(rig.View.Client.SmartSizing, "Leaving fullscreen undid a newer scaling choice.");
            CheckPositions(rig, positions);

            window.WindowState = WindowState.Maximized;
            Drain();
            CheckFullscreen(window);
            Require(window.Topmost, "Entering fullscreen overrode the explicit topmost setting.");
            window.AllowClose = true;
            window.Close();
            PumpPlacementTimer();
            CheckPositions(rig, positions);
            Require(!window.FullscreenBarPopup.IsOpen, "Closed fullscreen reopened its toolbar.");
            Require(window.RdpHost.ConnectedState == 0 && rig.View.Client.Connections.Count == 0,
                "Probe unexpectedly connected a child session.");
            Console.WriteLine($"SmallWindow={smallWindow}; NormalBounds={before}; Screens={System.Windows.Forms.Screen.AllScreens.Length}.");
        }
        finally
        {
            window.AllowClose = true;
            window.Close();
        }
    }

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern nint SendMessage(nint hwnd, int message, nint wParam, nint lParam);

    private static void CheckCornerResize(MainWindow window, SessionTestRig rig, Rectangle before)
    {
        const int wmNcHitTest = 0x0084, htBottomRight = 17;
        var handle = new WindowInteropHelper(window).Handle;
        var corner = ((before.Bottom - 2) << 16) | ((before.Right - 2) & 0xffff);
        var hit = SendMessage(handle, wmNcHitTest, 0, corner);
        Require(hit == htBottomRight, $"Bottom-right corner returned hit test {hit}, expected HTBOTTOMRIGHT.");

        void Resize(Rectangle bounds)
        {
            WindowNativeMethods.SetWindowBounds(handle, bounds.Left, bounds.Top, bounds.Width, bounds.Height);
            Drain();
            Require(GetBounds(window) == bounds, $"Corner resize expected {bounds}, got {GetBounds(window)}.");
            Require(window.RdpViewport.IsVisible && window.RdpHost.ConnectedState == 0,
                "Expected a visible viewport with a disconnected RDP control.");
            Require(rig.Service.DesktopSize == FixedDesktop, "Resizing changed the selected desktop resolution.");
        }

        var initialSize = window.RdpHost.ClientSize;
        var delta = window.ActualWidth > window.MinWidth + 80 && window.ActualHeight > window.MinHeight + 80 ? -80 : 80;
        Resize(new Rectangle(before.Left, before.Top, before.Width + delta, before.Height + delta));
        Require(window.RdpHost.ClientSize != initialSize, "The RDP control did not follow the corner resize.");
        Resize(before);
        Require(window.RdpHost.ClientSize == initialSize, "The RDP control did not return to its original size.");
    }

    private static Rectangle GetBounds(Window window)
    {
        Require(WindowNativeMethods.TryGetWindowRect(new WindowInteropHelper(window).Handle, out var bounds),
            "Could not read native window bounds.");
        return Rectangle.FromLTRB(bounds.Left, bounds.Top, bounds.Right, bounds.Bottom);
    }

    private static void CheckFullscreen(MainWindow window)
    {
        Require(WindowNativeMethods.TryGetMonitorRect(new WindowInteropHelper(window).Handle, out var monitor),
            "Could not read native monitor bounds.");
        var expected = Rectangle.FromLTRB(monitor.Left, monitor.Top, monitor.Right, monitor.Bottom);
        Require(GetBounds(window) == expected, $"Fullscreen bounds are {GetBounds(window)}; expected {expected}.");
        Require(window.WindowStyle == WindowStyle.None && window.ResizeMode == ResizeMode.NoResize,
            "Fullscreen kept the normal window frame.");
    }

    private static void CheckPositions(SessionTestRig rig, WindowSettings expected)
    {
        Require(rig.Settings.Current.Window.NormalPosition == expected.NormalPosition
            && rig.Settings.Current.Window.SmallPosition == expected.SmallPosition,
            "Fullscreen overwrote a saved normal or small window position.");
    }

    private static void Require(bool condition, string message)
    {
        if (!condition) throw new InvalidOperationException(message);
    }

    private static void PumpPlacementTimer()
    {
        var frame = new DispatcherFrame();
        var timer = new DispatcherTimer(DispatcherPriority.ApplicationIdle)
        {
            Interval = TimeSpan.FromMilliseconds(350)
        };
        timer.Tick += (_, _) => { timer.Stop(); frame.Continue = false; };
        timer.Start();
        Dispatcher.PushFrame(frame);
        Drain();
    }

    private static void Drain() => Dispatcher.CurrentDispatcher.Invoke(() => { }, DispatcherPriority.ApplicationIdle);
}
