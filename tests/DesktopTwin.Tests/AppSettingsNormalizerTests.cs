using System.Text.Json;
using DesktopTwin.Models;

namespace DesktopTwin.Tests;

public sealed class AppSettingsNormalizerTests
{
    [Theory]
    [InlineData("""{"SettingsVersion":2,"Session":null}""")]
    [InlineData("""{"SettingsVersion":2,"Window":null}""")]
    [InlineData("""{"SettingsVersion":2,"Launch":null}""")]
    [InlineData("""{"SettingsVersion":2,"Launch":{"RecentTargets":null}}""")]
    [InlineData("""{"SettingsVersion":2,"Launch":{"RecentTargets":[" ",null]}}""")]
    public void MissingCurrentSectionsAreStillRepaired(string json)
    {
        var settings = JsonSerializer.Deserialize<AppSettings>(json)!;
        Assert.True(AppSettingsNormalizer.NormalizeAndMigrate(ref settings));
        Assert.NotNull(settings.Session);
        Assert.NotNull(settings.Window);
        Assert.Empty(settings.Launch.RecentTargets);
        Assert.False(AppSettingsNormalizer.NormalizeAndMigrate(ref settings));
    }

    [Fact]
    public void ValidTargetsKeepTheirSnapshotAndExcessTargetsAreTrimmed()
    {
        var settings = new AppSettings
        {
            SettingsVersion = AppSettings.CurrentVersion,
            Launch = new() { RecentTargets = ["a", "b", "c", "d", "e", "f", "g", "h", "i"] }
        };
        Assert.True(AppSettingsNormalizer.NormalizeAndMigrate(ref settings));
        Assert.Equal(new[] { "a", "b", "c", "d", "e", "f", "g", "h" }, settings.Launch.RecentTargets);
        var normalized = settings;
        Assert.False(AppSettingsNormalizer.NormalizeAndMigrate(ref settings));
        Assert.Same(normalized, settings);
    }

    [Fact]
    public void RepeatedTargetsKeepFirstSpellingAndMakeRoomForLaterPaths()
    {
        var settings = new AppSettings
        {
            SettingsVersion = AppSettings.CurrentVersion,
            Launch = new() { RecentTargets = ["ABC", "abc", " ", "D"] }
        };
        Assert.True(AppSettingsNormalizer.NormalizeAndMigrate(ref settings));
        Assert.Equal(new[] { "ABC", "D" }, settings.Launch.RecentTargets);
    }

    [Fact]
    public void MigrationIsIdempotentAndPreservesLegacyAutomation()
    {
        using var legacy = JsonDocument.Parse("""{"AutoLoginPassword":"old","AutoLoginPasswords":{"USER":"new"}}""");
        var settings = new AppSettings
        {
            Session = new() { SmartSizing = false },
            LegacyAutomation = legacy.RootElement.Clone()
        };

        Assert.True(AppSettingsNormalizer.NormalizeAndMigrate(ref settings));
        Assert.True(settings.Session.SmartSizing);
        Assert.True(JsonElement.DeepEquals(legacy.RootElement, settings.LegacyAutomation!.Value));
        Assert.Equal(AppSettings.CurrentVersion, settings.SettingsVersion);
        Assert.False(AppSettingsNormalizer.NormalizeAndMigrate(ref settings));
    }

    [Theory]
    [InlineData(639, 900)]
    [InlineData(7681, 1440)]
    [InlineData(2560, 479)]
    [InlineData(2560, 4321)]
    public void InvalidDesktopSizesResetAsAPairWithoutChangingOtherChoices(int width, int height)
    {
        var settings = new AppSettings
        {
            SettingsVersion = AppSettings.CurrentVersion,
            Session = new() { DesktopWidth = width, DesktopHeight = height, SmartSizing = false, AudioMuted = true }
        };

        Assert.True(AppSettingsNormalizer.NormalizeAndMigrate(ref settings));
        Assert.Equal(1920, settings.Session.DesktopWidth);
        Assert.Equal(1080, settings.Session.DesktopHeight);
        Assert.False(settings.Session.SmartSizing);
        Assert.True(settings.Session.AudioMuted);
        Assert.False(AppSettingsNormalizer.NormalizeAndMigrate(ref settings));
    }

    [Fact]
    public void FutureVersionIsNotDowngradedAndUserChoicesRemain()
    {
        var settings = new AppSettings
        {
            SettingsVersion = AppSettings.CurrentVersion + 10,
            Session = new() { SmartSizing = true }
        };
        Assert.False(AppSettingsNormalizer.NormalizeAndMigrate(ref settings));
        Assert.True(settings.Session.SmartSizing);
        Assert.Equal(AppSettings.CurrentVersion + 10, settings.SettingsVersion);
    }
}
