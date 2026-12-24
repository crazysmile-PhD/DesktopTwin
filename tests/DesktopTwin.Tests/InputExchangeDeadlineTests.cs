using System.ComponentModel;
using System.IO;
using System.Reflection;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using DesktopTwin.Input;
using DesktopTwin.Services;

namespace DesktopTwin.Tests;

public sealed class InputExchangeDeadlineTests
{
    [Fact]
    public void NativeAllocationFailuresAreReportedWithoutRetainingTheOwner()
    {
        using var stop = new CancellationTokenSource();
        var failure = Assert.Throws<Win32Exception>(() => new InputExchangeDeadline(stop.Token, 1000,
            (_, _) => { Marshal.SetLastPInvokeError(8); return IntPtr.Zero; }));
        Assert.Equal(8, failure.NativeErrorCode);
        var expected = new IOException("synthetic allocation failure");
        Assert.Same(expected, Assert.Throws<IOException>(() =>
            new InputExchangeDeadline(stop.Token, 1000, (_, _) => throw expected)));
        stop.Cancel();
    }

    [Fact]
    public void NativeContextDoesNotRootAnAbandonedOwnerAndItsCallbackIsHarmless()
    {
        var abandoned = AbandonOwner();
        using var handle = abandoned.Handle;
        GC.Collect();
        GC.WaitForPendingFinalizers();
        GC.Collect();
        Assert.False(abandoned.Owner.IsAlive);
        var context = Assert.IsType<GCHandle>(Field(handle.GetType(), "_context").GetValue(handle));
        var callback = Assert.IsAssignableFrom<Delegate>(Field(handle.GetType(), "Callback", true).GetValue(null));
        callback.DynamicInvoke(IntPtr.Zero, GCHandle.ToIntPtr(context), handle.DangerousGetHandle());
        GC.KeepAlive(handle);
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static (WeakReference Owner, SafeHandle Handle) AbandonOwner(bool completedExchange = false, bool keepTimer = false)
    {
        var deadline = new InputExchangeDeadline(default);
        if (completedExchange) { deadline.Begin(); deadline.End(keepTimer); }
        var timer = Assert.IsAssignableFrom<SafeHandle>(Field(typeof(InputExchangeDeadline), "_timer").GetValue(deadline));
        return (new WeakReference(deadline), timer);
    }

    private static FieldInfo Field(Type type, string name, bool isStatic = false)
        => Assert.IsAssignableFrom<FieldInfo>(type.GetField(name, BindingFlags.NonPublic | (isStatic ? BindingFlags.Static : BindingFlags.Instance)));

    [Fact]
    public async Task ArmedDeadlineSurvivesCollectionUntilItCancelsThePendingOperation()
    {
        var pending = ArmWithoutCallerRoot();
        GC.Collect();
        GC.WaitForPendingFinalizers();
        GC.Collect();
        Assert.True(pending.Owner.IsAlive, "An armed deadline must keep its cancellation callback reachable.");
        ExpireWithoutCallerRoot(pending.Owner);
        await pending.Cancelled.WaitAsync(TimeSpan.FromSeconds(5));
        for (var attempt = 0; attempt < 100 && pending.Owner.IsAlive; attempt++)
        {
            await Task.Delay(10);
            GC.Collect();
            GC.WaitForPendingFinalizers();
        }
        Assert.False(pending.Owner.IsAlive, "Expiration must release the callback root.");
    }

    [Fact]
    public void CompletedExchangeReleasesItsOwnerWithoutRequiringDisposal()
    {
        var abandoned = AbandonOwner(completedExchange: true);
        using var handle = abandoned.Handle;
        GC.Collect();
        GC.WaitForPendingFinalizers();
        GC.Collect();
        Assert.False(abandoned.Owner.IsAlive);
        GC.KeepAlive(handle);
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static (WeakReference Owner, Task Cancelled) ArmWithoutCallerRoot()
    {
        var deadline = new InputExchangeDeadline(default, 60000);
        var cancelled = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        deadline.Token.Register(() => cancelled.TrySetResult());
        deadline.Begin();
        return (new WeakReference(deadline), cancelled.Task);
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static void ExpireWithoutCallerRoot(WeakReference owner)
    {
        var deadline = Assert.IsType<InputExchangeDeadline>(owner.Target);
        Field(typeof(InputExchangeDeadline), "_expiresAt").SetValue(deadline, 1L);
        deadline.Observe();
    }

    [Fact]
    public void ASharedWakeDoesNotKeepACompletedExchangeAlive()
    {
        var abandoned = AbandonOwner(completedExchange: true, keepTimer: true);
        using var handle = abandoned.Handle;
        GC.Collect();
        GC.WaitForPendingFinalizers();
        GC.Collect();
        Assert.False(abandoned.Owner.IsAlive);
        GC.KeepAlive(handle);
    }

    [DllImport("kernel32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool IsThreadpoolTimerSet(SafeHandle timer);

    [Fact]
    public void ArmedTrafficKeepsOneWakeAndDisarmStopsIt()
    {
        using var deadline = new InputExchangeDeadline(default, 60000);
        var timer = Assert.IsAssignableFrom<SafeHandle>(Field(typeof(InputExchangeDeadline), "_timer").GetValue(deadline));
        for (var i = 0; i < 100; i++)
        {
            deadline.Begin();
            deadline.End(keepTimer: true);
            Assert.True(IsThreadpoolTimerSet(timer));
        }
        deadline.Begin();
        deadline.End();
        Assert.False(IsThreadpoolTimerSet(timer));
        deadline.Observe();
        Assert.False(deadline.Token.IsCancellationRequested);
    }

    [Fact]
    public async Task SuccessfulArmedExchangesReuseTheWakeUntilAnErrorOrDisarm()
    {
        var reply = new byte[RelativeInputProtocol.StatusBytes];
        RelativeInputProtocol.WriteInt32(reply, 0, 17);
        using var stream = new MemoryStream();
        for (var i = 0; i < 4; i++)
        {
            stream.Position += RelativeInputProtocol.PacketBytes;
            stream.Write(reply);
        }
        stream.Position = 0;
        using var transport = new RelativeInputTransport(stream, default);
        var deadline = Field(typeof(RelativeInputTransport), "_deadline").GetValue(transport);
        var timer = Assert.IsAssignableFrom<SafeHandle>(Field(typeof(InputExchangeDeadline), "_timer").GetValue(deadline));
        var arm = new InputPacket(InputOperation.Heartbeat, 1);
        await transport.ExchangeAsync(arm, 17, armed: true);
        Assert.True(IsThreadpoolTimerSet(timer));
        await transport.ExchangeAsync(new(InputOperation.Heartbeat), 17);
        Assert.False(IsThreadpoolTimerSet(timer));
        await transport.ExchangeAsync(arm, 17, armed: true);
        Assert.True(IsThreadpoolTimerSet(timer));
        await Assert.ThrowsAsync<IOException>(() => transport.ExchangeAsync(arm, 18, armed: true).AsTask());
        Assert.False(IsThreadpoolTimerSet(timer));
    }

    [Fact]
    public async Task WakeConsumedBetweenExchangesCannotLeaveTheNextExchangeWithoutATimeout()
    {
        using var deadline = new InputExchangeDeadline(default, 100);
        deadline.Begin();
        deadline.End(keepTimer: true);
        deadline.Observe();
        Assert.False(Assert.IsType<bool>(Field(typeof(InputExchangeDeadline), "_scheduled").GetValue(deadline)));
        Assert.False(deadline.Token.IsCancellationRequested);
        deadline.Begin();
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() =>
            Task.Delay(Timeout.Infinite, deadline.Token).WaitAsync(TimeSpan.FromSeconds(5)));
        deadline.End();
    }

    [Fact]
    public async Task CompletedExchangesDisarmTheDeadlineAndLeaveIdleUncancelled()
    {
        using var deadline = new InputExchangeDeadline(default, 50);
        for (var i = 0; i < 1000; i++) { deadline.Begin(); deadline.End(); }
        await Task.Delay(150);
        Assert.False(deadline.Token.IsCancellationRequested);
        deadline.Begin();
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() =>
            Task.Delay(Timeout.Infinite, deadline.Token).WaitAsync(TimeSpan.FromSeconds(5)));
        deadline.End();
        Assert.ThrowsAny<OperationCanceledException>(deadline.Begin);
    }

    [Fact]
    public void RenewalSurvivesTheOldDeadlineButStillExpires()
    {
        using var deadline = new InputExchangeDeadline(default, 60000);
        var expiresAt = Field(typeof(InputExchangeDeadline), "_expiresAt");
        deadline.Begin();
        expiresAt.SetValue(deadline, 1L);
        deadline.End();
        deadline.Begin();
        deadline.Observe();
        Assert.False(deadline.Token.IsCancellationRequested);
        expiresAt.SetValue(deadline, 1L);
        deadline.Observe();
        Assert.True(deadline.Token.IsCancellationRequested);
        Assert.ThrowsAny<OperationCanceledException>(deadline.Begin);
    }

    [Fact]
    public void QueuedCallbacksCannotExpireANewerOrIdleExchange()
    {
        using var deadline = new InputExchangeDeadline(default, 60000);
        deadline.Begin();
        deadline.End();
        deadline.Observe();
        Assert.False(deadline.Token.IsCancellationRequested);
        deadline.Begin();
        deadline.Observe();
        Assert.False(deadline.Token.IsCancellationRequested);
        deadline.End();
        deadline.Dispose();
        deadline.Observe();
    }

    [Fact]
    public async Task DisposingFromTheCancellationCallbackDoesNotWaitOnItself()
    {
        using var deadline = new InputExchangeDeadline(default, 20);
        var completed = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        using var registration = deadline.Token.Register(() => { deadline.Dispose(); completed.SetResult(); });
        deadline.Begin();
        await completed.Task.WaitAsync(TimeSpan.FromSeconds(5));
        deadline.End();
        Assert.Throws<ObjectDisposedException>(deadline.Begin);
    }

    [Fact]
    public async Task DisposalAndExpirationCanRaceWithoutTouchingFreedContext()
    {
        for (var i = 0; i < 32; i++)
        {
            using var deadline = new InputExchangeDeadline(default, 10);
            deadline.Begin();
            await Task.Delay(10);
            await Task.Run(deadline.Dispose).WaitAsync(TimeSpan.FromSeconds(5));
            deadline.End();
        }
    }

    [Fact]
    public void CancelledParentsAndInvalidDurationsCannotStartAnExchange()
    {
        using var stop = new CancellationTokenSource();
        stop.Cancel();
        using var deadline = new InputExchangeDeadline(stop.Token);
        Assert.ThrowsAny<OperationCanceledException>(deadline.Begin);
        Assert.Throws<ArgumentOutOfRangeException>(() => new InputExchangeDeadline(default, 0));
        Assert.Throws<ArgumentOutOfRangeException>(() => new InputExchangeDeadline(default, 60001));
    }
}
