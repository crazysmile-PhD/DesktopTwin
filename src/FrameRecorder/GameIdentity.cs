// SPDX-License-Identifier: GPL-3.0-only
using System;
using System.Globalization;
using System.Management;
using System.Threading.Tasks;

namespace DesktopTwin.FrameRecorder
{
    // Some games deny even SYNCHRONIZE access. Bracket the capture with two
    // independent creation-time checks, never a blocking WMI call per second.
    internal sealed class GameIdentity
    {
        internal sealed class Snapshot
        {
            internal readonly uint SessionId;
            internal readonly int Pid;
            internal readonly string Name;
            internal readonly string Created;

            internal Snapshot(uint sessionId, int pid, string name, string creationDate)
            {
                SessionId = sessionId;
                Pid = pid;
                Name = name;
                Created = creationDate;
            }
        }

        private readonly uint sessionId;
        private readonly int pid;
        private readonly string processName;
        private readonly Func<int, Snapshot> read;
        private readonly Func<uint, string, int, bool> exists;
        private string created;

        internal GameIdentity(uint sessionId, int pid, string processName)
            : this(sessionId, pid, processName, ReadLocal,
                (session, name, id) => GameCapture.Processes(session, name).ContainsKey(id)) { }

        internal GameIdentity(uint sessionId, int pid, string processName, Func<int, Snapshot> read,
            Func<uint, string, int, bool> exists)
        {
            this.sessionId = sessionId;
            this.pid = pid;
            this.processName = processName;
            this.read = read;
            this.exists = exists;
        }

        internal string Begin() { return Verify(true); }
        internal string Check() { return exists(sessionId, processName, pid) ? null : "identityChanged"; }
        internal string Finish() { return Verify(false); }

        private string Verify(bool first)
        {
            Snapshot process = read(pid);
            if (process == null || string.IsNullOrEmpty(process.Name) || !ValidCreationDate(process.Created))
                return "inaccessible";
            if (process.SessionId != sessionId || process.Pid != pid ||
                !string.Equals(process.Name, processName + ".exe", StringComparison.OrdinalIgnoreCase))
                return "identityChanged";
            if (first) created = process.Created;
            return process.Created == created ? null : "identityChanged";
        }

        // WMI timestamps with wildcard components cannot identify a process generation.
        private static bool ValidCreationDate(string date)
        {
            DateTime value;
            int offset;
            return date != null && date.Length == 25 && (date[21] == '+' || date[21] == '-') &&
                int.TryParse(date.Substring(22), NumberStyles.None, CultureInfo.InvariantCulture, out offset) &&
                DateTime.TryParseExact(date.Substring(0, 21), "yyyyMMddHHmmss.ffffff",
                    CultureInfo.InvariantCulture, DateTimeStyles.None, out value);
        }

        private static Snapshot ReadLocal(int pid)
        {
            // The WMI enumeration timeout alone does not bound connecting to the provider.
            var query = Task.Run(() => QueryLocal(pid));
            try { return query.Wait(5000) ? query.Result : null; }
            catch (AggregateException) { return null; }
        }

        private static Snapshot QueryLocal(int pid)
        {
            using (var searcher = new ManagementObjectSearcher(
                "SELECT ProcessId,SessionId,Name,CreationDate FROM Win32_Process WHERE ProcessId = " +
                pid.ToString(CultureInfo.InvariantCulture)))
            {
                searcher.Options.Timeout = TimeSpan.FromSeconds(3);
                using (var results = searcher.Get())
                {
                    foreach (ManagementObject row in results)
                    using (row)
                    {
                        return new Snapshot((uint)row["SessionId"], checked((int)(uint)row["ProcessId"]),
                            (string)row["Name"], (string)row["CreationDate"]);
                    }
                }
            }
            return null;
        }
    }
}
