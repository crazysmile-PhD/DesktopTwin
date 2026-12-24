using System;
using System.Collections.Immutable;
using System.Linq;

namespace DesktopTwin.Models;

internal static class AppSettingsNormalizer
{
    internal static bool NormalizeAndMigrate(ref AppSettings settings)
    {
        if (settings is { SettingsVersion: >= AppSettings.CurrentVersion, Session: not null,
            Window: not null, Launch.RecentTargets: { } targets } && AreTargetsValid(targets)) return false;

        var session = settings.Session ?? new SessionSettings();
        var window = settings.Window ?? new WindowSettings();
        var launch = settings.Launch ?? new LaunchSettings();
        var recent = (launch.RecentTargets ?? []).Where(path => !string.IsNullOrWhiteSpace(path))
            .Distinct(StringComparer.OrdinalIgnoreCase).Take(LaunchSettings.MaxRecentTargets).ToImmutableList();

        if (settings.SettingsVersion < 2)
        {
            session = session with { AutomaticDesktopSize = true, SmartSizing = true };
            window = window with { SmallWindowMode = false };
        }

        settings = settings with
        {
            SettingsVersion = Math.Max(settings.SettingsVersion, AppSettings.CurrentVersion),
            Session = session,
            Launch = launch with { RecentTargets = recent },
            Window = window
        };
        return true;
    }

    private static bool AreTargetsValid(ImmutableList<string> targets)
    {
        if (targets.Count > LaunchSettings.MaxRecentTargets) return false;
        for (var i = 0; i < targets.Count; i++)
        {
            var path = targets[i];
            if (string.IsNullOrWhiteSpace(path)) return false;
            for (var j = 0; j < i; j++)
                if (string.Equals(path, targets[j], StringComparison.OrdinalIgnoreCase)) return false;
        }
        return true;
    }
}
