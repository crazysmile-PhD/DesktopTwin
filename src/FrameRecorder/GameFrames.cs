// SPDX-License-Identifier: GPL-3.0-only
using System;
using System.Collections.Generic;
using System.Globalization;

namespace DesktopTwin.FrameRecorder
{
    // ETW output can precede the matching PDH sample or arrive in batches afterwards.
    // Place events by Present time, never by the time a line reached the reader.
    internal sealed class GameFrames
    {
        private const int FrameLimit = 65536;

        private sealed class Interval
        {
            internal long Start, End;
            internal int Maximum, Total;
            internal Dictionary<ulong, HashSet<long>> Chains = new Dictionary<ulong, HashSet<long>>();
        }

        private readonly int pid;
        private readonly List<Interval> intervals = new List<Interval>();
        private readonly List<KeyValuePair<long, ulong>> pending = new List<KeyValuePair<long, ulong>>();
        private int columns, process, chain, time, type;
        private int retained, oldest;
        internal string Failure { get; private set; }
        internal bool HasFrames { get { return pending.Count != 0; } }

        internal GameFrames(int pid) { this.pid = pid; }

        internal void Accept(string line)
        {
            if (Failure != null || string.IsNullOrWhiteSpace(line)) return;
            string[] values = line.Split(',');
            if (columns == 0)
            {
                columns = values.Length;
                process = Array.IndexOf(values, "ProcessID");
                chain = Array.IndexOf(values, "SwapChainAddress");
                time = Array.IndexOf(values, "TimeInQPC");
                type = Array.IndexOf(values, "FrameType");
                if (values[0] != "Application" || process < 1 || chain < 1 || time < 1 || type < 1)
                    Failure = "invalidTrace";
                return;
            }

            // PresentMon prints the executable name first, without escaping commas.
            int offset = values.Length - columns;
            int id;
            if (offset < 0 || !int.TryParse(values[offset + process], NumberStyles.None, CultureInfo.InvariantCulture, out id))
            {
                Failure = "invalidTrace";
                return;
            }
            if (id != pid || values[offset + type] != "Application") return;
            string address = values[offset + chain];
            long qpc;
            ulong swapChain;
            if (!long.TryParse(values[offset + time], NumberStyles.None, CultureInfo.InvariantCulture, out qpc) || qpc <= 0 ||
                !address.StartsWith("0x", StringComparison.OrdinalIgnoreCase) ||
                !ulong.TryParse(address.Substring(2), NumberStyles.HexNumber, CultureInfo.InvariantCulture, out swapChain))
            {
                Failure = "invalidTrace";
                return;
            }
            if (intervals.Count == 0 || qpc >= intervals[intervals.Count - 1].End)
            {
                if (pending.Count >= FrameLimit) Failure = "traceOverflow";
                else pending.Add(new KeyValuePair<long, ulong>(qpc, swapChain));
                return;
            }
            for (int i = intervals.Count - 1; i >= 0; --i)
            {
                if (qpc < intervals[i].Start) continue;
                Record(intervals[i], qpc, swapChain);
                break;
            }
        }

        private void Record(Interval interval, long qpc, ulong swapChain)
        {
            if (interval.Chains == null) { Failure = "traceDelayed"; return; }
            HashSet<long> times;
            if (!interval.Chains.TryGetValue(swapChain, out times))
                interval.Chains.Add(swapChain, times = new HashSet<long>());
            // A game may have separate presentation chains for menus or video.
            if (!times.Add(qpc)) return;
            interval.Maximum = Math.Max(interval.Maximum, times.Count);
            ++interval.Total;
            ++retained;

            // A batch can arrive many seconds late. Limit stored timestamps rather
            // than discarding an interval after a fixed number of seconds.
            while (retained > FrameLimit)
            {
                var expired = intervals[oldest++];
                retained -= expired.Total;
                expired.Chains = null;
            }
        }

        internal void AddInterval(long startQpc, long endQpc)
        {
            var interval = new Interval { Start = startQpc, End = endQpc };
            intervals.Add(interval);
            int keep = 0;
            for (int i = 0; i < pending.Count; ++i)
            {
                var frame = pending[i];
                if (frame.Key >= endQpc) pending[keep++] = frame;
                else if (frame.Key >= startQpc) Record(interval, frame.Key, frame.Value);
            }
            pending.RemoveRange(keep, pending.Count - keep);
        }

        internal int Count(int index) { return intervals[index].Maximum; }
    }
}
