using System;
using System.Windows.Threading;

namespace DesktopTwin.View;

internal sealed class DispatcherDebounce
{
    private readonly DispatcherTimer _timer;
    private readonly TimeSpan _delay;
    private readonly Action _action;
    private readonly TimeProvider _clock;
    private long _queuedAt;

    internal DispatcherDebounce(Dispatcher dispatcher, TimeSpan delay, Action action, TimeProvider? clock = null)
    {
        _delay = delay;
        _action = action;
        _clock = clock ?? TimeProvider.System;
        _timer = new DispatcherTimer(DispatcherPriority.Background, dispatcher);
        _timer.Tick += (_, _) => Tick();
    }

    internal void Queue()
    {
        _queuedAt = _clock.GetTimestamp();
        if (_timer.IsEnabled) return;
        _timer.Interval = _delay;
        _timer.Start();
    }

    internal void Stop() => _timer.Stop();

    internal void Tick()
    {
        if (!_timer.IsEnabled) return;
        var remaining = _delay - _clock.GetElapsedTime(_queuedAt);
        if (remaining > TimeSpan.Zero)
        {
            _timer.Interval = TimeSpan.FromMilliseconds(Math.Ceiling(remaining.TotalMilliseconds));
            return;
        }
        _timer.Stop();
        _action();
    }
}
