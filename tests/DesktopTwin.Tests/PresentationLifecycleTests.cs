using System.Runtime.CompilerServices;
using System.Runtime.ExceptionServices;
using System.IO;
using System.Diagnostics;
using System.Reflection;
using System.Windows.Threading;
using DesktopTwin.Services;
using DesktopTwin.View;
using DesktopTwin.ViewModel;

namespace DesktopTwin.Tests;

[Collection(WindowsDesktopTestGroup.Name)]
public sealed class PresentationLifecycleTests
{
    [Fact]
    public void AgentRequiresFirstUseConsentAndReportsConnectionErrorsWithoutPrompts() => RunOnSta(() =>
    {
        using var rig = new SessionTestRig();
        var agent = new AgentSession();
        using var vm = new MainWindowViewModel(rig.Service, rig.Settings, agent);
        var idle = agent.GetState(vm, false);
        Assert.Equal("idle", idle.Status);
        Assert.Null(idle.SessionId);
        var error = Assert.Throws<InvalidOperationException>(() => agent.Start(vm, false));
        Assert.Contains("-EnableChildSessions", error.Message);
        Assert.Equal(error.Message, agent.GetState(vm, false).Error);
        Assert.Equal(0, rig.Platform.EnableCalls);
        Assert.Empty(rig.View.Client.Connections);

        rig.View.Client.ConnectError = new ArgumentException("synthetic failure");
        agent.Start(vm, true);
        Assert.Equal("connecting", agent.GetState(vm, false).Status);
        PumpUntil(() => !vm.StartCommand.IsRunning);
        var failed = agent.GetState(vm, false);
        Assert.Equal("error", failed.Status);
        Assert.Contains("synthetic failure", failed.Error);
        Assert.False(vm.IsNotificationOpen);
        Assert.False(rig.Settings.Current.ChildSessionNoticeAccepted);
        Assert.Equal(1, rig.Platform.EnableCalls);

        rig.View.Client.ConnectError = null;
        agent.Start(vm, false);
        PumpUntil(() => rig.View.Client.Connections.Count == 2);
        rig.Platform.SessionId = 17;
        rig.View.Client.Login();
        PumpUntil(() => !vm.StartCommand.IsRunning);
        var ready = agent.GetState(vm, true);
        Assert.Equal("ready", ready.Status);
        Assert.Null(ready.Error);
        Assert.Equal(17u, ready.SessionId);
    });

    [Fact]
    public void AgentClosingCancelsAQueuedConnectionBeforeEnablingChildSessions() => RunOnSta(() =>
    {
        using var rig = new SessionTestRig();
        var agent = new AgentSession();
        using var vm = new MainWindowViewModel(rig.Service, rig.Settings, agent);
        agent.Start(vm, true);
        vm.IsSessionClosing = true;
        PumpUntil(() => !vm.StartCommand.IsRunning);
        Assert.Equal("closing", agent.GetState(vm, false).Status);
        Assert.Empty(rig.View.Client.Connections);
        Assert.Equal(0, rig.Platform.EnableCalls);
    });

    [Fact]
    public void AgentNeverAutoLaunchesOrLogsOffDuringUnrequestedTeardown() => RunOnSta(() =>
    {
        using var rig = new SessionTestRig();
        rig.Settings.Update(s => s with
        {
            ChildSessionNoticeAccepted = true,
            Launch = s.Launch with
            {
                TargetPath = TargetPath, TargetArguments = TargetArguments, RunAsAdministrator = true,
                AutoLaunchOnConnect = true, ElevatedAutoLaunchConsent = ElevatedLaunchConsent.Issue(TargetPath, TargetArguments)
            }
        });
        var agent = new AgentSession();
        using var vm = new MainWindowViewModel(rig.Service, rig.Settings, agent);
        agent.Start(vm, false);
        PumpUntil(() => rig.View.Client.Connections.Count == 1);
        rig.Platform.SessionId = 17;
        Dispatcher.CurrentDispatcher.Invoke(() => rig.View.Client.Login(), DispatcherPriority.Normal);
        PumpUntil(() => !vm.StartCommand.IsRunning);
        Assert.Empty(rig.Platform.Launches);
        rig.Service.Dispose();
        Assert.Empty(rig.Platform.Logoffs);
    });

    [Fact]
    public void AgentExitBindsConfirmationToSessionAndGenerationEvenWithNoSession() => RunOnSta(() =>
    {
        using var rig = new SessionTestRig();
        var agent = new AgentSession();
        using var vm = new MainWindowViewModel(rig.Service, rig.Settings, agent);
        Assert.Throws<InvalidOperationException>(() => agent.ConfirmExit(vm, null, true));
        var idle = agent.GetState(vm, false);
        Assert.Null(agent.ConfirmExit(vm, idle.ExitToken, false).SessionId);
        rig.Platform.SessionId = 17;
        Assert.Throws<InvalidOperationException>(() => agent.ConfirmExit(vm, idle.ExitToken, true));
        var ready = agent.GetState(vm, true);
        Assert.NotEqual(idle.ExitToken, ready.ExitToken);
        Assert.Equal(ready.ExitToken, agent.GetState(vm, true).ExitToken);
        Assert.Throws<InvalidOperationException>(() => agent.ConfirmExit(vm, ready.ExitToken, false));
        var snapshot = agent.ConfirmExit(vm, ready.ExitToken, true);
        Assert.Empty(rig.Platform.Logoffs);
        AssertImmediate(rig.Service.LogoffConfirmedSessionAsync(snapshot));
        rig.Platform.SessionId = 17;
        Assert.Throws<InvalidOperationException>(() => agent.ConfirmExit(vm, ready.ExitToken, true));
        Assert.NotEqual(ready.ExitToken, agent.GetState(vm, true).ExitToken);
        Assert.Equal(17u, Assert.Single(rig.Platform.Logoffs));
    });

    [Fact]
    public async Task AgentExitRejectsReplacementAndKeepsUnsavedSettingsWithoutDialogs()
    {
        var result = await BoundedProcessRunner.RunAsync("dotnet", $"\"{NativeSmokePath()}\" --agent-lifecycle", TimeSpan.FromSeconds(30));
        Assert.True(result.ExitCode == 0, result.Output ?? "Agent lifecycle probe failed or exceeded its deadline.");
    }

    [Fact]
    public void LogoffDuringSettingsReconnectEnablesBothCommandsAgain() => RunOnSta(() =>
    {
        using var rig = new SessionTestRig();
        using var vm = new MainWindowViewModel(rig.Service, rig.Settings);
        rig.Platform.SessionId = 17;
        rig.View.Client.ConnectedState = 1;
        rig.View.Client.DisconnectImmediately = false;
        vm.ToggleAudioMutedCommand.Execute(null);
        vm.ToggleSendSystemShortcutsToRemoteCommand.Execute(null);
        Assert.False(vm.ToggleAudioMutedCommand.CanExecute(null));
        Assert.False(vm.ToggleSendSystemShortcutsToRemoteCommand.CanExecute(null));

        rig.View.Client.DisconnectImmediately = true;
        AssertImmediate(rig.Service.LogoffAndHideAsync());
        Assert.True(vm.ToggleAudioMutedCommand.CanExecute(null));
        Assert.True(vm.ToggleSendSystemShortcutsToRemoteCommand.CanExecute(null));
        Assert.True(vm.IsAudioMuted);
        Assert.False(vm.SendSystemShortcutsToRemote);
        Assert.Equal(0, rig.Time.TimerCount);
    });

    [Fact]
    public void DeferredAutoLaunchCannotFollowAReplacementSession() => RunOnSta(() =>
    {
        using var rig = new SessionTestRig();
        rig.Settings.Update(s => s with { Launch = s.Launch with
        {
            TargetPath = TargetPath, AutoLaunchOnConnect = true
        }});
        var start = rig.Service.StartAsync();
        var dispatcher = Dispatcher.CurrentDispatcher;
        dispatcher.Invoke(() =>
        {
            rig.Platform.SessionId = 17;
            rig.View.Client.Login();
            rig.Platform.SessionId = 18;
        }, DispatcherPriority.Normal);
        dispatcher.Invoke(() => { }, DispatcherPriority.ApplicationIdle);
        PumpUntil(() => start.IsCompleted);
        Assert.True(start.IsCompletedSuccessfully);
        Assert.Equal(18u, rig.Service.ChildSessionId);
        Assert.Empty(rig.Platform.Launches);
    });

    [Fact]
    public void QueuedReconnectFailureDoesNotOverwriteANewSessionsNotification() => RunOnSta(() =>
    {
        using var rig = new SessionTestRig();
        using var vm = new MainWindowViewModel(rig.Service, rig.Settings);
        rig.Platform.SessionId = 17;
        rig.View.Client.ConnectedState = 1;
        rig.View.Client.DisconnectError = new InvalidOperationException("old failure");
        vm.ToggleAudioMutedCommand.Execute(null);
        rig.View.Client.DisconnectError = null;
        AssertImmediate(rig.Service.LogoffAndHideAsync());
        rig.Platform.SessionId = 18;
        vm.ToggleAudioMutedCommand.Execute(null);
        var current = vm.NotificationMessage;
        Dispatcher.CurrentDispatcher.Invoke(() => { }, DispatcherPriority.ApplicationIdle);
        Assert.Equal(current, vm.NotificationMessage);
        Assert.False(vm.ToggleAudioMutedCommand.CanExecute(null));
    });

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
