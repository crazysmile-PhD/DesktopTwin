using System;
using System.Threading;
using System.Threading.Tasks;
using DesktopTwin.Diagnostics;
using DesktopTwin.Interop;
using DesktopTwin.Services;
using DesktopTwin.ViewModel;

namespace DesktopTwin.View;

internal sealed class AgentControlTarget : IDisposable
{
    private readonly MainWindow _window;
    private readonly AgentSession _agent;
    private readonly MainWindowViewModel _vm;
    private readonly SettingsService _settings;
    private AgentChannel? _channel;

    internal AgentControlTarget(MainWindow window, AgentSession agent, SettingsService settings)
    {
        _window = window;
        _agent = agent;
        _vm = window.DataContext as MainWindowViewModel ?? throw new InvalidOperationException("Expected the main window.");
        _settings = settings;
        window.RdpContainer.ConnectionStateChanged += OnConnectionChanged;
    }

    internal Task<object> HandleAsync(AgentRequest request, CancellationToken token) =>
        _window.Dispatcher.InvokeAsync(() => HandleOnUiAsync(request, token)).Task.Unwrap();

    private async Task<object> HandleOnUiAsync(AgentRequest request, CancellationToken token)
    {
        token.ThrowIfCancellationRequested();
        if (request.Command == "state")
        {
            var state = _agent.GetState(_window);
            return new
            {
                processId = Environment.ProcessId, state.Status, state.Error, state.SessionId, state.ExitToken,
                connected = _window.RdpHost.ConnectedState, loggedIn = _window.RdpHost.LoginComplete,
                watchMode = _settings.Current.Session.WatchMode, settingsProtected = _settings.SettingsFileProtected,
                receiverReady = _channel?.Connected == true
            };
        }
        if (!_window.IsEnabled) throw new InvalidOperationException("Another local operation is in progress.");
        switch (request.Command)
        {
            case "fps":
                return await new DesktopControlTarget(_window, _settings).MeasureFpsAsync(token);
            case "connect":
                _agent.Start(_vm, request.EnableChildSessions);
                return new { accepted = true };
            case "exit":
                _agent.ValidateExit(_window, request.ExitToken, request.Logoff);
                return new LocalControlBridge.AfterAcknowledgement(new { accepted = true, processId = Environment.ProcessId },
                    () => _window.Dispatcher.BeginInvoke(new Action(() =>
                        _agent.Exit(_window, request.ExitToken, request.Logoff))));
            case "launch_target":
                RequireDesktop(input: true);
                _ = _vm.LaunchFromControlAsync();
                return new { accepted = true };
            default:
                return await ExecuteAsync(request, token);
        }
    }

    private uint RequireDesktop(bool input)
    {
        if (_vm.IsSessionClosing || !_window.IsEnabled || !_window.RdpHost.LoginComplete
            || _window.RdpHost.ConnectedState != 1 || ChildSessionNativeMethods.TryGetChildSessionId() is not uint id || id == 0)
            throw new InvalidOperationException("A logged-in child session is required.");
        if (input && _settings.Current.Session.WatchMode)
            throw new InvalidOperationException("Watch mode blocks child input.");
        return id;
    }

    private async Task<object> ExecuteAsync(AgentRequest request, CancellationToken token)
    {
        var input = request.Command is not ("screenshot" or "windows");
        var id = RequireDesktop(input);
        if (_channel is not { Connected: true } || _channel.SessionId != id)
        {
            ResetChannel();
            _channel = new AgentChannel(id);
        }
        var channel = _channel;
        void CheckSession()
        {
            token.ThrowIfCancellationRequested();
            if (channel != _channel || RequireDesktop(input) != id)
                throw new InvalidOperationException("Child session changed during the operation.");
        }

        try
        {
            if (!channel.Connected) await channel.ConnectAsync(token);
            CheckSession();
            var result = await channel.ExecuteAsync(request, token);
            CheckSession();
            return result;
        }
        catch (Exception error)
        {
            if (channel == _channel) ResetChannel();
            throw new InvalidOperationException(error.Message, error);
        }
    }

    private void OnConnectionChanged(object? sender, EventArgs args) => ResetChannel();

    private void ResetChannel()
    {
        _channel?.Dispose();
        _channel = null;
    }

    public void Dispose()
    {
        _window.RdpContainer.ConnectionStateChanged -= OnConnectionChanged;
        ResetChannel();
    }
}
