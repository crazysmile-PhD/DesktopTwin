// SPDX-License-Identifier: GPL-3.0-only
// The same file also compiles with the Windows .NET Framework command-line compiler.
using System;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Threading;

namespace DesktopTwin.Diagnostics
{
    internal static class RdpFrameMeter
    {
        private const uint MoreData = 0x800007D2;
        private const uint DoubleNoCap = 0x00000200 | 0x00008000;
        private static readonly string[] Paths = {
            @"\RemoteFX Graphics(*)\Input Frames/Second",
            @"\RemoteFX Graphics(*)\Output Frames/Second",
            @"\RemoteFX Graphics(*)\Average Encoding Time",
            @"\RemoteFX Graphics(*)\Frames Skipped/Second - Insufficient Server Resources",
            @"\RemoteFX Graphics(*)\Frames Skipped/Second - Insufficient Client Resources",
            @"\RemoteFX Graphics(*)\Frames Skipped/Second - Insufficient Network Resources"
        };

        internal sealed class Reading
        {
            // Per-sample boundaries in the same performance-counter clock as ETW.
            internal long StartQpc { get; set; }
            internal long EndQpc { get; set; }
            public double ElapsedSeconds { get; private set; }
            public int SampleCount { get; private set; }
            public double InputFps { get; private set; }
            public double OutputFps { get; private set; }
            public double EncodeMs { get; private set; }
            public double ServerSkippedPerSecond { get; private set; }
            public double ClientSkippedPerSecond { get; private set; }
            public double NetworkSkippedPerSecond { get; private set; }
            internal Reading(double[] sum, double elapsed, int count)
            {
                ElapsedSeconds = Math.Round(elapsed, 6);
                SampleCount = count;
                InputFps = Math.Round(sum[0] / elapsed, 3);
                OutputFps = Math.Round(sum[1] / elapsed, 3);
                EncodeMs = Math.Round(sum[2] / elapsed, 3);
                ServerSkippedPerSecond = Math.Round(sum[3] / elapsed, 3);
                ClientSkippedPerSecond = Math.Round(sum[4] / elapsed, 3);
                NetworkSkippedPerSecond = Math.Round(sum[5] / elapsed, 3);
            }
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct Value { internal uint Status; internal double Number; }
        [StructLayout(LayoutKind.Sequential)]
        private struct Item { internal IntPtr Name; internal Value Counter; }

        [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
        [DllImport("pdh.dll", ExactSpelling = true)]
        private static extern uint PdhOpenQueryW(IntPtr source, UIntPtr data, out IntPtr query);
        [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
        [DllImport("pdh.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
        private static extern uint PdhAddEnglishCounterW(IntPtr query, string path, UIntPtr data, out IntPtr counter);
        [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
        [DllImport("pdh.dll", ExactSpelling = true)]
        private static extern uint PdhCollectQueryData(IntPtr query);
        [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
        [DllImport("pdh.dll", ExactSpelling = true)]
        private static extern uint PdhGetFormattedCounterArrayW(IntPtr counter, uint format,
            ref uint bytes, out uint count, IntPtr buffer);
        [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
        [DllImport("pdh.dll", ExactSpelling = true)]
        private static extern uint PdhGetRawCounterArrayW(IntPtr counter, ref uint bytes, out uint count, IntPtr buffer);
        [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
        [DllImport("pdh.dll", ExactSpelling = true)]
        private static extern uint PdhCloseQuery(IntPtr query);

        private static void RequireSuccess(uint status)
        {
            if (status != 0) throw new InvalidOperationException(
                "RemoteFX Graphics is unavailable. Check that the desktop is connected and its counters are readable.");
        }

        // Reject ambiguous attribution, counter resets and partial reads. Never turn missing data into zero.
        private static double ReadOne(IntPtr handle, bool raw, ref string instance)
        {
            uint size = 0, count;
            uint status = raw
                ? PdhGetRawCounterArrayW(handle, ref size, out count, IntPtr.Zero)
                : PdhGetFormattedCounterArrayW(handle, DoubleNoCap, ref size, out count, IntPtr.Zero);
            if (status != MoreData || size < 8 || size > 1024 * 1024)
                throw new InvalidOperationException("No readable RemoteFX graphics data.");
            IntPtr memory = Marshal.AllocHGlobal(checked((int)size));
            try
            {
                RequireSuccess(raw
                    ? PdhGetRawCounterArrayW(handle, ref size, out count, memory)
                    : PdhGetFormattedCounterArrayW(handle, DoubleNoCap, ref size, out count, memory));
                if (count != 1) throw new InvalidOperationException("Exactly one RemoteFX graphics instance is required.");
                string name = Marshal.PtrToStringUni(Marshal.ReadIntPtr(memory)) ?? string.Empty;
                if (name.Length == 0 || name.Equals("_Total", StringComparison.OrdinalIgnoreCase) ||
                    (instance.Length != 0 && !name.Equals(instance, StringComparison.OrdinalIgnoreCase)))
                    throw new InvalidOperationException("RemoteFX instance changed or could not be identified.");
                instance = name;
                if (raw) return 0; // The first raw sample establishes identity only.
                Value value = Marshal.PtrToStructure<Item>(memory).Counter;
                if (value.Status > 1 || double.IsNaN(value.Number) || double.IsInfinity(value.Number) || value.Number < 0)
                    throw new InvalidOperationException("Invalid performance counter sample.");
                return value.Number;
            }
            finally { Marshal.FreeHGlobal(memory); }
        }

        public static Reading Measure(int seconds, CancellationToken cancellation)
        {
            return Measure(seconds, delegate(Reading ignored) { }, cancellation);
        }

        internal static Reading Measure(int seconds, Action<Reading> onSample, CancellationToken cancellation)
        {
#if NET8_0_OR_GREATER
            ArgumentOutOfRangeException.ThrowIfLessThan(seconds, 1);
            ArgumentOutOfRangeException.ThrowIfGreaterThan(seconds, 3600);
#else
            if (seconds < 1 || seconds > 3600) throw new ArgumentOutOfRangeException("seconds");
#endif
            cancellation.ThrowIfCancellationRequested();
            IntPtr query;
            RequireSuccess(PdhOpenQueryW(IntPtr.Zero, UIntPtr.Zero, out query));
            try
            {
                IntPtr[] handles = new IntPtr[Paths.Length];
                for (int i = 0; i < Paths.Length; ++i)
                    RequireSuccess(PdhAddEnglishCounterW(query, Paths[i], UIntPtr.Zero, out handles[i]));
                RequireSuccess(PdhCollectQueryData(query));
                long origin = Stopwatch.GetTimestamp();
                string instance = string.Empty;
                ReadOne(handles[0], true, ref instance);
                long previous = origin;
                double[] total = new double[handles.Length];
                for (int i = 1; i <= seconds; ++i)
                {
                    double delay = i * 1000.0 - (Stopwatch.GetTimestamp() - origin) * 1000.0 / Stopwatch.Frequency;
                    if (delay > 0) cancellation.WaitHandle.WaitOne((int)Math.Ceiling(delay));
                    cancellation.ThrowIfCancellationRequested();
                    RequireSuccess(PdhCollectQueryData(query));
                    long end = Stopwatch.GetTimestamp();
                    double interval = (end - previous) / (double)Stopwatch.Frequency;
                    if (interval < 0.5 || interval > 1.5)
                        throw new InvalidOperationException("Sampling paused. Start a new measurement.");
                    double[] bucket = new double[handles.Length];
                    for (int j = 0; j < handles.Length; ++j)
                    {
                        bucket[j] = ReadOne(handles[j], false, ref instance) * interval;
                        total[j] += bucket[j];
                    }
                    onSample(new Reading(bucket, interval, 1) { StartQpc = previous, EndQpc = end });
                    previous = end;
                }
                return new Reading(total, (previous - origin) / (double)Stopwatch.Frequency, seconds);
            }
            finally
            {
                if (PdhCloseQuery(query) != 0)
                    Trace.TraceWarning("Failed to close the RemoteFX counter query.");
            }
        }
    }
}
