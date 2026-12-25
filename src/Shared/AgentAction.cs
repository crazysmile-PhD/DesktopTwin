using System;
using System.Collections.Generic;

namespace DesktopTwin.Agent
{
    internal class AgentAction
    {
        public string Command { get; set; }
        public int X { get; set; }
        public int Y { get; set; }
        public int EndX { get; set; }
        public int EndY { get; set; }
        public int Delta { get; set; }
        public string Text { get; set; }
        public string Key { get; set; }
        public string Button { get; set; }
        public int Count { get; set; }
        public long WindowId { get; set; }
        public int ProcessId { get; set; }

        public AgentAction()
        {
            Command = Text = Key = string.Empty;
            Button = "left";
            Count = 1;
            X = Y = EndX = EndY = -1;
        }

        internal void Validate()
        {
            if (Command != "activate" && (WindowId != 0 || ProcessId != 0))
                throw new ArgumentException("Only activate accepts windowId and processId.");
            switch (Command)
            {
                case "windows":
                case "screenshot": return;
                case "activate":
                    if (WindowId <= 0 || ProcessId <= 0)
                        throw new ArgumentException("Use the windowId and processId from a current windows result.");
                    return;
                case "press": KeySequence(); return;
                case "type": ValidateText(); return;
                case "scroll":
                    if (Delta == 0 || Delta < -1200 || Delta > 1200)
                        throw new ArgumentOutOfRangeException("Delta");
                    break;
                case "drag":
                case "tap":
                    if (Count != 1 && (Command != "tap" || Count != 2))
                        throw new ArgumentOutOfRangeException("Count");
                    if (Button != "left" && Button != "right" && Button != "middle")
                        throw new ArgumentException("Expected left, right or middle.", "Button");
                    break;
                case "move": break;
                default: throw new ArgumentException("Unknown child desktop command.", "Command");
            }
            ValidateBounds(int.MaxValue, int.MaxValue);
        }

        internal void ValidateBounds(int width, int height)
        {
            if (X < 0 || Y < 0 || X >= width || Y >= height)
                throw new ArgumentException("A point inside the child screenshot is required.");
            if (Command == "drag" && (EndX < 0 || EndY < 0 || EndX >= width || EndY >= height))
                throw new ArgumentException("The drag endpoint must be inside the child screenshot.");
        }

        private void ValidateText()
        {
            if (string.IsNullOrEmpty(Text) || Text.Length > 512)
                throw new ArgumentException("Expected 1 to 512 UTF-16 code units.", "Text");
            for (var i = 0; i < Text.Length; i++)
            {
                var c = Text[i];
                if (char.IsSurrogatePair(Text, i)) { i++; continue; }
                if (char.IsSurrogate(c) || (char.IsControl(c) && c != '\n' && c != '\r' && c != '\t'))
                    throw new ArgumentException("Unsupported character in text.", "Text");
            }
        }

        private static readonly HashSet<char> ControlLetters = new HashSet<char>("ACFLNOSTVWXYZ");
        private static readonly Dictionary<string, ushort> SpecialKeys = new Dictionary<string, ushort>
        {
            { "BACKSPACE", 0x08 }, { "TAB", 0x09 }, { "ENTER", 0x0D }, { "ESCAPE", 0x1B },
            { "SPACE", 0x20 }, { "PAGEUP", 0x21 }, { "PAGEDOWN", 0x22 }, { "END", 0x23 },
            { "HOME", 0x24 }, { "LEFT", 0x25 }, { "UP", 0x26 }, { "RIGHT", 0x27 },
            { "DOWN", 0x28 }, { "INSERT", 0x2D }, { "DELETE", 0x2E },
            { "F1", 0x70 }, { "F2", 0x71 }, { "F3", 0x72 }, { "F4", 0x73 },
            { "F5", 0x74 }, { "F6", 0x75 }, { "F7", 0x76 }, { "F8", 0x77 },
            { "F9", 0x78 }, { "F10", 0x79 }, { "F11", 0x7A }, { "F12", 0x7B }
        };

        internal ushort[] KeySequence()
        {
            const ushort shift = 0x10, ctrl = 0x11, alt = 0x12;
            var name = (Key ?? string.Empty).ToUpperInvariant();
            ushort key;
            if (SpecialKeys.TryGetValue(name, out key)) return new[] { key };
            if (name.Length == 1 && ((name[0] >= 'A' && name[0] <= 'Z') || (name[0] >= '0' && name[0] <= '9')))
                return new ushort[] { name[0] };
            if (name.Length == 6 && name.StartsWith("CTRL+", StringComparison.Ordinal)
                && ControlLetters.Contains(name[5]))
                return new ushort[] { ctrl, name[5] };
            switch (name)
            {
                case "CTRL+SHIFT+S": return new ushort[] { ctrl, shift, 'S' };
                case "CTRL+TAB": return new[] { ctrl, SpecialKeys["TAB"] };
                case "SHIFT+TAB": return new[] { shift, SpecialKeys["TAB"] };
                case "SHIFT+ENTER": return new[] { shift, SpecialKeys["ENTER"] };
                case "ALT+F4": return new[] { alt, SpecialKeys["F4"] };
                case "ALT+TAB": return new[] { alt, SpecialKeys["TAB"] };
                default: throw new ArgumentException("Unsupported key or key combination.", "Key");
            }
        }
    }
}
