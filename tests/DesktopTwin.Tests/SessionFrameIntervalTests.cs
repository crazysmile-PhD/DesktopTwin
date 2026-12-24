using System.IO;
using DesktopTwin.Services;

namespace DesktopTwin.Tests;

public sealed class SessionFrameIntervalTests
{
    [Theory]
    [InlineData(null)]
    [InlineData(0)]
    [InlineData(32)]
    [InlineData(int.MinValue)]
    [InlineData(-1)]
    public void RestoresExactOriginalOnce(int? original)
    {
        var store = new FakeStore(original);
        var lease = SessionFrameInterval.Begin(() => store, out var applied);
        Assert.True(applied);
        Assert.Equal(15, store.Current);
        Assert.Equal(original is int value ? (long)unchecked((uint)value) : -1L, store.Pending);
        Assert.Equal(0, store.Closes);

        lease.Dispose();
        lease.Dispose();
        Assert.Equal(original, store.Current);
        Assert.Null(store.Pending);
        Assert.Equal(new int?[] { 15, original }, store.Writes);
        Assert.Equal(1, store.Closes);
    }

    [Theory]
    [InlineData(15, true)]
    [InlineData("15", false)]
    [InlineData(15L, false)]
    public void ExistingTargetAndUnsupportedTypesNeverChange(object original, bool expected)
    {
        var store = new FakeStore(original);
        SessionFrameInterval.Begin(() => store, out var applied).Dispose();
        Assert.Equal(expected, applied);
        Assert.Equal(original, store.Current);
        Assert.Empty(store.Writes);
        Assert.Equal(0, store.JournalSaves);
        Assert.Equal(1, store.Closes);
    }

    [Fact]
    public void ContendedOrDeniedOpenIsNonFatal()
    {
        SessionFrameInterval.Begin(() => throw new InvalidOperationException(), out var busy).Dispose();
        SessionFrameInterval.Begin(() => throw new UnauthorizedAccessException(), out var denied).Dispose();
        Assert.False(busy);
        Assert.False(denied);
    }

    [Fact]
    public void FailedReadIsNeverInterpretedAsMissing()
    {
        var store = new FakeStore(32) { BeforeRead = _ => throw new IOException() };
        SessionFrameInterval.Begin(() => store, out var applied).Dispose();
        Assert.False(applied);
        Assert.Empty(store.Writes);
        Assert.Equal(1, store.Closes);
    }

    [Fact]
    public void MutationBetweenSnapshotAndWriteIsRespected()
    {
        var store = new FakeStore(null);
        store.BeforeRead = count => { if (count == 2) store.Current = 60; };
        SessionFrameInterval.Begin(() => store, out var applied).Dispose();
        Assert.False(applied);
        Assert.Equal(60, store.Current);
        Assert.Empty(store.Writes);
        Assert.Null(store.Pending);
        Assert.Equal(1, store.Closes);
    }

    [Theory]
    [InlineData(null)]
    [InlineData(60)]
    [InlineData("15")]
    public void ExternalChangeDuringConnectionIsPreserved(object? change)
    {
        var store = new FakeStore(32);
        using (SessionFrameInterval.Begin(() => store, out var applied))
        {
            Assert.True(applied);
            store.Current = change;
        }

        Assert.Equal(change, store.Current);
        Assert.Single(store.Writes);
        Assert.Null(store.Pending);
        Assert.Equal(1, store.Closes);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void FailedWriteOnlyRollsBackWhenNecessary(bool mutated)
    {
        var store = new FakeStore(32);
        store.OnWrite = value =>
        {
            if (mutated) store.Current = value;
            if (value == 15) throw new UnauthorizedAccessException();
        };
        SessionFrameInterval.Begin(() => store, out var applied).Dispose();
        Assert.False(applied);
        Assert.Equal(32, store.Current);
        Assert.Equal(mutated ? new int?[] { 15, 32 } : new int?[] { 15 }, store.Writes);
        Assert.Equal(1, store.Closes);
    }

    [Fact]
    public void FailedVerificationRollsBackBeforeReturning()
    {
        var store = new FakeStore(null)
        {
            BeforeRead = count => { if (count == 3) throw new IOException(); },
        };
        SessionFrameInterval.Begin(() => store, out var applied).Dispose();
        Assert.False(applied);
        Assert.Null(store.Current);
        Assert.Equal(1, store.Closes);
    }

    [Fact]
    public void RetriesAndVerifiesEvenIfLastRestoreThrowsAfterWriting()
    {
        var store = new FakeStore(32);
        var lease = SessionFrameInterval.Begin(() => store, out _);
        store.OnWrite = value =>
        {
            if (store.Writes.Count == 4) store.Current = value;
            throw new IOException();
        };
        lease.Dispose();
        Assert.Equal(32, store.Current);
        Assert.Equal(new int?[] { 15, 32, 32, 32 }, store.Writes);
        Assert.Equal(1, store.Closes);
    }

    [Fact]
    public void PermanentFailureIsReportedAndReleasesGuard()
    {
        var store = new FakeStore(null);
        var lease = SessionFrameInterval.Begin(() => store, out _);
        store.OnWrite = _ => throw new IOException();
        Assert.Throws<InvalidOperationException>(lease.Dispose);
        Assert.Equal(15, store.Current);
        Assert.Equal(-1L, store.Pending);
        Assert.Equal(1, store.Closes);
    }

    [Theory]
    [InlineData(-1L, null)]
    [InlineData(0L, 0)]
    [InlineData(32L, 32)]
    [InlineData(4294967295L, -1)]
    public void StartupRecoversPendingSettingOnlyOnce(long saved, int? original)
    {
        var store = new FakeStore(15) { Pending = saved };
        SessionFrameInterval.RecoverPending(() => store);
        SessionFrameInterval.RecoverPending(() => store);
        Assert.Equal(original, store.Current);
        Assert.Null(store.Pending);
        Assert.Single(store.Writes);
        Assert.Equal(0, store.JournalSaves);
        Assert.Equal(2, store.Closes);
    }

    [Fact]
    public void BeginRecoversBeforeTakingANewSnapshot()
    {
        var store = new FakeStore(15) { Pending = 32 };
        using (SessionFrameInterval.Begin(() => store, out var applied))
        {
            Assert.True(applied);
            Assert.Equal(32L, store.Pending);
            Assert.Equal(15, store.Current);
        }

        Assert.Equal(new int?[] { 32, 15, 32 }, store.Writes);
        Assert.Null(store.Pending);
    }

    [Theory]
    [InlineData(32)]
    [InlineData(null)]
    [InlineData(48)]
    [InlineData("15")]
    public void ObsoleteJournalIsDiscardedWithoutOverwritingCurrentSetting(object? current)
    {
        var store = new FakeStore(current) { Pending = 32 };
        SessionFrameInterval.RecoverPending(() => store);
        Assert.Equal(current, store.Current);
        Assert.Null(store.Pending);
        Assert.Empty(store.Writes);
    }

    [Theory]
    [InlineData(-2L)]
    [InlineData(15L)]
    [InlineData(4294967296L)]
    public void InvalidJournalBlocksMutationButNotStartup(long saved)
    {
        var store = new FakeStore(15) { Pending = saved };
        var warnings = new List<string>();
        SessionFrameInterval.RecoverPending(() => store, warnings.Add);
        Assert.NotEmpty(warnings);
        SessionFrameInterval.Begin(() => store, out var applied).Dispose();
        Assert.False(applied);
        Assert.Equal(saved, store.Pending);
        Assert.Empty(store.Writes);
        Assert.Equal(0, store.JournalSaves);
    }

    [Fact]
    public void FailedJournalFlushPreventsChangingTheInterval()
    {
        var store = new FakeStore(32) { FailSave = true };
        SessionFrameInterval.Begin(() => store, out var applied).Dispose();
        Assert.False(applied);
        Assert.Empty(store.Writes);
        Assert.Equal(32, store.Current);
        Assert.Equal(1, store.Closes);
    }

    [Fact]
    public void FailedStartupRecoveryRetainsJournalForNextAttempt()
    {
        var store = new FakeStore(15) { Pending = 32, OnWrite = _ => throw new IOException() };
        var warnings = new List<string>();
        SessionFrameInterval.RecoverPending(() => store, warnings.Add);
        Assert.NotEmpty(warnings);
        Assert.Equal(32L, store.Pending);
        Assert.Equal(15, store.Current);
        store.OnWrite = null;
        SessionFrameInterval.RecoverPending(() => store);
        Assert.Equal(32, store.Current);
        Assert.Null(store.Pending);
    }

    [Fact]
    public void RecoveryCannotRunWithoutExclusiveAccess()
    {
        var warnings = new List<string>();
        SessionFrameInterval.RecoverPending(() => throw new InvalidOperationException(), warnings.Add);
        Assert.Single(warnings);
    }

    private sealed class FakeStore(object? original) : SessionFrameInterval.IStore
    {
        private int _reads;
        internal object? Current { get; set; } = original;
        internal Action<int>? BeforeRead { get; set; }
        internal Action<int?>? OnWrite { get; set; }
        internal List<int?> Writes { get; } = [];
        internal int Closes { get; private set; }
        internal long? Pending { get; set; }
        internal bool FailSave { get; init; }
        internal int JournalSaves { get; private set; }

        public object? Read()
        {
            BeforeRead?.Invoke(++_reads);
            return Current;
        }

        public void Write(int? value)
        {
            Assert.NotNull(Pending);
            Writes.Add(value);
            if (OnWrite is null) Current = value;
            else OnWrite(value);
        }

        public long? ReadJournal() => Pending;

        public void SaveJournal(long saved)
        {
            Assert.Null(Pending);
            JournalSaves++;
            if (FailSave) throw new IOException();
            Pending = saved;
        }

        public void ClearJournal() => Pending = null;

        public void Dispose() => Closes++;
    }
}
