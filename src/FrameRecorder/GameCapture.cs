// SPDX-License-Identifier: GPL-3.0-only
using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Threading;
using Microsoft.Win32.SafeHandles;
using Reading = DesktopTwin.Diagnostics.RdpFrameMeter.Reading;

namespace DesktopTwin.FrameRecorder
{
    internal sealed class GameCapture : IDisposable
    {
        private const string Digest = "809C339627136CB618B1C702A330045614D90BED42A9A4C74F0D817D8142845A";
        private readonly string session = "DesktopTwin_" + Guid.NewGuid().ToString("N");
        private readonly string tool = Path.Combine(AppDomain.CurrentDomain.BaseDirectory,
            "PresentMon", "PresentMon-2.6.1-x64.exe");
        private readonly List<string> rows = new List<string>();
        private readonly List<double> elapsed = new List<double>();
        private SafeWaitHandle target;
        private GameIdentity identity;
        private FileStream verified;
        private Process monitor;
        private GameFrames frames;
        private long earliestStop;
        private bool needsStop;
        private volatile bool lost;
        private int validIntervals;
        private double validSeconds;
        private string failure;

        internal int? Pid { get; private set; }
        internal int SampleCount { get; private set; }
        internal long Total { get; private set; }
        internal double? Fps { get { return Rate(Total, validSeconds); } }
        internal string Status { get; private set; }

        internal static SortedDictionary<int, string> Processes(uint sessionId, string name)
        {
            var choices = new SortedDictionary<int, string>();
            foreach (Process p in name == null ? Process.GetProcesses() : Process.GetProcessesByName(name))
            {
                using (p)
                {
                    try { if (p.SessionId == sessionId) choices.Add(p.Id, p.ProcessName); }
                    catch (InvalidOperationException) { }
                    catch (Win32Exception) { }
                }
            }
            return choices;
        }

        internal void Start(uint sessionId, string name, int requestedPid, int seconds)
        {
            Status = "ok";
            try
            {
                var choices = Processes(sessionId, name);
                if (choices.Count == 0 || (requestedPid != 0 && !choices.ContainsKey(requestedPid)))
                {
                    failure = "notFound";
                    return;
                }
                if (requestedPid == 0 && choices.Count != 1) { failure = "ambiguous"; return; }
                int pid = requestedPid == 0 ? choices.Keys.First() : requestedPid;
                // Retain the identity without requiring VM access or opening game memory.
                target = OpenProcess(0x00100000 /* SYNCHRONIZE */, false, pid);
                int error = Marshal.GetLastWin32Error();
                if (target.IsInvalid)
                {
                    const int AccessDenied = 5;
                    if (error != AccessDenied) { failure = "inaccessible"; return; }
                    identity = new GameIdentity(sessionId, pid, choices[pid]);
                    failure = identity.Begin();
                    if (failure != null) return;
                }
                else
                {
                    uint current;
                    if (!ProcessIdToSessionId(pid, out current) || current != sessionId ||
                        WaitForSingleObject(target, 0) != 258 /* WAIT_TIMEOUT */)
                    {
                        failure = "exited";
                        return;
                    }
                }
                Pid = pid;
                if (!File.Exists(tool)) { failure = "presentMonMissing"; return; }
                verified = File.OpenRead(tool);
                using (var sha = SHA256.Create())
                {
                    if (BitConverter.ToString(sha.ComputeHash(verified)).Replace("-", "") != Digest)
                    {
                        failure = "presentMonMismatch";
                        return;
                    }
                }
                frames = new GameFrames(pid);
                // Leave time for trace startup and delayed ETW buffers. A hard time limit
                // also bounds the lifetime of the trace if the recorder itself is closed.
                int setupAndDrainSeconds = identity == null ? 6 : 9;
                earliestStop = Stopwatch.GetTimestamp() + (seconds + setupAndDrainSeconds) * Stopwatch.Frequency;
                monitor = Process.Start(ToolInfo(string.Format(CultureInfo.InvariantCulture,
                    "--process_id {0} --output_stdout --qpc_time --no_console_stats --no_track_input " +
                    "--no_track_gpu --track_frame_type --timed {1} --terminate_after_timed", pid, seconds + setupAndDrainSeconds)));
                needsStop = true;
                bool ready = false;
                monitor.OutputDataReceived += delegate(object sender, DataReceivedEventArgs e) {
                    lock (frames)
                    {
                        frames.Accept(e.Data);
                        if (!ready && (frames.HasFrames || e.Data == null))
                        {
                            ready = true;
                            Monitor.PulseAll(frames);
                        }
                    }
                };
                monitor.ErrorDataReceived += delegate(object sender, DataReceivedEventArgs e) {
                    string line = e.Data ?? "";
                    if (line.Contains("ETW buffers were lost") || line.Contains("ETW events were lost") ||
                        line.Contains("overflowed present events")) lost = true;
                };
                monitor.BeginOutputReadLine();
                monitor.BeginErrorReadLine();
                // Wait for a real submission or EOF. An idle game must not block RDP.
                lock (frames)
                {
                    if (!ready) Monitor.Wait(frames, 2000);
                }
                if (monitor.HasExited) failure = "traceUnavailable";
            }
            catch (Win32Exception) { failure = "traceUnavailable"; }
            catch (IOException) { failure = "traceUnavailable"; }
            catch (UnauthorizedAccessException) { failure = "traceUnavailable"; }
            catch (CryptographicException) { failure = "traceUnavailable"; }
        }

        private ProcessStartInfo ToolInfo(string arguments)
        {
            return new ProcessStartInfo(tool, "--session_name " + session + " " + arguments) {
                WorkingDirectory = Path.GetDirectoryName(tool), UseShellExecute = false, CreateNoWindow = true,
                RedirectStandardOutput = true, RedirectStandardError = true
            };
        }

        internal void Add(Reading sample, string row)
        {
            rows.Add(row);
            elapsed.Add(sample.ElapsedSeconds);
            if (failure != null) return;
            if (identity != null)
            {
                failure = identity.Check();
                if (failure != null) return;
            }
            else if (WaitForSingleObject(target, 0) != 258) { failure = "exited"; return; }
            if (monitor.HasExited) { failure = "traceUnavailable"; return; }
            if (sample.EndQpc > earliestStop - Stopwatch.Frequency) { failure = "traceDelayed"; return; }
            lock (frames) frames.AddInterval(sample.StartQpc, sample.EndQpc);
            ++validIntervals;
        }

        private static double? Rate(long count, double seconds)
        {
            return count == 0 || seconds <= 0 ? (double?)null : Math.Round(count / seconds, 3);
        }

        internal void Finish(StreamWriter writer, bool completed)
        {
            // Verify before draining PresentMon so a normal exit during teardown
            // does not invalidate the last sample. Unverified rows retain RDP only.
            if (completed && identity != null && failure == null) failure = identity.Finish();
            if (monitor != null)
            {
                if (!completed || !monitor.WaitForExit(identity == null ? 8000 : 14000))
                {
                    Stop();
                    failure = "traceInterrupted";
                }
                else
                {
                    monitor.WaitForExit(); // Drain asynchronous stdout/stderr callbacks.
                    needsStop = monitor.ExitCode != 0;
                    if (needsStop) { Stop(); failure = "traceUnavailable"; }
                    else if (lost) failure = "traceLost";
                    else if (frames.Failure != null) failure = frames.Failure;
                }
            }
            if (failure != null && failure != "exited") validIntervals = 0;
            Status = failure ?? "ok";
            for (int i = 0; i < rows.Count; ++i)
            {
                int count = i < validIntervals ? frames.Count(i) : 0;
                string status = i >= validIntervals ? failure : count > 0 ? "ok" : "noFrames";
                if (count > 0)
                {
                    Total += count;
                    validSeconds += elapsed[i];
                    ++SampleCount;
                }
                else if (Status == "ok") Status = status;
                writer.WriteLine(string.Format(CultureInfo.InvariantCulture, "{0},{1},{2},{3},{4}",
                    rows[i], Pid, count > 0 ? (int?)count : null, Rate(count, elapsed[i]), status));
            }
        }

        // Abort only this recorder's uniquely named trace, never an existing profiler.
        private void Stop()
        {
            if (!needsStop) return;
            try
            {
                using (var stop = Process.Start(ToolInfo("--terminate_existing_session")))
                {
                    if (!stop.WaitForExit(2000)) stop.Kill();
                    else needsStop = stop.ExitCode != 0 && stop.ExitCode != 7;
                }
                if (!monitor.WaitForExit(2000)) monitor.Kill();
            }
            catch (InvalidOperationException) { }
            catch (Win32Exception) { }
        }

        public void Dispose()
        {
            Stop();
            if (monitor != null) monitor.Dispose();
            if (verified != null) verified.Dispose();
            if (target != null) target.Dispose();
        }

        [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
        [DllImport("kernel32.dll", ExactSpelling = true, SetLastError = true)]
        private static extern SafeWaitHandle OpenProcess(uint access, bool inherit, int pid);
        [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
        [DllImport("kernel32.dll", ExactSpelling = true)]
        private static extern uint WaitForSingleObject(SafeWaitHandle handle, uint timeout);
        [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
        [DllImport("kernel32.dll", ExactSpelling = true)]
        private static extern bool ProcessIdToSessionId(int pid, out uint sessionId);
    }
}
