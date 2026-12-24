using System;
using System.Collections.Immutable;
using System.Linq;

namespace DesktopTwin.Models;

internal static class AppSettingsNormalizer
{
    internal static bool NormalizeAndMigrate(ref AppSettings settings)
    {
        var session = settings.Session ?? new SessionSettings();
        var validSize = SessionSettings.IsValidDesktopSize(session.DesktopWidth, session.DesktopHeight);
        if (validSize && settings is { SettingsVersion: >= AppSettings.CurrentVersion, Session.LegacyAutomaticSize: null,
            Window: not null, Launch.RecentTargets: { } targets } && AreTargetsValid(targets)) return false;

        var window = settings.Window ?? new WindowSettings();
        var launch = settings.Launch ?? new LaunchSettings();
        var recent = (launch.RecentTargets ?? []).Where(path => !string.IsNullOrWhiteSpace(path))
            .Distinct(StringComparer.OrdinalIgnoreCase).Take(LaunchSettings.MaxRecentTargets).ToImmutableList();

        var preV2 = settings.SettingsVersion < 2;
        settings = settings with
        {
            SettingsVersion = Math.Max(settings.SettingsVersion, AppSettings.CurrentVersion),
            Session = session with
            {
                DesktopWidth = validSize ? session.DesktopWidth : SessionSettings.DefaultDesktopWidth,
                DesktopHeight = validSize ? session.DesktopHeight : SessionSettings.DefaultDesktopHeight,
                SmartSizing = preV2 || session.LegacyAutomaticSize == true || session.SmartSizing,
                LegacyAutomaticSize = null
            },
            Launch = launch with { RecentTargets = recent },
            Window = preV2 ? window with { SmallWindowMode = false } : window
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
