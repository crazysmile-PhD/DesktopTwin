using System;
using System.IO;
using System.Runtime.InteropServices;
using System.Security;
using System.Threading;
using Microsoft.Win32;
using Microsoft.Win32.SafeHandles;

namespace DesktopTwin.Services;

internal static class SessionFrameInterval
{
    private const int Target = 15;
    private const string ValueName = "DWMFRAMEINTERVAL";
    private const long Missing = -1;
    private static readonly IDisposable NoChange = new Lease(null, Missing, null);

    internal static void RecoverPending() =>
        RecoverPending(RegistryStore.Open, static message => AppLog.Warn(message));

    internal static void RecoverPending(Func<IStore> open, Action<string>? warn = null)
    {
        try
        {
            using var store = open();
            Recover(store, warn);
        }
        catch (Exception exception) when (IsStoreError(exception))
        {
            warn?.Invoke($"无法检查或恢复上次的 DWMFRAMEINTERVAL：{exception.GetType().Name}。");
        }
    }

    private static bool Recover(IStore store, Action<string>? warn)
    {
        if (store.ReadJournal() is not long saved) return true;
        if (saved is < Missing or > uint.MaxValue or Target)
            throw new InvalidOperationException("DWMFRAMEINTERVAL 恢复记录无效。");
        return Restore(store, saved, warn);
    }

    internal static IDisposable Begin() => Begin(out _);

    internal static IDisposable Begin(out bool applied) =>
        Begin(RegistryStore.Open, out applied, static message => AppLog.Warn(message));

    internal static IDisposable Begin(Func<IStore> open, out bool applied, Action<string>? warn = null)
    {
        applied = false;
        IStore? store = null;
        Lease? lease = null;
        try
        {
            store = open();
            if (!Recover(store, warn)) return NoChange;
            var original = store.Read();
            if (original is Target)
            {
                applied = true;
                return NoChange;
            }

            if (original is not null and not int)
            {
                warn?.Invoke("DWMFRAMEINTERVAL 类型不支持，跳过临时设置。");
                return NoChange;
            }

            // A QWORD holds every DWORD bit pattern plus a distinct missing-value marker.
            long saved = original is int value ? unchecked((uint)value) : Missing;
            store.SaveJournal(saved);
            if (store.ReadJournal() != saved)
                throw new IOException("无法验证 DWMFRAMEINTERVAL 恢复记录。");
            if (!Equals(original, store.Read()))
            {
                store.ClearJournal();
                warn?.Invoke("DWMFRAMEINTERVAL 已被修改，跳过临时设置。");
                return NoChange;
            }

            // Arm rollback before the first write, including writes that fail after mutation.
            lease = new Lease(store, saved, warn);
            store.Write(Target);
            if (store.Read() is not Target)
            {
                warn?.Invoke("DWMFRAMEINTERVAL 临时设置校验失败。");
                return NoChange;
            }

            applied = true;
            return lease;
        }
        catch (Exception exception) when (IsStoreError(exception))
        {
            warn?.Invoke($"无法临时设置 DWMFRAMEINTERVAL：{exception.GetType().Name}。");
            return NoChange;
        }
        finally
        {
            if (lease is null) store?.Dispose();
            else if (!applied) lease.Dispose();
        }
    }

    private static bool IsStoreError(Exception exception) =>
        exception is IOException or UnauthorizedAccessException or SecurityException
            or InvalidOperationException or WaitHandleCannotBeOpenedException
            or ArgumentException or DllNotFoundException or EntryPointNotFoundException;

    private sealed class Lease(IStore? store, long saved, Action<string>? warn) : IDisposable
    {
        public void Dispose()
        {
            using var owner = Interlocked.Exchange(ref store, null);
            if (owner is not null) Restore(owner, saved, warn);
        }
    }

    private static bool Restore(IStore owner, long saved, Action<string>? warn)
    {
        int? original = saved == Missing ? null : unchecked((int)saved);
        const int MaxWrites = 3;
        Exception? error = null;
        // The final read also covers a successful write followed by an exception.
        for (var attempt = 0; attempt <= MaxWrites; attempt++)
        {
            try
            {
                if (owner.ReadJournal() != saved) break;
                var current = owner.Read();
                if (current is not Target)
                {
                    // A superseded journal must never undo a future deliberate setting of 15.
                    var restored = Equals(current, original);
                    if (!restored) warn?.Invoke("DWMFRAMEINTERVAL 已被外部修改，保留新值。");
                    owner.ClearJournal();
                    return restored;
                }

                if (attempt < MaxWrites) owner.Write(original);
            }
            catch (Exception exception) when (IsStoreError(exception))
            {
                error = exception;
            }
        }

        const string Message = "无法确认 DWMFRAMEINTERVAL 已还原，请检查系统设置。";
        warn?.Invoke(Message);
        throw new InvalidOperationException(Message, error);
    }

    internal interface IStore : IDisposable
    {
        // Missing = null, DWORD = int (including the high bit), any other type is read-only.
        object? Read();
        void Write(int? value);
        long? ReadJournal();
        void SaveJournal(long saved);
        void ClearJournal();
    }

    private sealed class RegistryStore(RegistryKey key, Mutex gate) : IStore
    {
        private const string KeyPath = @"SYSTEM\CurrentControlSet\Control\Terminal Server\WinStations";
        private const string JournalPath = @"SOFTWARE\DesktopTwin";
        private const string JournalName = "PendingDwmFrameInterval";

        internal static RegistryStore Open()
        {
            // Only the creator may write. Keep the named object alive through verification.
            var mutex = new Mutex(false, @"Global\DesktopTwin.SessionFrameInterval", out var created);
            try
            {
                if (!created) throw new InvalidOperationException("其他分身正在设置帧间隔。");
                var registryKey = Registry.LocalMachine.OpenSubKey(KeyPath, writable: true)
                    ?? throw new IOException("无法打开 WinStations。");
                return new RegistryStore(registryKey, mutex);
            }
            catch
            {
                mutex.Dispose();
                throw;
            }
        }

        public object? Read()
        {
            // GetValue alone can also return null for unsupported types.
            if (!Array.Exists(key.GetValueNames(), static name =>
                    string.Equals(name, ValueName, StringComparison.OrdinalIgnoreCase))) return null;
            if (key.GetValueKind(ValueName) == RegistryValueKind.DWord &&
                key.GetValue(ValueName, null, RegistryValueOptions.DoNotExpandEnvironmentNames) is int value)
                return value;
            return RegistryValueKind.Unknown;
        }

        public void Write(int? value)
        {
            if (value.HasValue) key.SetValue(ValueName, value.Value, RegistryValueKind.DWord);
            else key.DeleteValue(ValueName, throwOnMissingValue: false);
        }

        public long? ReadJournal()
        {
            using var journal = Registry.LocalMachine.OpenSubKey(JournalPath);
            if (journal is null || !Array.Exists(journal.GetValueNames(), static name =>
                    string.Equals(name, JournalName, StringComparison.OrdinalIgnoreCase))) return null;
            if (journal.GetValueKind(JournalName) != RegistryValueKind.QWord ||
                journal.GetValue(JournalName, null, RegistryValueOptions.DoNotExpandEnvironmentNames) is not long saved)
                throw new InvalidOperationException("DWMFRAMEINTERVAL 恢复记录类型无效。");
            return saved;
        }

        public void SaveJournal(long saved)
        {
            using var journal = Registry.LocalMachine.CreateSubKey(JournalPath);
            journal.SetValue(JournalName, saved, RegistryValueKind.QWord);
            Flush(journal);
        }

        public void ClearJournal()
        {
            // SYSTEM and SOFTWARE are separate hives. Persist the restored value first.
            Flush(key);
            using var journal = Registry.LocalMachine.OpenSubKey(JournalPath, writable: true)
                ?? throw new IOException("无法打开 DWMFRAMEINTERVAL 恢复记录。");
            journal.DeleteValue(JournalName);
            Flush(journal);
        }

        // Force a durable flush even after DeleteValue or reopening the key after a crash.
        private static void Flush(RegistryKey registryKey)
        {
            int status = RegFlushKey(registryKey.Handle);
            if (status != 0) throw new IOException($"RegFlushKey 失败，状态码 {status}。");
        }

        [DllImport("advapi32.dll", ExactSpelling = true)]
        [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
        private static extern int RegFlushKey(SafeRegistryHandle key);

        public void Dispose()
        {
            try { key.Dispose(); }
            finally { gate.Dispose(); }
        }
    }
}
