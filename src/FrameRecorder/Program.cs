// SPDX-License-Identifier: GPL-3.0-only
using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Web.Script.Serialization;
using DesktopTwin.Diagnostics;
using Reading = DesktopTwin.Diagnostics.RdpFrameMeter.Reading;

namespace DesktopTwin.FrameRecorder
{
    internal static class Program
    {
        private const string Header = "utc,sessionId,elapsedSeconds,inputFps,outputFps,encodeMs," +
            "serverSkippedPerSecond,clientSkippedPerSecond,networkSkippedPerSecond";
        private static readonly CultureInfo Invariant = CultureInfo.InvariantCulture;
        private static readonly Encoding Utf8 = new UTF8Encoding(false);

        private sealed class Options
        {
            internal int Seconds = 60;
            internal string Directory = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "FPS");
            internal string ProcessName;
            internal string GameName;
            internal int GamePid;
            internal bool List;

            internal void Parse(string[] args)
            {
                if (args.Length == 1 && args[0] == "--list") { List = true; return; }
                var seen = new HashSet<string>(StringComparer.Ordinal);
                for (int i = 0; i < args.Length; i += 2)
                {
                    string option = args[i];
                    if (!seen.Add(option)) throw new ArgumentException("Duplicate option: " + option);
                    if (i + 1 == args.Length || string.IsNullOrWhiteSpace(args[i + 1]) ||
                        args[i + 1].StartsWith("--", StringComparison.Ordinal))
                        throw new ArgumentException("Missing value for " + option);
                    string value = args[i + 1];
                    switch (option)
                    {
                        case "--seconds":
                            if (!int.TryParse(value, NumberStyles.None, Invariant, out Seconds) || Seconds < 1 || Seconds > 3600)
                                throw new ArgumentException("--seconds must be an integer from 1 to 3600.");
                            break;
                        case "--out":
                            Directory = Path.GetFullPath(value);
                            break;
                        case "--game-pid":
                            if (!int.TryParse(value, NumberStyles.None, Invariant, out GamePid) || GamePid < 1)
                                throw new ArgumentException("--game-pid requires a positive process ID.");
                            break;
                        case "--game":
                        case "--process":
                            if (value.EndsWith(".exe", StringComparison.OrdinalIgnoreCase))
                                value = value.Substring(0, value.Length - 4);
                            if (string.IsNullOrWhiteSpace(value) || value.Length > 255 || value != value.Trim() ||
                                value.EndsWith(".", StringComparison.Ordinal) || value.IndexOfAny(Path.GetInvalidFileNameChars()) >= 0)
                                throw new ArgumentException(option + " requires an executable name without a path or wildcard.");
                            if (option == "--game") GameName = value;
                            else ProcessName = value;
                            break;
                        default:
                            throw new ArgumentException("Expected --list or [--seconds 1..3600] [--out folder] [--process name | --game name | --game-pid id].");
                    }
                }
                if (seen.Count(key => key == "--process" || key == "--game" || key == "--game-pid") > 1)
                    throw new ArgumentException("Choose only one of --process, --game or --game-pid.");
            }
        }

        private static int Main(string[] args)
        {
            return Run(args, ActiveChild, RdpFrameMeter.Measure, ProcessColumns);
        }

        internal static int Run(string[] args, Func<uint> activeChild,
            Func<int, Action<Reading>, CancellationToken, Reading> measure, Func<string, uint, string> processColumns)
        {
            var options = new Options();
            DateTime started = DateTime.UtcNow;
            string prefix = "DesktopTwin-" + started.ToString("yyyyMMdd-HHmmss-fff'Z'", Invariant) + "-" +
                Guid.NewGuid().ToString("N").Substring(0, 12);
            string csv = null;
            uint? sessionId = null;
            int written = 0;
            int exitCode = 2;
            object response;
            try
            {
                options.Parse(args);
                exitCode = 1;
                sessionId = activeChild();
                if (options.List)
                {
                    var processes = GameCapture.Processes(sessionId.Value, null)
                        .Select(p => new { pid = p.Key, name = p.Value }).ToArray();
                    if (activeChild() != sessionId) throw new InvalidOperationException("Child session changed.");
                    WriteOutput(new JavaScriptSerializer().Serialize(new { ok = true, sessionId, processes }));
                    return 0;
                }
                Directory.CreateDirectory(options.Directory);
                string path = Path.Combine(options.Directory, prefix + ".csv");
                Reading summary;
                var game = options.GameName != null || options.GamePid != 0 ? new GameCapture() : null;
                using (game)
                using (var writer = CreateNew(path))
                {
                    csv = path;
                    writer.AutoFlush = true;
                    writer.WriteLine(Header + (game != null ? ",gamePid,gameFrames,gameFps,gameStatus" :
                        options.ProcessName == null ? "" : ",processId,workingSetBytes"));
                    if (game != null) game.Start(sessionId.Value, options.GameName, options.GamePid, options.Seconds);
                    bool completed = false;
                    try
                    {
                        summary = measure(options.Seconds, delegate(Reading sample)
                        {
                            string utc = DateTime.UtcNow.ToString("o", Invariant);
                            if (activeChild() != sessionId) throw new InvalidOperationException("Child session changed during recording.");
                            string extra = options.ProcessName == null ? "" : processColumns(options.ProcessName, sessionId.Value);
                            string row = string.Format(Invariant, "{0},{1},{2},{3},{4},{5},{6},{7},{8}{9}",
                                utc, sessionId, sample.ElapsedSeconds, sample.InputFps, sample.OutputFps, sample.EncodeMs,
                                sample.ServerSkippedPerSecond, sample.ClientSkippedPerSecond, sample.NetworkSkippedPerSecond, extra);
                            if (game == null) writer.WriteLine(row);
                            else game.Add(sample, row);
                            written++;
                        }, CancellationToken.None);
                        if (activeChild() != sessionId) throw new InvalidOperationException("Child session changed during recording.");
                        completed = true;
                    }
                    finally { if (game != null) game.Finish(writer, completed); }
                }
                bool ok = game == null || game.Status == "ok";
                var report = new Dictionary<string, object> {
                    { "ok", ok }, { "startUtc", started.ToString("o", Invariant) }, { "endUtc", DateTime.UtcNow.ToString("o", Invariant) },
                    { "sessionId", sessionId }, { "csv", csv }, { "process", options.ProcessName }, { "sampleCount", summary.SampleCount },
                    { "elapsedSeconds", summary.ElapsedSeconds }, { "inputFps", summary.InputFps }, { "outputFps", summary.OutputFps },
                    { "encodeMs", summary.EncodeMs }, { "serverSkippedPerSecond", summary.ServerSkippedPerSecond },
                    { "clientSkippedPerSecond", summary.ClientSkippedPerSecond }, { "networkSkippedPerSecond", summary.NetworkSkippedPerSecond }
                };
                if (game != null)
                {
                    report.Add("gamePid", game.Pid);
                    report.Add("gameStatus", game.Status);
                    report.Add("gameSampleCount", game.SampleCount);
                    report.Add("gameFrames", game.SampleCount == 0 ? null : (long?)game.Total);
                    report.Add("gameFps", game.Fps);
                    if (!ok) report.Add("error", "Incomplete game FPS: " + game.Status);
                }
                response = report;
                exitCode = ok ? 0 : 1;
            }
            catch (Exception error)
            {
                response = new { ok = false, error = error.Message, utc = DateTime.UtcNow.ToString("o", Invariant),
                    sessionId, csv, sampleCount = written };
            }

            var serializer = new JavaScriptSerializer();
            string json = serializer.Serialize(response);
            if (options.List) { WriteOutput(json); return exitCode; }
            try
            {
                Directory.CreateDirectory(options.Directory);
                using (var writer = CreateNew(Path.Combine(options.Directory, prefix + ".json"))) writer.WriteLine(json);
            }
            catch (Exception error)
            {
                json = serializer.Serialize(new { ok = false, error = "Could not save report: " + error.Message,
                    recording = response });
                if (exitCode == 0) exitCode = 1;
            }
            WriteOutput(json);
            return exitCode;
        }

        private static void WriteOutput(string json)
        {
            using (var output = new StreamWriter(Console.OpenStandardOutput(), Utf8)) output.WriteLine(json);
        }

        private static StreamWriter CreateNew(string path)
        {
            return new StreamWriter(new FileStream(path, FileMode.CreateNew, FileAccess.Write, FileShare.Read), Utf8);
        }

        private static string ProcessColumns(string name, uint sessionId)
        {
            var matches = new SortedDictionary<int, long>();
            foreach (Process process in Process.GetProcessesByName(name))
            {
                using (process)
                {
                    try
                    {
                        if (process.SessionId == sessionId) matches[process.Id] = process.WorkingSet64;
                    }
                    catch (InvalidOperationException) { }
                    catch (Win32Exception) { }
                }
            }
            return "," + string.Join("|", matches.Keys.Select(id => id.ToString(Invariant))) +
                "," + string.Join("|", matches.Values.Select(bytes => bytes.ToString(Invariant)));
        }

        private static uint ActiveChild()
        {
            uint id;
            if (!WTSGetChildSessionId(out id))
            {
                int error = Marshal.GetLastWin32Error();
                if (error != 1168) throw new Win32Exception(error, "WTSGetChildSessionId failed (" + error + ").");
                id = uint.MaxValue;
            }
            if (id == uint.MaxValue || id == 0)
                throw new InvalidOperationException("No child session. Connect DesktopTwin before recording.");
            const int WtsConnectState = 8, WtsActive = 0;
            IntPtr buffer;
            int bytes;
            if (!WTSQuerySessionInformationW(IntPtr.Zero, id, WtsConnectState, out buffer, out bytes))
                throw new InvalidOperationException("Cannot query child session state (Win32 " + Marshal.GetLastWin32Error() + ").");
            try
            {
                if (buffer == IntPtr.Zero || bytes < sizeof(int) || Marshal.ReadInt32(buffer) != WtsActive)
                    throw new InvalidOperationException("Child session is not active. Reconnect DesktopTwin before recording.");
                return id;
            }
            finally { WTSFreeMemory(buffer); }
        }

        [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
        [DllImport("wtsapi32.dll", ExactSpelling = true, SetLastError = true)]
        private static extern bool WTSGetChildSessionId(out uint sessionId);

        [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
        [DllImport("wtsapi32.dll", ExactSpelling = true, SetLastError = true)]
        private static extern bool WTSQuerySessionInformationW(IntPtr server, uint sessionId, int infoClass,
            out IntPtr buffer, out int bytes);

        [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
        [DllImport("wtsapi32.dll", ExactSpelling = true)]
        private static extern void WTSFreeMemory(IntPtr buffer);
    }
}
