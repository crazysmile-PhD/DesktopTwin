using System.Diagnostics;
using System.Reflection;
using System.Windows;
using System.Windows.Automation.Peers;
using System.Windows.Automation.Provider;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Threading;
using DesktopTwin.Localization;
using DesktopTwin.Tests;
using DesktopTwin.View;
using DesktopTwin.ViewModel;
using Application = System.Windows.Application;
using Button = System.Windows.Controls.Button;
using Cursors = System.Windows.Input.Cursors;
using Point = System.Windows.Point;

internal static class CloseConfirmationProbe
{
    internal static int Run(bool failSave = false)
    {
        var app = new Application { ShutdownMode = ShutdownMode.OnExplicitShutdown };
        app.Resources.MergedDictionaries.Add(new Wpf.Ui.Markup.ThemesDictionary { Theme = Wpf.Ui.Appearance.ApplicationTheme.Dark });
        app.Resources.MergedDictionaries.Add(new Wpf.Ui.Markup.ControlsDictionary());
        app.Resources["BooleanToVisibilityConverter"] = new BooleanToVisibilityConverter();
        app.Resources["BooleanToVisibilityRevertConverter"] = new DesktopTwin.View.Converters.BooleanToVisibilityRevertConverter();
        var context = SynchronizationContext.Current;
        SynchronizationContext.SetSynchronizationContext(new DispatcherSynchronizationContext(app.Dispatcher));
        using var rig = new SessionTestRig();
        rig.Platform.SessionId = 17;
        var viewModel = new MainWindowViewModel(rig.Service, rig.Settings);
        var window = new MainWindow(rig.Service, rig.Settings, viewModel);
        try
        {
            if (failSave) ExerciseSaveFailure(app, rig, window, viewModel);
            else
            {
                window.ShowActivated = false;
                window.ShowInTaskbar = false;
                window.Opacity = 0;
                window.Show();
                ExerciseDialog(app, window, longMessage: false);
                ExerciseDialog(app, window, longMessage: true);
                ExerciseConfirmation(app, rig, window);
            }
            Console.WriteLine("PASS: close confirmation preserved the current session.");
            return 0;
        }
        finally
        {
            rig.Platform.SessionId = null;
            window.AllowClose = true;
            window.Close();
            app.Shutdown();
            SynchronizationContext.SetSynchronizationContext(context);
        }
    }

    private static void ExerciseSaveFailure(Application app, SessionTestRig rig, MainWindow window, MainWindowViewModel viewModel)
    {
        var blocked = rig.Settings.SettingsPath + ".tmp";
        System.IO.Directory.CreateDirectory(blocked);
        try
        {
            rig.Settings.Update(settings => settings with { ChildSessionNoticeAccepted = true });
            var exit = window.ExitImmediatelyAsync(rig.Service.CaptureSession());
            var prompt = WaitForPrompt(app, window);
            Invoke(prompt, FindButton(prompt, Locale.Get("Common.Cancel"), isCancel: true));
            PumpUntil(app.Dispatcher, () => exit.IsCompleted);
            exit.GetAwaiter().GetResult();
            if (rig.Platform.Logoffs.Count != 0 || viewModel.IsSessionClosing ||
                !rig.Settings.Current.ChildSessionNoticeAccepted || System.IO.File.Exists(rig.Settings.SettingsPath))
                throw new InvalidOperationException("Declining to discard unsaved settings did not leave the session intact.");
        }
        finally
        {
            if (System.IO.Directory.Exists(blocked)) System.IO.Directory.Delete(blocked);
        }
        rig.Settings.Flush();
        using var saved = new DesktopTwin.Services.SettingsService(rig.Settings.SettingsDirectory);
        if (!saved.Current.ChildSessionNoticeAccepted)
            throw new InvalidOperationException("The retained setting could not be saved after the error was fixed.");
    }

    private static void ExerciseConfirmation(Application app, SessionTestRig rig, MainWindow window)
    {
        var method = typeof(MainWindow).GetMethod("ConfirmAndLogoffAsync", BindingFlags.Instance | BindingFlags.NonPublic)
            ?? throw new MissingMethodException("Close confirmation is unavailable.");
        var close = (Task)method.Invoke(window, null)!;
        var prompt = WaitForPrompt(app, window);
        rig.Platform.SessionId = 18;
        Invoke(prompt, FindButton(prompt, Locale.Get("Common.Continue"), isCancel: false));
        var error = WaitForPrompt(app, window);
        var message = Descendants<TextBlock>(Descendants<ScrollViewer>(error).Single()).Single().Text;
        if (!message.Contains("17", StringComparison.Ordinal) || !message.Contains("18", StringComparison.Ordinal))
            throw new InvalidOperationException("The replacement-session error was not shown.");
        Invoke(error, FindButton(error, Locale.Get("Common.GotIt"), isCancel: true));
        PumpUntil(app.Dispatcher, () => close.IsCompleted);
        close.GetAwaiter().GetResult();
        if (rig.Platform.Logoffs.Count != 0 || rig.Platform.SessionId != 18)
            throw new InvalidOperationException("Close confirmation signed out a replacement session.");
    }

    private static void ExerciseDialog(Application app, MainWindow window, bool longMessage)
    {
        var message = longMessage
            ? string.Join("\n", Enumerable.Range(1, 160).Select(i => $"Test line {i}"))
            : "Short test message.";
        var result = Dialogs.ConfirmAsync(message, "DesktopTwin dialog test", "Accept test", "Cancel test");
        var prompt = WaitForPrompt(app, window);
        if (prompt.Owner != window || window.IsEnabled || window.RelativeInput.Captured || window.RelativeInput.Polling)
            throw new InvalidOperationException("The owner can still capture input while a prompt is visible.");
        var primary = FindButton(prompt, "Accept test", isCancel: false);
        var cancel = FindButton(prompt, "Cancel test", isCancel: true);
        if (FocusManager.GetFocusedElement(prompt) != cancel || (prompt.IsActive && !cancel.IsKeyboardFocused))
            throw new InvalidOperationException("The confirmation dialog did not initially focus Cancel.");
        if (prompt.Cursor != Cursors.Arrow || !prompt.ForceCursor)
            throw new InvalidOperationException("The dialog did not specify a visible arrow cursor.");

        var scroll = Descendants<ScrollViewer>(prompt).Single();
        if (Descendants<TextBlock>(scroll).Single().Text != message || scroll.ViewportHeight <= 0)
            throw new InvalidOperationException("The confirmation message is missing or has no visible area.");
        if (longMessage)
        {
            if (scroll.ScrollableHeight <= 0 || scroll.ComputedVerticalScrollBarVisibility != Visibility.Visible)
                throw new InvalidOperationException("Long confirmation text cannot be scrolled.");
            scroll.ScrollToBottom();
            PumpUntil(app.Dispatcher, () => scroll.VerticalOffset >= scroll.ScrollableHeight - 1);
        }
        else if (prompt.MinHeight != 0 || prompt.ActualHeight > 240 || scroll.ScrollableHeight > 0)
            throw new InvalidOperationException($"Short confirmation is not compact (height {prompt.ActualHeight}).");

        var bottom = cancel.TranslatePoint(new Point(0, cancel.ActualHeight), prompt).Y;
        var gap = prompt.ActualHeight - bottom;
        if (gap is < 8 or > 40)
            throw new InvalidOperationException($"Unexpected space below the confirmation buttons ({gap} DIPs).");
        CheckPointer(prompt, primary);
        CheckPointer(prompt, cancel);
        var choice = longMessage ? cancel : primary;
        Invoke(prompt, choice);
        PumpUntil(app.Dispatcher, () => result.IsCompleted);
        if (!window.IsEnabled)
            throw new InvalidOperationException("The owner did not resume after the prompt closed.");
        if (result.GetAwaiter().GetResult() != (choice == primary))
            throw new InvalidOperationException("The confirmation returned the wrong choice.");
    }

    private static void CheckPointer(Window prompt, Button button)
    {
        var center = button.TranslatePoint(new Point(button.ActualWidth / 2, button.ActualHeight / 2), prompt);
        var hit = prompt.InputHitTest(center) as DependencyObject;
        while (hit is FrameworkContentElement content) hit = content.Parent;
        if (!button.IsEnabled || !button.IsVisible || hit is not Visual visual
            || (visual != button && !button.IsAncestorOf(visual)))
            throw new InvalidOperationException($"The center of '{button.Content}' is not clickable.");

        // Exercise WPF's routed cursor selection without moving the user's pointer.
        var query = new QueryCursorEventArgs(Mouse.PrimaryDevice, Environment.TickCount) { RoutedEvent = Mouse.QueryCursorEvent };
        button.RaiseEvent(query);
        if (!query.Handled || query.Cursor != Cursors.Arrow)
            throw new InvalidOperationException($"The cursor over '{button.Content}' is not an arrow.");
    }

    private static Window WaitForPrompt(Application app, MainWindow owner)
    {
        IEnumerable<Window> Prompts() => app.Windows.OfType<Window>().Where(item => item != owner && item.IsVisible && item.IsLoaded);
        PumpUntil(app.Dispatcher, () => Prompts().Any());
        app.Dispatcher.Invoke(() => { }, DispatcherPriority.ApplicationIdle);
        return Prompts().Single();
    }

    private static IEnumerable<T> Descendants<T>(DependencyObject root)
    {
        foreach (var child in LogicalTreeHelper.GetChildren(root).OfType<DependencyObject>())
        {
            if (child is T match) yield return match;
            foreach (var nested in Descendants<T>(child)) yield return nested;
        }
    }

    private static Button FindButton(Window prompt, string label, bool isCancel) =>
        Descendants<Button>(prompt).Single(button => button.IsCancel == isCancel && Equals(button.Content, label));

    private static void Invoke(Window prompt, Button button)
    {
        ((IInvokeProvider)new ButtonAutomationPeer(button)).Invoke();
        PumpUntil(prompt.Dispatcher, () => !prompt.IsVisible);
    }

    private static void PumpUntil(Dispatcher dispatcher, Func<bool> complete)
    {
        var started = Stopwatch.StartNew();
        while (!complete())
        {
            if (started.Elapsed > TimeSpan.FromSeconds(10))
                throw new TimeoutException("Close confirmation did not finish.");
            dispatcher.Invoke(() => { }, DispatcherPriority.ApplicationIdle);
            Thread.Sleep(10);
        }
    }
}
