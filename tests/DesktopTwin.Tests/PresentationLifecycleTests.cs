using System.Runtime.CompilerServices;
using System.Runtime.ExceptionServices;
using System.IO;
using System.Diagnostics;
using System.Reflection;
using System.Windows.Threading;
using DesktopTwin.Services;
using DesktopTwin.ViewModel;

namespace DesktopTwin.Tests;

[Collection(WindowsDesktopTestGroup.Name)]
public sealed class PresentationLifecycleTests
{
    [Fact]
    public void EachResolutionChangePublishesOneSetOfNotifications() => RunOnSta(() =>
    {
        using var rig = new SessionTestRig();
        using var viewModel = new MainWindowViewModel(rig.Service, rig.Settings);
        var changes = new List<string?>();
        viewModel.PropertyChanged += (_, e) => changes.Add(e.PropertyName);

        Assert.True(viewModel.IsDefaultResolutionSelected);
        Assert.Equal("1920 × 1080", viewModel.CurrentResolutionText);
        viewModel.SelectResolutionCommand.Execute("1280x720x4");
        Assert.Empty(changes);
        viewModel.SelectResolutionCommand.Execute("1280 X 720");
        Assert.True(viewModel.IsHdResolutionSelected);
        Assert.False(viewModel.IsDefaultResolutionSelected);
        Assert.Equal("1280 × 720", viewModel.CurrentResolutionText);
        AssertSingleUpdate();

        viewModel.SelectResolutionCommand.Execute("1440x960");
        Assert.True(viewModel.IsCustomResolutionSelected);
        Assert.False(viewModel.IsHdResolutionSelected);
        Assert.Equal("1440 × 960", viewModel.CurrentResolutionText);
        AssertSingleUpdate();

        rig.View.Resize(new System.Drawing.Size(1600, 1200));
        Assert.Equal(4d / 3, viewModel.DesktopAspectRatio);
        Assert.Equal("1440 × 960", viewModel.CurrentResolutionText);
        Assert.True(viewModel.IsCustomResolutionSelected);
        AssertSingleUpdate();

        void AssertSingleUpdate()
        {
            Assert.Single(changes, name => name == nameof(viewModel.CurrentResolutionText));
            Assert.Single(changes, name => name == nameof(viewModel.IsHdResolutionSelected));
            Assert.Single(changes, name => name == nameof(viewModel.DesktopAspectRatio));
            changes.Clear();
        }
    });

    [Fact]
    public void SelectingTheActivePresetRestoresItsCheckMarkWithoutChangingDesktopSize() => RunOnSta(() =>
    {
        using var rig = new SessionTestRig();
        using var viewModel = new MainWindowViewModel(rig.Service, rig.Settings);
        viewModel.SelectResolutionCommand.Execute("2560x1440");
        var changes = new List<string?>();
        viewModel.PropertyChanged += (_, e) => changes.Add(e.PropertyName);
        var sizeChanges = 0;
        rig.Service.DesktopSizeChanged += (_, _) => sizeChanges++;

        viewModel.SelectResolutionCommand.Execute("2560x1440");

        Assert.True(viewModel.IsQuadHdResolutionSelected);
        Assert.Single(changes, name => name == nameof(viewModel.IsQuadHdResolutionSelected));
        Assert.DoesNotContain(nameof(viewModel.CurrentResolutionText), changes);
        Assert.Equal(0, sizeChanges);
    });

    [Fact]
    public void ScalingCanChangeIndependentlyOfTheSelectedResolution() => RunOnSta(() =>
    {
        using var rig = new SessionTestRig();
        using var viewModel = new MainWindowViewModel(rig.Service, rig.Settings);
        viewModel.SelectResolutionCommand.Execute("1600x900");
        var initialScaling = viewModel.IsAdaptive;

        viewModel.UseAdaptiveCommand.Execute(null);
        Assert.Equal(!initialScaling, rig.View.Client.SmartSizing);
        Assert.True(viewModel.IsHdPlusResolutionSelected);
        Assert.Equal("1600 × 900", viewModel.CurrentResolutionText);

        viewModel.UseAdaptiveCommand.Execute(null);
        Assert.Equal(initialScaling, rig.View.Client.SmartSizing);
        Assert.Equal(new System.Drawing.Size(1600, 900), rig.Service.DesktopSize);
        Assert.Empty(rig.View.Client.Connections);
    });

    [Fact]
    public void SaveFailureAppearsAndClearsAfterSettingsCanBeWritten() => RunOnSta(() =>
    {
        using var rig = new SessionTestRig();
        using var viewModel = new MainWindowViewModel(rig.Service, rig.Settings);
        var blocked = rig.Settings.SettingsPath + ".tmp";
        Directory.CreateDirectory(blocked);
        try
        {
            rig.Settings.Update(s => s with { ChildSessionNoticeAccepted = true });
            PumpUntil(() => viewModel.IsNotificationOpen && viewModel.IsNotificationActive);
            Assert.Contains(rig.Settings.SettingsPath, viewModel.NotificationMessage);
            Assert.Equal(Wpf.Ui.Controls.InfoBarSeverity.Warning, viewModel.NotificationSeverity);
            var warningTitle = viewModel.NotificationTitle;
            typeof(MainWindowViewModel).GetMethod("ShowNotification", BindingFlags.Instance | BindingFlags.NonPublic)!
                .Invoke(viewModel, new object?[] { "temporary", "message", viewModel.NotificationSeverity, TimeSpan.FromMilliseconds(50) });
            PumpUntil(() => viewModel.NotificationTitle == warningTitle);
            Directory.Delete(blocked);
            rig.Settings.Flush();
            PumpUntil(() => !viewModel.IsNotificationOpen);
            Assert.Null(rig.Settings.SaveFailure);
        }
        finally { if (Directory.Exists(blocked)) Directory.Delete(blocked); }
    });

    [Theory]
    [InlineData(false, "target")]
    [InlineData(false, "arguments")]
    [InlineData(false, "privilege")]
    [InlineData(true, "target")]
    [InlineData(true, "arguments")]
    [InlineData(true, "privilege")]
    [InlineData(true, "automatic")]
    public void ChangedTargetCannotUseAnEarlierAdministratorConfirmation(bool automatic, string change) => RunOnSta(() =>
    {
        using var rig = new SessionTestRig();
        using var viewModel = CreateAdministratorTarget(rig);
        rig.Settings.Update(s => s with { Launch = change switch
        {
            "target" => s.Launch with { TargetPath = @"C:\second.exe" },
            "arguments" => s.Launch with { TargetArguments = "--second" },
            "privilege" => s.Launch with { RunAsAdministrator = false },
            "automatic" => s.Launch with { AutoLaunchOnConnect = true },
            _ => throw new InvalidOperationException($"Unknown launch setting {change}.")
        }});
        var changed = rig.Settings.Current.Launch;

        if (automatic) viewModel.ToggleAutoLaunchCommand.Execute(null);
        else AssertImmediate(viewModel.LaunchTargetCommand.ExecuteAsync(null));

        Assert.Empty(rig.Platform.Launches);
        Assert.Equal(changed, rig.Settings.Current.Launch);
        Assert.Null(rig.Settings.Current.Launch.ElevatedAutoLaunchConsent);
        Assert.True(viewModel.IsNotificationOpen);
        Assert.Equal(DesktopTwin.Localization.Locale.Get("Startup.TargetChanged.Title"), viewModel.NotificationTitle);
    });

    [Fact]
    public void DisablingAutomaticLaunchDuringLoginPreventsPendingLaunch() => RunOnSta(() =>
    {
        using var rig = new SessionTestRig();
        rig.Settings.Update(s => s with { Launch = s.Launch with { TargetPath = TargetPath, AutoLaunchOnConnect = true } });
        using var viewModel = new MainWindowViewModel(rig.Service, rig.Settings);
        var start = rig.Service.StartAsync();
        viewModel.ToggleAutoLaunchCommand.Execute(null);
        rig.Platform.SessionId = 17;
        var dispatcher = Dispatcher.CurrentDispatcher;
        dispatcher.Invoke(() => rig.View.Client.Login(), DispatcherPriority.Normal);
        dispatcher.Invoke(() => { }, DispatcherPriority.ApplicationIdle);
        start.GetAwaiter().GetResult();
        Assert.Empty(rig.Platform.Launches);
    });

    [Fact]
    public void UnchangedAutomaticAdministratorConsentIsSaved() => RunOnSta(() =>
    {
        using var rig = new SessionTestRig();
        using var viewModel = CreateAdministratorTarget(rig);
        viewModel.ToggleAutoLaunchCommand.Execute(null);
        var launch = rig.Settings.Current.Launch;
        Assert.True(launch.AutoLaunchOnConnect);
        Assert.True(ElevatedLaunchConsent.IsValid(launch.ElevatedAutoLaunchConsent, TargetPath, TargetArguments));
        Assert.Empty(rig.Platform.Launches);
    });

    [Fact]
    public void ManualAdministratorLaunchRunsTheDisplayedTargetWithoutGrantingAutomaticConsent() => RunOnSta(() =>
    {
        using var rig = new SessionTestRig();
        using var viewModel = CreateAdministratorTarget(rig);
        Assert.Contains(TargetPath, viewModel.TargetProgramText);
        Assert.Contains(TargetArguments, viewModel.TargetProgramText);

        AssertImmediate(viewModel.LaunchTargetCommand.ExecuteAsync(null));

        Assert.Equal((17u, TargetPath, true, TargetArguments), Assert.Single(rig.Platform.Launches));
        Assert.False(rig.Settings.Current.Launch.AutoLaunchOnConnect);
        Assert.Null(rig.Settings.Current.Launch.ElevatedAutoLaunchConsent);
    });

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void ControlCannotAuthorizeAnAdministratorLaunch(bool automatic) => RunOnSta(() =>
    {
        using var rig = new SessionTestRig();
        using var viewModel = CreateAdministratorTarget(rig, automatic);

        Assert.Throws<InvalidOperationException>(() => AssertImmediate(viewModel.LaunchFromControlAsync()));

        Assert.Empty(rig.Platform.Launches);
        Assert.Null(rig.Settings.Current.Launch.ElevatedAutoLaunchConsent);
        Assert.Equal(automatic, rig.Settings.Current.Launch.AutoLaunchOnConnect);
    });

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void ControlCannotReuseConsentForADifferentTargetOrArguments(bool changePath) => RunOnSta(() =>
    {
        using var rig = new SessionTestRig();
        using var original = CreateAdministratorTarget(rig);
        original.ToggleAutoLaunchCommand.Execute(null);
        var consent = rig.Settings.Current.Launch.ElevatedAutoLaunchConsent;
        Assert.True(ElevatedLaunchConsent.IsValid(consent, TargetPath, TargetArguments));
        rig.Settings.Update(s => s with { Launch = changePath
            ? s.Launch with { TargetPath = @"C:\second.exe" }
            : s.Launch with { TargetArguments = "--second" } });
        Assert.Throws<InvalidOperationException>(() => AssertImmediate(original.LaunchFromControlAsync()));

        // With a fresh menu, only the saved consent is stale.
        using var viewModel = new MainWindowViewModel(rig.Service, rig.Settings);
        Assert.Throws<InvalidOperationException>(() => AssertImmediate(viewModel.LaunchFromControlAsync()));
        Assert.Empty(rig.Platform.Launches);
        Assert.Equal(consent, rig.Settings.Current.Launch.ElevatedAutoLaunchConsent);
    });

    [Fact]
    public void ControlCannotUseAutomaticConsentForAnAdministratorLaunch() => RunOnSta(() =>
    {
        using var rig = new SessionTestRig();
        using var viewModel = CreateAdministratorTarget(rig);
        viewModel.ToggleAutoLaunchCommand.Execute(null);
        Assert.Empty(rig.Platform.Launches);

        Assert.Throws<InvalidOperationException>(() => AssertImmediate(viewModel.LaunchFromControlAsync()));
        Assert.Empty(rig.Platform.Launches);
    });

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void ControlOnlyLaunchesWhenLeastPrivilegeIsEnforced(bool enforced) => RunOnSta(() =>
    {
        using var rig = new SessionTestRig();
        using var viewModel = CreateAdministratorTarget(rig);
        viewModel.ToggleRunAsAdministratorCommand.Execute(null);
        rig.Platform.LeastPrivilege = enforced;
        if (enforced)
        {
            AssertImmediate(viewModel.LaunchFromControlAsync());
            Assert.Equal((17u, TargetPath, false, TargetArguments), Assert.Single(rig.Platform.Launches));
        }
        else
        {
            Assert.Throws<InvalidOperationException>(() => AssertImmediate(viewModel.LaunchFromControlAsync()));
            Assert.Empty(rig.Platform.Launches);
        }
    });

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void DisablingAdministratorOrAutomaticLaunchRevokesConsent(bool disableAdministrator) => RunOnSta(() =>
    {
        using var rig = new SessionTestRig();
        using var viewModel = CreateAdministratorTarget(rig);
        viewModel.ToggleAutoLaunchCommand.Execute(null);
        Assert.NotNull(rig.Settings.Current.Launch.ElevatedAutoLaunchConsent);

        if (disableAdministrator) viewModel.ToggleRunAsAdministratorCommand.Execute(null);
        else viewModel.ToggleAutoLaunchCommand.Execute(null);

        Assert.Equal(!disableAdministrator, rig.Settings.Current.Launch.RunAsAdministrator);
        Assert.Equal(disableAdministrator, rig.Settings.Current.Launch.AutoLaunchOnConnect);
        Assert.Null(rig.Settings.Current.Launch.ElevatedAutoLaunchConsent);
        Assert.Empty(rig.Platform.Launches);
    });

    private const string TargetPath = @"C:\Test Program\first.exe";
    private const string TargetArguments = "--profile \"Test user\"";

    private static MainWindowViewModel CreateAdministratorTarget(SessionTestRig rig, bool automatic = false)
    {
        rig.Platform.SessionId = 17;
        rig.Settings.Update(s => s with { Launch = s.Launch with
        {
            TargetPath = TargetPath, TargetArguments = TargetArguments,
            RunAsAdministrator = true, AutoLaunchOnConnect = automatic
        }});
        return new MainWindowViewModel(rig.Service, rig.Settings);
    }

    private static void AssertImmediate(Task launch)
    {
        Assert.True(launch.IsCompleted, "The fake launcher completed synchronously. A confirmation may be blocking the command.");
        launch.GetAwaiter().GetResult();
    }

    [Fact]
    public void DisposedViewModelIsReleasedWhileTheSessionServiceLives() => RunOnSta(() =>
    {
        using var rig = new SessionTestRig();
        var reference = CreateDisposedViewModel(rig);
        GC.Collect();
        GC.WaitForPendingFinalizers();
        GC.Collect();
        Assert.False(reference.IsAlive);
        rig.Service.SetTopmost(!rig.Service.TopmostEnabled);
    });

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static WeakReference CreateDisposedViewModel(SessionTestRig rig)
    {
        var viewModel = new MainWindowViewModel(rig.Service, rig.Settings);
        viewModel.Dispose();
        viewModel.Dispose();
        return new WeakReference(viewModel);
    }

    [Fact]
    public async Task DisconnectedFullscreenDoesNotForceTopmost()
    {
        var result = await BoundedProcessRunner.RunAsync("dotnet", $"\"{NativeSmokePath()}\" --presentation-lifecycle", TimeSpan.FromSeconds(30));
        Assert.True(result.ExitCode == 0, result.Output ?? "Presentation probe failed or exceeded its deadline.");
    }

    [Fact]
    public async Task LauncherShutdownTimesOutWithoutClaimingCleanupCompleted()
    {
        var result = await BoundedProcessRunner.RunAsync("dotnet", $"\"{NativeSmokePath()}\" --launcher-shutdown", TimeSpan.FromSeconds(15));
        Assert.True(result.ExitCode == 0, result.Output ?? "Shutdown probe failed or exceeded its deadline.");
    }

    [Fact]
    public async Task CloseConfirmationDoesNotLogOffAReplacementSession()
    {
        var result = await BoundedProcessRunner.RunAsync("dotnet", $"\"{NativeSmokePath()}\" --close-confirmation", TimeSpan.FromSeconds(30));
        Assert.True(result.ExitCode == 0, result.Output ?? "Close confirmation probe failed or exceeded its deadline.");
    }

    [Fact]
    public async Task CancelingExitAfterSaveFailureKeepsTheSessionAndChanges()
    {
        var result = await BoundedProcessRunner.RunAsync("dotnet", $"\"{NativeSmokePath()}\" --settings-save-exit", TimeSpan.FromSeconds(30));
        Assert.True(result.ExitCode == 0, result.Output ?? "Settings exit probe failed or exceeded its deadline.");
    }

    private static string NativeSmokePath()
    {
        var configuration = new DirectoryInfo(AppContext.BaseDirectory).Parent?.Name
            ?? throw new DirectoryNotFoundException("Missing test configuration directory.");
        var path = Path.GetFullPath(Path.Combine(AppContext.BaseDirectory, "..", "..", "..", "..",
            "DesktopTwin.NativeSmoke", "bin", configuration, new DirectoryInfo(AppContext.BaseDirectory).Name, "DesktopTwin.NativeSmoke.dll"));
        Assert.True(File.Exists(path), "Build the presentation probe with the test project.");
        return path;
    }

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
        Assert.True(thread.Join(TimeSpan.FromSeconds(15)), "Presentation lifecycle did not complete.");
        failure?.Throw();
    }

    private static void PumpUntil(Func<bool> complete)
    {
        var started = Stopwatch.StartNew();
        while (!complete())
        {
            Assert.True(started.Elapsed < TimeSpan.FromSeconds(10), "UI notification did not update.");
            Dispatcher.CurrentDispatcher.Invoke(() => { }, DispatcherPriority.ApplicationIdle);
            Thread.Sleep(20);
        }
    }
}
