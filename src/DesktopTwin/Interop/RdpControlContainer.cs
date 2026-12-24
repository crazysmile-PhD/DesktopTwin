using System;
using System.Drawing;
using System.Windows.Forms;
using DesktopTwin.Contracts;
using DesktopTwin.Models;

namespace DesktopTwin.Interop;

internal sealed class RdpControlContainer : Panel, IRdpSessionClient
{
    private bool _used;
    internal RdpActiveXHost Host { get; private set; }
    internal event EventHandler? DesktopSizeChanged;
    public event EventHandler? LoginCompleted;
    public event EventHandler? ConnectionStateChanged;
    public event EventHandler<ChildSessionConnectionFailedEventArgs>? ConnectionFailed;

    internal RdpControlContainer(RdpActiveXHost child)
    {
        BackColor = Color.Black;
        Margin = Padding.Empty;
        Padding = Padding.Empty;
        TabStop = false;
        Host = child;
        Controls.Add(child);
        Attach(child);
    }

    public int ConnectedState => Host.ConnectedState;
    public ChildSessionConnectionFailedEventArgs? LastConnectionDiagnostic => Host.LastConnectionDiagnostic;
    public void SetSmartSizing(bool enabled) => Host.SetSmartSizing(enabled);
    public void SetSendSystemShortcutsToRemote(bool enabled) => Host.SetSendSystemShortcutsToRemote(enabled);
    public void SetAudioMuted(bool muted) => Host.SetAudioMuted(muted);
    public void SetInputBlocked(bool enabled) => Host.SetInputBlocked(enabled);
    public void DisconnectSession() => Host.DisconnectSession();
    public void SendShowDesktopShortcut() => Host.SendShowDesktopShortcut();
    public void SendTaskViewShortcut() => Host.SendTaskViewShortcut();

    public void ConnectToChildSession(Size size) => PrepareHost()?.ConnectToChildSession(size);

    // A reused OCX can report a successful login but fail to decode the new
    // session's frames. Replace it on the next attempt, outside OnDisconnected.
    internal RdpActiveXHost? PrepareHost()
    {
        ObjectDisposedException.ThrowIf(IsDisposed || Disposing, this);
        if (ConnectedState != 0) return null;
        if (!_used)
        {
            _used = true;
            return Host;
        }

        var previous = Host;
        var next = previous.CreateReplacement();
        Detach(previous);
        try
        {
            Controls.Add(next);
            _ = next.Handle; // The window can be hidden during a settings reconnect.
        }
        catch
        {
            Attach(previous);
            next.Dispose();
            throw;
        }
        Host = next;
        Attach(next);
        previous.Dispose();
        return next;
    }

    private void Attach(RdpActiveXHost host)
    {
        host.LoginCompleted += OnLogin;
        host.ConnectionStateChanged += OnState;
        host.ConnectionFailed += OnFailure;
        host.DesktopSizeChanged += OnSize;
    }

    private void Detach(RdpActiveXHost host)
    {
        host.LoginCompleted -= OnLogin;
        host.ConnectionStateChanged -= OnState;
        host.ConnectionFailed -= OnFailure;
        host.DesktopSizeChanged -= OnSize;
    }

    private void OnLogin(object? sender, EventArgs e) => LoginCompleted?.Invoke(this, e);
    private void OnState(object? sender, EventArgs e) => ConnectionStateChanged?.Invoke(this, e);
    private void OnFailure(object? sender, ChildSessionConnectionFailedEventArgs e) => ConnectionFailed?.Invoke(this, e);
    private void OnSize(object? sender, EventArgs e) => DesktopSizeChanged?.Invoke(this, e);

    protected override void Dispose(bool disposing)
    {
        if (disposing) Detach(Host);
        base.Dispose(disposing);
    }
}
