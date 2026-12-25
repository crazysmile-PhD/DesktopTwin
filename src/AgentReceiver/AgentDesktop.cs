using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Drawing;
using System.Drawing.Imaging;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using Microsoft.Win32.SafeHandles;

namespace DesktopTwin.Agent
{
    internal static class AgentDesktop
    {
        private const uint KeyUp = 2, Unicode = 4, Extended = 1;
        private static readonly int InputSize = Marshal.SizeOf(typeof(Input));

        internal static object Execute(AgentAction action)
        {
            action.Validate();
            RequireInputDesktop();
            int awareness;
            Marshal.ThrowExceptionForHR(GetProcessDpiAwareness(IntPtr.Zero, out awareness));
            if (awareness != 2) Marshal.ThrowExceptionForHR(SetProcessDpiAwareness(2));
            if (action.Command == "windows") return ListWindows();
            if (action.Command == "activate") return Activate(action);
            var width = GetSystemMetrics(0);
            var height = GetSystemMetrics(1);
            if (width < 1 || height < 1 || (long)width * height > 7680L * 4320)
                throw new InvalidOperationException("The child screen size is unavailable or unsupported.");
            if (action.Command == "screenshot") return Capture(width, height);
            RequireReleasedModifiers();
            if (action.Command == "type" || action.Command == "press")
            {
                RequireOrdinaryWindow(GetForegroundWindow());
                if (action.Command == "type") TypeText(action.Text);
                else Press(action.KeySequence());
            }
            else
            {
                action.ValidateBounds(width, height);
                PointAction(action);
            }
            return new { applied = true };
        }

        private static object ListWindows()
        {
            var windows = new List<object>();
            var truncated = false;
            var foreground = GetForegroundWindow();
            var complete = EnumWindows(delegate(IntPtr window, IntPtr unused)
            {
                uint pid;
                NativeRect rect;
                if (!TryGetWindow(window, out pid, out rect)) return true;
                var name = new StringBuilder(129);
                if (GetClassName(window, name, name.Capacity) == 0) return true;
                var className = name.ToString();
                if (className.Equals("Edit", StringComparison.OrdinalIgnoreCase)
                    || className.StartsWith("RichEdit", StringComparison.OrdinalIgnoreCase)
                    || className.Equals("tooltips_class32", StringComparison.OrdinalIgnoreCase)) return true;
                if (windows.Count >= 128) { truncated = true; return false; }
                var caption = new StringBuilder(161);
                GetWindowText(window, caption, caption.Capacity);
                windows.Add(new
                {
                    id = window.ToInt64(), pid, title = caption.ToString(), className,
                    bounds = new { x = rect.Left, y = rect.Top, width = rect.Right - rect.Left, height = rect.Bottom - rect.Top },
                    enabled = IsWindowEnabled(window), foreground = foreground == window, minimized = IsIconic(window),
                    ownerId = GetWindow(window, 4).ToInt64()
                });
                return true;
            }, IntPtr.Zero);
            if (!complete && !truncated) throw new InvalidOperationException("Cannot enumerate child windows.");
            RequireInputDesktop();
            return new { windows, truncated };
        }

        private static bool TryGetWindow(IntPtr window, out uint pid, out NativeRect rect)
        {
            pid = 0;
            rect = new NativeRect();
            int cloaked;
            const int dwmCloaked = 14;
            return IsWindowVisible(window) && GetWindowRect(window, out rect)
                && rect.Right > rect.Left && rect.Bottom > rect.Top
                && DwmGetWindowAttribute(window, dwmCloaked, out cloaked, sizeof(int)) == 0 && cloaked == 0
                && GetWindowThreadProcessId(window, out pid) != 0 && pid > 0 && pid <= int.MaxValue
                && IsOrdinaryProcess(pid);
        }

        private static object Activate(AgentAction action)
        {
            var target = IntPtr.Zero;
            EnumWindows(delegate(IntPtr window, IntPtr unused)
            {
                if (window.ToInt64() != action.WindowId) return true;
                target = window;
                return false;
            }, IntPtr.Zero);
            RequireTarget(target, action.ProcessId);
            if (IsIconic(target))
            {
                ShowWindowAsync(target, 9);
                for (var i = 0; i < 25 && IsIconic(target); i++) Thread.Sleep(10);
                RequireTarget(target, action.ProcessId);
            }
            if (!IsIconic(target))
            {
                const uint keepSizeAndPosition = 0x0001 | 0x0002, noActivate = 0x0010, keepOwnerOrder = 0x0200, async = 0x4000;
                SetWindowPos(target, IntPtr.Zero, 0, 0, 0, 0, keepSizeAndPosition | noActivate | keepOwnerOrder | async);
                SetForegroundWindow(target);
                for (var i = 0; i < 25 && GetForegroundWindow() != target; i++) Thread.Sleep(10);
            }
            RequireTarget(target, action.ProcessId);
            return new { id = action.WindowId, pid = action.ProcessId, foreground = target == GetForegroundWindow(),
                minimized = IsIconic(target) };
        }

        private static void RequireTarget(IntPtr target, int processId)
        {
            RequireInputDesktop();
            NativeRect rect;
            uint pid;
            if (target == IntPtr.Zero || !TryGetWindow(target, out pid, out rect) || pid != processId || !IsWindowEnabled(target))
                throw new InvalidOperationException("Target window is unavailable, disabled or changed. Refresh windows.");
        }

        private static object Capture(int width, int height)
        {
            using (var image = new Bitmap(width, height, PixelFormat.Format24bppRgb))
            using (var stream = new MemoryStream())
            {
                using (var graphics = Graphics.FromImage(image))
                {
                    var source = GetDC(IntPtr.Zero);
                    if (source == IntPtr.Zero) throw new InvalidOperationException("The child screen is unavailable.");
                    try
                    {
                        var target = graphics.GetHdc();
                        try
                        {
                            const int copyLayeredWindows = 0x00CC0020 | 0x40000000;
                            if (!BitBlt(target, 0, 0, width, height, source, 0, 0, copyLayeredWindows))
                                throw new Win32Exception(Marshal.GetLastWin32Error(), "Cannot capture the child screen.");
                        }
                        finally { graphics.ReleaseHdc(target); }
                    }
                    finally { ReleaseDC(IntPtr.Zero, source); }
                }
                RequireInputDesktop();
                var png = width * height <= 4096 * 2160;
                image.Save(stream, png ? ImageFormat.Png : ImageFormat.Jpeg);
                if (stream.Length > 35 * 1024 * 1024)
                    throw new InvalidOperationException("The screenshot exceeds the response limit.");
                return new { width, height, format = png ? "png" : "jpeg",
                    data = Convert.ToBase64String(stream.GetBuffer(), 0, (int)stream.Length) };
            }
        }

        private static void RequireInputDesktop()
        {
            const uint readObjects = 1;
            var input = OpenInputDesktop(0, false, readObjects);
            if (input == IntPtr.Zero) throw new InvalidOperationException("The interactive desktop is unavailable.");
            try
            {
                if (!IsDefaultDesktop(input) || !IsDefaultDesktop(GetThreadDesktop(GetCurrentThreadId())))
                    throw new InvalidOperationException("Only the default interactive desktop can be controlled.");
            }
            finally { CloseDesktop(input); }
        }

        private static bool IsDefaultDesktop(IntPtr desktop)
        {
            var name = new StringBuilder(64);
            int needed;
            return GetUserObjectInformation(desktop, 2, name, name.Capacity * 2, out needed)
                && string.Equals(name.ToString(), "Default", StringComparison.OrdinalIgnoreCase);
        }

        private static void RequireOrdinaryWindow(IntPtr window)
        {
            uint pid;
            if (window == IntPtr.Zero || GetWindowThreadProcessId(window, out pid) == 0)
                throw new InvalidOperationException("The target window is unavailable.");
            if (!IsOrdinaryProcess(pid))
                throw new InvalidOperationException("Only verified, non-elevated windows can receive input.");
        }

        private static bool IsOrdinaryProcess(uint pid)
        {
            using (var process = OpenProcess(0x1000, false, pid))
            {
                SafeAccessTokenHandle token;
                if (process.IsInvalid || !OpenProcessToken(process, 8, out token)) return false;
                using (token)
                {
                    int elevated, size;
                    const int tokenElevation = 20;
                    return GetTokenInformation(token, tokenElevation, out elevated, sizeof(int), out size) && elevated == 0;
                }
            }
        }

        private static void RequireReleasedModifiers()
        {
            foreach (var key in new[] { 0x10, 0x11, 0x12, 0x5B, 0x5C, 1, 2, 4 })
                if (GetAsyncKeyState(key) < 0)
                    throw new InvalidOperationException("Release held modifiers and mouse buttons before sending input.");
        }

        private static void PointAction(AgentAction action)
        {
            var start = new Point(action.X, action.Y);
            RequireOrdinaryWindow(WindowFromPoint(start));
            if (action.Command == "drag")
                RequireOrdinaryWindow(WindowFromPoint(new Point(action.EndX, action.EndY)));
            MoveTo(start);
            if (action.Command == "move") return;
            RequireOrdinaryWindow(WindowFromPoint(start));
            if (action.Command == "scroll")
            {
                Send(new[] { Mouse(0x800, unchecked((uint)action.Delta)) });
                return;
            }

            var down = action.Button == "left" ? 2u : action.Button == "right" ? 8u : 32u;
            if (action.Command == "drag")
            {
                Send(new[] { Mouse(down) });
                try
                {
                    const int steps = 12;
                    for (var i = 1; i <= steps; i++)
                    {
                        Thread.Sleep(12);
                        RequireInputDesktop();
                        MoveTo(new Point(start.X + (action.EndX - start.X) * i / steps,
                            start.Y + (action.EndY - start.Y) * i / steps));
                    }
                }
                finally { Send(new[] { Mouse(down * 2) }); }
                return;
            }

            var events = new Input[2 * action.Count];
            for (var i = 0; i < events.Length; i += 2)
            {
                events[i] = Mouse(down);
                events[i + 1] = Mouse(down * 2);
            }
            Send(events);
        }

        private static void MoveTo(Point point)
        {
            Point actual;
            if (!SetCursorPos(point.X, point.Y) || !GetCursorPos(out actual) || actual != point)
                throw new InvalidOperationException("The cursor could not reach the requested point.");
        }

        private static void Press(ushort[] keys)
        {
            var events = new Input[keys.Length * 2];
            for (var i = 0; i < keys.Length; i++)
            {
                var key = keys[i];
                var flags = key >= 0x21 && key <= 0x2E ? Extended : 0;
                events[i] = Keyboard(key, 0, flags);
                events[events.Length - 1 - i] = Keyboard(key, 0, flags | KeyUp);
            }
            Send(events, true);
        }

        private static void TypeText(string text)
        {
            text = text.Replace("\r\n", "\n").Replace('\r', '\n');
            var events = new Input[text.Length * 2];
            for (var i = 0; i < text.Length; i++)
            {
                var c = text[i];
                var key = (ushort)(c == '\n' ? 0x0D : c == '\t' ? 0x09 : 0);
                var scan = key == 0 ? (ushort)c : (ushort)0;
                var flags = key == 0 ? Unicode : 0;
                events[i * 2] = Keyboard(key, scan, flags);
                events[i * 2 + 1] = Keyboard(key, scan, flags | KeyUp);
            }
            Send(events);
        }

        private static Input Mouse(uint flags, uint data = 0)
        {
            var input = new Input();
            input.Data.Mouse = new MouseInput { Flags = flags, Data = data };
            return input;
        }

        private static Input Keyboard(ushort key, ushort scan, uint flags)
        {
            var input = new Input { Type = 1 };
            input.Data.Keyboard = new KeyboardInput { Key = key, Scan = scan, Flags = flags };
            return input;
        }

        private static void Send(Input[] events, bool chord = false)
        {
            var sent = (int)SendInput((uint)events.Length, events, InputSize);
            if (sent == events.Length) return;
            var error = Marshal.GetLastWin32Error();
            var held = chord ? Math.Min(sent, events.Length - sent) : sent % 2;
            if (held > 0)
            {
                var releases = new Input[held];
                Array.Copy(events, chord ? events.Length - held : sent, releases, 0, held);
                SendInput((uint)held, releases, InputSize);
            }
            throw new Win32Exception(error, "Child input was not fully inserted. Check the desktop and window permissions.");
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct Input { internal uint Type; internal InputData Data; }
        [StructLayout(LayoutKind.Explicit)]
        private struct InputData
        {
            [FieldOffset(0)] internal MouseInput Mouse;
            [FieldOffset(0)] internal KeyboardInput Keyboard;
        }
        [StructLayout(LayoutKind.Sequential)]
        private struct MouseInput { internal int X, Y; internal uint Data, Flags, Time; internal UIntPtr Extra; }
        [StructLayout(LayoutKind.Sequential)]
        private struct KeyboardInput { internal ushort Key, Scan; internal uint Flags, Time; internal UIntPtr Extra; }
        [StructLayout(LayoutKind.Sequential)]
        private struct NativeRect { internal int Left, Top, Right, Bottom; }

        private delegate bool WindowVisitor(IntPtr window, IntPtr data);
        [DllImport("user32.dll")]
        private static extern bool EnumWindows(WindowVisitor visit, IntPtr data);
        [DllImport("user32.dll")]
        private static extern bool IsWindowVisible(IntPtr window);
        [DllImport("user32.dll")]
        private static extern bool IsWindowEnabled(IntPtr window);
        [DllImport("user32.dll")]
        private static extern bool IsIconic(IntPtr window);
        [DllImport("user32.dll")]
        private static extern bool GetWindowRect(IntPtr window, out NativeRect rect);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern int GetWindowText(IntPtr window, StringBuilder text, int capacity);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern int GetClassName(IntPtr window, StringBuilder text, int capacity);
        [DllImport("user32.dll")]
        private static extern IntPtr GetWindow(IntPtr window, uint relationship);
        [DllImport("user32.dll")]
        private static extern bool ShowWindowAsync(IntPtr window, int command);
        [DllImport("user32.dll")]
        private static extern bool SetForegroundWindow(IntPtr window);
        [DllImport("user32.dll")]
        private static extern bool SetWindowPos(IntPtr window, IntPtr insertAfter, int x, int y, int width, int height, uint flags);
        [DllImport("dwmapi.dll")]
        private static extern int DwmGetWindowAttribute(IntPtr window, int attribute, out int value, int size);
        [DllImport("shcore.dll")]
        private static extern int GetProcessDpiAwareness(IntPtr process, out int awareness);
        [DllImport("shcore.dll")]
        private static extern int SetProcessDpiAwareness(int awareness);
        [DllImport("user32.dll")]
        private static extern int GetSystemMetrics(int index);
        [DllImport("user32.dll")]
        private static extern IntPtr GetDC(IntPtr window);
        [DllImport("user32.dll")]
        private static extern int ReleaseDC(IntPtr window, IntPtr dc);
        [DllImport("gdi32.dll", SetLastError = true)]
        private static extern bool BitBlt(IntPtr target, int x, int y, int width, int height, IntPtr source, int sx, int sy, int mode);
        [DllImport("user32.dll")]
        private static extern IntPtr OpenInputDesktop(uint flags, bool inherit, uint access);
        [DllImport("user32.dll")]
        private static extern bool CloseDesktop(IntPtr desktop);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        private static extern bool GetUserObjectInformation(IntPtr handle, int index, StringBuilder value, int length, out int needed);
        [DllImport("user32.dll")]
        private static extern IntPtr GetThreadDesktop(uint thread);
        [DllImport("kernel32.dll")]
        private static extern uint GetCurrentThreadId();
        [DllImport("user32.dll")]
        private static extern IntPtr GetForegroundWindow();
        [DllImport("user32.dll")]
        private static extern IntPtr WindowFromPoint(Point point);
        [DllImport("user32.dll")]
        private static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
        [DllImport("kernel32.dll")]
        private static extern SafeProcessHandle OpenProcess(uint access, bool inherit, uint pid);
        [DllImport("advapi32.dll")]
        private static extern bool OpenProcessToken(SafeProcessHandle process, uint access, out SafeAccessTokenHandle token);
        [DllImport("advapi32.dll")]
        private static extern bool GetTokenInformation(SafeAccessTokenHandle token, int type, out int info, int length, out int size);
        [DllImport("user32.dll")]
        private static extern short GetAsyncKeyState(int key);
        [DllImport("user32.dll")]
        private static extern bool SetCursorPos(int x, int y);
        [DllImport("user32.dll")]
        private static extern bool GetCursorPos(out Point point);
        [DllImport("user32.dll", SetLastError = true)]
        private static extern uint SendInput(uint count, Input[] events, int size);
    }
}
