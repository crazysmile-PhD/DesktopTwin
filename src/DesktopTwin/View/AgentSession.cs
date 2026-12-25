using System;
using DesktopTwin.Services;
using DesktopTwin.ViewModel;

namespace DesktopTwin.View;

internal sealed record AgentState(string Status, string? Error, uint? SessionId, string ExitToken);

internal sealed class AgentSession
{
    private ChildSessionService.SessionSnapshot? _snapshot;
    private string _exitToken = string.Empty;
    private string? _error;

    internal void ReportError(string message) => _error = message;

    internal void Start(MainWindowViewModel vm, bool enableChildSessions)
    {
        RequireOwner(vm);
        _snapshot = null;
        _error = null;
        try { vm.StartFromAgent(enableChildSessions); }
        catch (InvalidOperationException error)
        {
            ReportError(error.Message);
            throw;
        }
    }

    internal AgentState GetState(MainWindow window) =>
        GetState(GetViewModel(window), window.RdpHost.LoginComplete && window.RdpHost.ConnectedState == 1);

    internal AgentState GetState(MainWindowViewModel vm, bool loggedIn)
    {
        RequireOwner(vm);
        var session = vm.CaptureSession();
        if (_snapshot != session)
        {
            _snapshot = session;
            _exitToken = Guid.NewGuid().ToString("N");
        }
        var status = vm.IsSessionClosing ? "closing"
            : _error is not null ? "error"
            : loggedIn && session.SessionId is > 0 ? "ready"
            : vm.IsStarting || vm.IsRdpConnected ? "connecting" : "idle";
        return new AgentState(status, _error, session.SessionId, _exitToken);
    }

    internal void ValidateExit(MainWindow window, string? exitToken, bool logoff) =>
        ConfirmExit(GetViewModel(window), exitToken, logoff);

    internal ChildSessionService.SessionSnapshot ConfirmExit(MainWindowViewModel vm, string? exitToken, bool logoff)
    {
        RequireOwner(vm);
        if (vm.IsSessionClosing) throw new InvalidOperationException("Shutdown is already in progress.");
        if (_snapshot is not { } expected || exitToken != _exitToken)
            throw new InvalidOperationException("Read state and use the current exitToken to confirm shutdown.");
        if (vm.CaptureSession() != expected)
        {
            _snapshot = null;
            throw new InvalidOperationException("The child session changed. Read state and confirm shutdown again.");
        }
        if (expected.SessionId is not null && !logoff)
            throw new InvalidOperationException("Exiting will log off the child session. Save your work and pass logoff=true.");
        return expected;
    }

    internal void Exit(MainWindow window, string? exitToken, bool logoff)
    {
        try
        {
            var confirmed = ConfirmExit(GetViewModel(window), exitToken, logoff);
            _snapshot = null;
            _error = null;
            _ = window.ExitImmediatelyAsync(confirmed);
        }
        catch (Exception error)
        {
            AppLog.Error("退出未完成。", error);
            ReportError(error.Message);
        }
    }

    private static MainWindowViewModel GetViewModel(MainWindow window) =>
        window.DataContext as MainWindowViewModel ?? throw new InvalidOperationException("View model is unavailable.");

    private void RequireOwner(MainWindowViewModel vm)
    {
        if (vm.Agent != this) throw new InvalidOperationException("Agent mode is not enabled for this window.");
    }
}
