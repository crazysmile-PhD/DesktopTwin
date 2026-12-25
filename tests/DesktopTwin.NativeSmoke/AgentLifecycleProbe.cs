using System.Diagnostics;
using System.IO;
using System.Windows;
using System.Windows.Threading;
using DesktopTwin.Tests;
using DesktopTwin.View;
using DesktopTwin.ViewModel;
using Application = System.Windows.Application;

internal static class AgentLifecycleProbe
{
    internal static int Run()
    {
        var app = new Application { ShutdownMode = ShutdownMode.OnExplicitShutdown };
        app.Resources["BooleanToVisibilityConverter"] = new System.Windows.Controls.BooleanToVisibilityConverter();
        app.Resources["BooleanToVisibilityRevertConverter"] = new DesktopTwin.View.Converters.BooleanToVisibilityRevertConverter();
        SynchronizationContext.SetSynchronizationContext(new DispatcherSynchronizationContext(app.Dispatcher));
        using var rig = new SessionTestRig();
        rig.Platform.SessionId = 17;
        var agent = new AgentSession();
        using var vm = new MainWindowViewModel(rig.Service, rig.Settings, agent);
        var window = new MainWindow(rig.Service, rig.Settings, vm);

        var first = agent.GetState(window);
        agent.ValidateExit(window, first.ExitToken, true);
        rig.Platform.SessionId = 18;
        agent.Exit(window, first.ExitToken, true);
        if (agent.GetState(window).Error is null || rig.Platform.Logoffs.Count != 0)
            throw new InvalidOperationException("Agent failed to recheck the session after the exit acknowledgement.");

        var blocked = rig.Settings.SettingsPath + ".tmp";
        Directory.CreateDirectory(blocked);
        rig.Settings.Update(s => s with { ChildSessionNoticeAccepted = true });
        var replacement = agent.GetState(window);
        agent.Exit(window, replacement.ExitToken, true);
        PumpUntil(app, window, () => !vm.IsSessionClosing);
        if (agent.GetState(window).Status != "error" || rig.Platform.Logoffs.Count != 0 || File.Exists(rig.Settings.SettingsPath))
            throw new InvalidOperationException("A save error must preserve the current child session.");

        Directory.Delete(blocked);
        agent.Exit(window, agent.GetState(window).ExitToken, true);
        PumpUntil(app, window, () => window.AllowClose);
        if (rig.Platform.Logoffs.Single() != 18 || !File.Exists(rig.Settings.SettingsPath))
            throw new InvalidOperationException("Retry did not save settings and log off the confirmed session.");
        return 0;
    }

    private static void PumpUntil(Application app, MainWindow window, Func<bool> complete)
    {
        var started = Stopwatch.StartNew();
        while (!complete())
        {
            if (started.Elapsed > TimeSpan.FromSeconds(10)) throw new TimeoutException("Agent shutdown stalled.");
            if (!window.IsEnabled || app.Windows.OfType<Window>().Any(w => w != window && w.IsVisible))
                throw new InvalidOperationException("An interactive prompt blocked agent shutdown.");
            app.Dispatcher.Invoke(() => { }, DispatcherPriority.ApplicationIdle);
            Thread.Sleep(10);
        }
    }
}
