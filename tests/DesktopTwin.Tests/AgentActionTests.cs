using System.Text.Json;
using DesktopTwin.Agent;

namespace DesktopTwin.Tests;

public sealed class AgentActionTests
{
    [Fact]
    public void WindowActivationRequiresBothWindowAndProcessIdentity()
    {
        new AgentAction { Command = "windows" }.Validate();
        var action = JsonSerializer.Deserialize<AgentAction>(
            """{"command":"activate","windowId":3000000123,"processId":735}""", JsonSerializerOptions.Web);
        Assert.NotNull(action);
        Assert.Equal(3000000123L, action.WindowId);
        Assert.Equal(735, action.ProcessId);
        action.Validate();
        action.Command = "press";
        action.Key = "Enter";
        Assert.Throws<ArgumentException>(action.Validate);
        action.Command = "activate";
        action.ProcessId = 0;
        Assert.Throws<ArgumentException>(action.Validate);
        action.ProcessId = 21;
        action.WindowId = 0;
        Assert.Throws<ArgumentException>(action.Validate);
        action.WindowId = -1;
        Assert.Throws<ArgumentException>(action.Validate);
    }

    [Fact]
    public void MissingPointDoesNotBecomeAnUpperLeftClick()
    {
        var action = JsonSerializer.Deserialize<AgentAction>("""{"command":"tap"}""", JsonSerializerOptions.Web);
        Assert.NotNull(action);
        Assert.Equal(1, action.Count);
        Assert.Equal("left", action.Button);
        Assert.Throws<ArgumentException>(action.Validate);
        action.X = action.Y = 0;
        action.Validate();
        action.ValidateBounds(1, 1);
    }

    [Fact]
    public void MousePointsAndDragEndpointsMustFitTheCurrentScreenshot()
    {
        var action = new AgentAction { Command = "drag", X = 0, Y = 0 };
        Assert.Throws<ArgumentException>(action.Validate);
        action.EndX = 1919;
        action.EndY = 1079;
        action.Validate();
        action.ValidateBounds(1920, 1080);
        Assert.Throws<ArgumentException>(() => action.ValidateBounds(1919, 1080));
        Assert.Throws<ArgumentException>(() => action.ValidateBounds(1920, 1079));
        action.Command = "move";
        action.X = 1920;
        Assert.Throws<ArgumentException>(() => action.ValidateBounds(1920, 1080));
        action.X = 0;
        action.Y = -1;
        Assert.Throws<ArgumentException>(action.Validate);
    }

    [Fact]
    public void ButtonsRepetitionAndWheelAreBounded()
    {
        var action = new AgentAction { Command = "tap", Button = "right", Count = 2, X = 0, Y = 1 };
        action.Validate();
        action.Button = "middle";
        action.Validate();
        action.Button = "other";
        Assert.Throws<ArgumentException>(action.Validate);
        action.Button = "left";
        action.Count = 3;
        Assert.Throws<ArgumentOutOfRangeException>(action.Validate);
        action.Command = "drag";
        action.Count = 2;
        Assert.Throws<ArgumentOutOfRangeException>(action.Validate);
        action.Command = "scroll";
        Assert.Throws<ArgumentOutOfRangeException>(action.Validate);
        action.Delta = -1200;
        action.Validate();
        action.Delta = 1200;
        action.Validate();
        action.Delta++;
        Assert.Throws<ArgumentOutOfRangeException>(action.Validate);
    }

    [Fact]
    public void UnicodeTextAcceptsPairsAndRejectsUnsupportedControlCharacters()
    {
        var action = new AgentAction { Command = "type", Text = "繁體中文😀\r\n\t" };
        action.Validate();
        action.Text = new string('字', 512);
        action.Validate();
        foreach (var text in new[] { new string('字', 513), "", "\0", "\u001B", "\uD83D", "\uDE00" })
        {
            action.Text = text;
            Assert.Throws<ArgumentException>(action.Validate);
        }
    }

    [Fact]
    public void OnlyNamedDesktopActionsAndExplicitKeySequencesAreAccepted()
    {
        new AgentAction { Command = "screenshot" }.Validate();
        Assert.Throws<ArgumentException>(new AgentAction { Command = "exec" }.Validate);
        var action = new AgentAction { Command = "press", Key = "alt+F4" };
        Assert.Equal(new ushort[] { 0x12, 0x73 }, action.KeySequence());
        action.Key = "Shift+Tab";
        Assert.Equal(new ushort[] { 0x10, 9 }, action.KeySequence());
        action.Key = "Ctrl+A";
        Assert.Equal(new ushort[] { 0x11, 'A' }, action.KeySequence());
        foreach (var key in new[] { "A", "0", "Left", "Escape", "Enter", "Space", "Ctrl+Shift+S" })
        {
            action.Key = key;
            action.Validate();
        }
        foreach (var key in new[] { "", "Ctrl+Alt+Delete", "Win+R", "Alt", "0x5B", "Ctrl+Alt+W", "Ctrl+S+Enter", "Return+X" })
        {
            action.Key = key;
            Assert.Throws<ArgumentException>(action.Validate);
        }
    }
}
