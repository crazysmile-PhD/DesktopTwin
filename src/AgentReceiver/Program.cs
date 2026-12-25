using System;
using System.Diagnostics;
using System.IO;
using System.IO.Pipes;
using System.Runtime.InteropServices;
using System.Security.Principal;
using System.Text;
using System.Web.Script.Serialization;

namespace DesktopTwin.Agent
{
    internal static class Program
    {
        private const int MaxResponse = 48 * 1024 * 1024;

        [STAThread]
        private static int Main(string[] args)
        {
            int parent, session;
            Guid nonce;
            const string prefix = "DesktopTwin.Agent.";
            if (args.Length != 4 || args[0] != "--child-desktop"
                || !args[1].StartsWith(prefix, StringComparison.Ordinal)
                || !Guid.TryParseExact(args[1].Substring(prefix.Length), "N", out nonce)
                || !int.TryParse(args[2], out parent) || parent < 1
                || !int.TryParse(args[3], out session) || session <= 0
                || session != Process.GetCurrentProcess().SessionId) return 2;
            try
            {
                using (var identity = WindowsIdentity.GetCurrent())
                    if (new WindowsPrincipal(identity).IsInRole(WindowsBuiltInRole.Administrator)) return 3;
                using (var pipe = new NamedPipeClientStream(".", args[1], PipeDirection.InOut,
                    PipeOptions.None, TokenImpersonationLevel.Identification))
                {
                    pipe.Connect(15000);
                    uint server, ownerSession;
                    if (!GetNamedPipeServerProcessId(pipe.SafePipeHandle.DangerousGetHandle(), out server)
                        || parent != server || !ProcessIdToSessionId(server, out ownerSession)
                        || ownerSession == 0 || ownerSession == session) return 4;
                    var reader = new BinaryReader(pipe, Encoding.UTF8, true);
                    var writer = new BinaryWriter(pipe, Encoding.UTF8, true);
                    writer.Write(session);
                    writer.Flush();
                    var json = new JavaScriptSerializer { MaxJsonLength = MaxResponse, RecursionLimit = 8 };
                    while (true)
                    {
                        int length = reader.ReadInt32();
                        if (length <= 0 || length > 4096) return 5;
                        var bytes = reader.ReadBytes(length);
                        if (bytes.Length != length) return 5;
                        var reply = Execute(json, Encoding.UTF8.GetString(bytes));
                        writer.Write(reply.Length);
                        writer.Write(reply);
                        writer.Flush();
                    }
                }
            }
            catch (EndOfStreamException) { return 0; }
            catch (Exception) { return 1; }
        }

        private static byte[] Execute(JavaScriptSerializer json, string request)
        {
            try
            {
                var command = json.Deserialize<AgentAction>(request);
                var result = AgentDesktop.Execute(command);
                var response = Encoding.UTF8.GetBytes(json.Serialize(new { ok = true, result }));
                if (response.Length > MaxResponse) throw new IOException("Screenshot is too large.");
                return response;
            }
            catch (Exception error)
            {
                return Encoding.UTF8.GetBytes(json.Serialize(new { ok = false, error = error.Message }));
            }
        }

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool GetNamedPipeServerProcessId(IntPtr pipe, out uint pid);
        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool ProcessIdToSessionId(uint pid, out uint sessionId);
    }
}
