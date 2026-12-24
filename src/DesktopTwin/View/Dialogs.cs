using System;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using Wpf.Ui.Controls;

using DesktopTwin.Localization;

using TextBlock = System.Windows.Controls.TextBlock;

namespace DesktopTwin.View;

internal static class Dialogs
{
    internal static Task<bool> ConfirmAsync(
        string message,
        string title,
        string? primaryText = null,
        string? cancelText = null)
    {
        primaryText ??= Locale.Get("Common.Continue");
        cancelText ??= Locale.Get("Common.Cancel");

        var completion = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);

        var primary = new Wpf.Ui.Controls.Button
        {
            Content = primaryText,
            Appearance = ControlAppearance.Primary,
            MinWidth = 88
        };

        var cancel = new Wpf.Ui.Controls.Button
        {
            Content = cancelText,
            MinWidth = 88,
            Margin = new Thickness(8, 0, 0, 0),
            IsCancel = true
        };

        var window = CreateWindow(title, 472);
        window.Content = BuildLayout(title, message, primary, cancel);

        primary.Click += (_, _) =>
        {
            completion.TrySetResult(true);
            window.Close();
        };

        cancel.Click += (_, _) =>
        {
            completion.TrySetResult(false);
            window.Close();
        };

        window.Closed += (_, _) => completion.TrySetResult(false);

        ShowPrompt(window, cancel);
        return completion.Task;
    }

    internal static Task ErrorAsync(string message, string title)
    {
        var completion = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);

        var close = new Wpf.Ui.Controls.Button
        {
            Content = Locale.Get("Common.GotIt"),
            Appearance = ControlAppearance.Primary,
            MinWidth = 84,
            IsCancel = true
        };

        var window = CreateWindow(title, 472);
        window.Content = BuildLayout(title, message, close);

        close.Click += (_, _) =>
        {
            completion.TrySetResult(true);
            window.Close();
        };

        window.Closed += (_, _) => completion.TrySetResult(true);

        ShowPrompt(window, close);
        return completion.Task;
    }

    internal static void ShowError(string message, string title)
    {
        if (Application.Current?.Dispatcher is { } dispatcher && !dispatcher.CheckAccess())
        {
            _ = dispatcher.BeginInvoke(new Action(() => ShowError(message, title)));
            return;
        }

        _ = ErrorAsync(message, title);
    }

    internal static FluentWindow CreateWindow(string title, double width)
    {
        var window = new FluentWindow
        {
            Title = title,
            Width = width,
            MinWidth = 0,
            MinHeight = 0,
            Cursor = Cursors.Arrow,
            UseLayoutRounding = true,
            SizeToContent = SizeToContent.Height,
            ResizeMode = ResizeMode.NoResize,
            ShowInTaskbar = false,
            WindowStartupLocation = WindowStartupLocation.CenterOwner
        };

        AttachOwner(window);
        return window;
    }

    internal static void AttachOwner(Window window)
    {
        var owner = Application.Current?.MainWindow;
        if (owner is not null && !ReferenceEquals(owner, window) && owner.IsVisible)
        {
            window.Owner = owner;
            return;
        }

        window.WindowStartupLocation = WindowStartupLocation.CenterScreen;
    }

    internal static void Show(Window window)
    {
        try
        {
            window.Show();
        }
        catch (InvalidOperationException)
        {
            window.Owner = null;
            window.WindowStartupLocation = WindowStartupLocation.CenterScreen;
            window.Show();
        }
    }

    // Keep the prompt above the native ActiveX surface without a nested dispatcher loop.
    // Only suspend the owner we disabled, including when showing the window fails.
    private static void ShowPrompt(Window window, FrameworkElement initialFocus)
    {
        window.ForceCursor = true;
        var owner = window.Owner is { IsEnabled: true } parent ? parent : null;
        window.Loaded += (_, _) =>
        {
            initialFocus.Focus();
            if (window.IsActive) Mouse.UpdateCursor();
        };
        if (owner is null)
        {
            Show(window);
            return;
        }

        void RestoreOwner(object? sender, EventArgs args)
        {
            window.Closed -= RestoreOwner;
            owner.SetCurrentValue(UIElement.IsEnabledProperty, true);
        }

        window.Closed += RestoreOwner;
        owner.SetCurrentValue(UIElement.IsEnabledProperty, false);
        try { Show(window); }
        catch
        {
            RestoreOwner(null, EventArgs.Empty);
            throw;
        }
    }

    private static StackPanel BuildLayout(string title, string message, params Wpf.Ui.Controls.Button[] buttons)
    {
        var panel = new StackPanel { Margin = new Thickness(22, 18, 22, 18) };
        panel.Children.Add(new TextBlock
        {
            Text = title,
            TextWrapping = TextWrapping.Wrap,
            FontSize = 18,
            FontWeight = FontWeights.SemiBold
        });

        panel.Children.Add(new System.Windows.Controls.ScrollViewer
        {
            Margin = new Thickness(0, 10, 0, 0),
            MaxHeight = Math.Min(280, SystemParameters.WorkArea.Height * 0.45),
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            Focusable = false,
            Content = new TextBlock
            {
                Text = message,
                TextWrapping = TextWrapping.Wrap,
                LineHeight = 21,
                Opacity = 0.9
            }
        });

        var buttonRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            HorizontalAlignment = HorizontalAlignment.Right,
            Margin = new Thickness(0, 18, 0, 0)
        };

        foreach (var button in buttons)
        {
            buttonRow.Children.Add(button);
        }

        panel.Children.Add(buttonRow);

        return panel;
    }
}
