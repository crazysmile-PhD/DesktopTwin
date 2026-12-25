using System;
using Size = System.Drawing.Size;
using System.Windows;
using DesktopTwin.Contracts;

namespace DesktopTwin.View;

internal sealed class WpfDesktopSessionView : IDesktopSessionView
{
    private readonly MainWindow _window;

    internal WpfDesktopSessionView(MainWindow window)
    {
        _window = window;
        window.IsVisibleChanged += OnVisibilityChanged;
        window.RdpContainer.DesktopSizeChanged += OnDesktopSizeChanged;
    }

    public bool IsVisible => _window.IsVisible;
    public Size? ReportedDesktopSize => _window.RdpHost.ReportedDesktopSize;
    public IRdpSessionClient RdpHost => _window.RdpContainer;
    public event EventHandler? VisibilityChanged;
    public event EventHandler? DesktopSizeChanged;
    private void OnDesktopSizeChanged(object? sender, EventArgs e) => DesktopSizeChanged?.Invoke(this, e);
    private void OnVisibilityChanged(object sender, DependencyPropertyChangedEventArgs e) =>
        VisibilityChanged?.Invoke(this, EventArgs.Empty);

    public void ShowAndActivate()
    {
        if (!_window.IsVisible) _window.Show();
        if (_window.WindowState == WindowState.Minimized) _window.WindowState = WindowState.Normal;
        if (_window.ShowActivated) _window.Activate();
    }

    public void Hide() => _window.Hide();
    public void Close()
    {
        _window.IsVisibleChanged -= OnVisibilityChanged;
        _window.RdpContainer.DesktopSizeChanged -= OnDesktopSizeChanged;
        _window.AllowClose = true;
        _window.Close();
    }
}
