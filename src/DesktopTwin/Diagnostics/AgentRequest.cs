using System;
using System.Text.Json.Serialization;
using DesktopTwin.Agent;

namespace DesktopTwin.Diagnostics;

[JsonUnmappedMemberHandling(JsonUnmappedMemberHandling.Disallow)]
internal sealed class AgentRequest : AgentAction
{
    public bool EnableChildSessions { get; set; }
    public string? ExitToken { get; set; }
    public bool Logoff { get; set; }

    internal void ValidateRequest()
    {
        if (Command != "exit" && (Logoff || ExitToken is not null))
            throw new ArgumentException("Only exit accepts logoff or exitToken.");
        if (Command != "connect" && EnableChildSessions)
            throw new ArgumentException("Only connect accepts enableChildSessions.");
        switch (Command)
        {
            case "state":
            case "fps":
            case "connect":
            case "launch_target":
                return;
            case "exit":
                if (string.IsNullOrWhiteSpace(ExitToken))
                    throw new ArgumentException("Read state before exit and supply exitToken.");
                return;
            default:
                Validate();
                break;
        }
    }
}
