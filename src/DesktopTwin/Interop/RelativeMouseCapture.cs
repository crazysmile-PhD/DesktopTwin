using System;
using System.Drawing;
using System.Windows.Forms;
using DesktopTwin.Input;
using DesktopTwin.Services;

namespace DesktopTwin.Interop;

internal sealed class RelativeMouseCapture(Func<InputPacket, bool> send, Action<int, int, bool> observe) : NativeWindow, IMessageFilter, IDisposable
{
    private readonly RawMouseDeltas _deltas = new(static virtualDesktop =>
        virtualDesktop ? SystemInformation.VirtualScreen.Size : Screen.PrimaryScreen?.Bounds.Size ?? Size.Empty);
    private RawMouseNative.Device? _previousRegistration;
    private WindowNativeMethods.NativeRect _clip;
    private bool _ownsClip;
    private nint _surface;
    private bool _filterAttached;
    private uint _legacyButtons;
    internal bool HasLegacyButtons => _legacyButtons != 0;
    internal void ClearLegacyButtons() => _legacyButtons = 0;
    internal bool Active { get; private set; }
    internal long RawMoves { get; private set; }
    internal long ObservedClicks { get; private set; }
    internal long ObservedKeys { get; private set; }

    internal void Observe(nint inputWindow, nint surface)
    {
        if (Handle != inputWindow)
        {
            Detach();
            AssignHandle(inputWindow);
        }
        _surface = surface;
        if (_filterAttached) return;
        Application.AddMessageFilter(this);
        _filterAttached = true;
    }
    internal void Start(nint inputWindow, WindowNativeMethods.NativeRect bounds)
    {
        if (Handle != inputWindow) throw new InvalidOperationException("Observe the RDP surface before capturing it.");
        if (Active) { Constrain(bounds); return; }
        _previousRegistration = RawMouseNative.RegisteredMouse();
        Active = true;
        try
        {
            RawMouseNative.Register(new RawMouseNative.Device { Page = 1, Usage = 2, Window = inputWindow });
            _deltas.Reset();
            Constrain(bounds);
        }
        catch { Stop(); throw; }
    }
    private void Constrain(WindowNativeMethods.NativeRect bounds)
    {
        var x = bounds.Left + (bounds.Right - bounds.Left) / 2;
        var y = bounds.Top + (bounds.Bottom - bounds.Top) / 2;
        if (_ownsClip && _clip.Left == x && _clip.Top == y) return;
        ReleaseConfinement();
        _clip = new WindowNativeMethods.NativeRect { Left = x, Top = y, Right = x + 1, Bottom = y + 1 };
        DiagnosticInput.MoveTo(x, y);
        if (!RawMouseNative.ClipCursor(ref _clip)) throw new System.ComponentModel.Win32Exception();
        _ownsClip = true;
    }
    private void ReleaseConfinement()
    {
        if (!_ownsClip) return;
        if (RawMouseNative.GetClipCursor(out var current) && current.Left == _clip.Left && current.Top == _clip.Top
            && current.Right == _clip.Right && current.Bottom == _clip.Bottom) RawMouseNative.ReleaseClip(0);
        _ownsClip = false;
    }
    internal void Stop()
    {
        ReleaseConfinement();
        if (!Active) return;
        try
        {
            if (RawMouseNative.RegisteredMouse()?.Window == Handle)
                RawMouseNative.Register(_previousRegistration ?? new RawMouseNative.Device { Page = 1, Usage = 2, Flags = 1 });
        }
        catch (System.ComponentModel.Win32Exception error) { AppLog.Warn("恢复原有鼠标注册失败。", error); }
        finally { Active = false; _deltas.Reset(); }
    }
    internal void Detach()
    {
        Stop();
        if (_filterAttached) Application.RemoveMessageFilter(this);
        _filterAttached = false;
        _surface = 0;
        ClearLegacyButtons();
        if (Handle != 0) ReleaseHandle();
    }
    public bool PreFilterMessage(ref Message message)
    {
        if (!IsInputMessage(message.Msg)) return false;
        if (_surface == 0 || (message.HWnd != _surface && !RawMouseNative.IsChild(_surface, message.HWnd))) return false;
        var alt = Active && AltDown;
        ObserveMessage(message, alt);
        return Active && !alt && FilterMouse(message);
    }
    private static bool AltDown => RawMouseNative.GetAsyncKeyState(0x12) < 0;
    private static bool IsInputMessage(int message) =>
        message is >= 0x200 and <= 0x20E || CaptureReleaseGesture.IsKeyMessage(message);

    private void ObserveMessage(Message message, bool alt)
    {
        if (!Active)
        {
            if (message.Msg == 0x200)
            {
                _legacyButtons = ((uint)message.WParam & 3) | (((uint)message.WParam & 0x70) >> 2);
                return;
            }
            var button = ButtonNumber(message);
            if (button != 0)
            {
                var bit = 1u << (button - 1);
                if (IsButtonUp(message.Msg)) _legacyButtons &= ~bit;
                else _legacyButtons |= bit;
            }
        }
        if (message.Msg is 0x201 or 0x203) ObservedClicks++;
        else if (CaptureReleaseGesture.IsKeyMessage(message.Msg)) ObservedKeys++;
        else return;
        observe(message.Msg, (int)message.WParam, Active ? alt : AltDown);
    }
    protected override void WndProc(ref Message message)
    {
        if (!Active && !IsInputMessage(message.Msg))
        {
            base.WndProc(ref message);
            return;
        }
        var alt = Active && AltDown;
        if (message.Msg == 0xFF && Active && !alt)
        {
            if (RawMouseNative.Read(message.LParam, out var packet))
            {
                var delta = _deltas.Read(packet.Header.Device, packet.Mouse.Flags, packet.Mouse.X, packet.Mouse.Y);
                if (delta != (0, 0)) { RawMoves++; send(new InputPacket(InputOperation.Move, delta.X, delta.Y)); }
            }
            message.Result = RawMouseNative.DefWindowProc(message.HWnd, (uint)message.Msg, message.WParam, message.LParam);
            return;
        }
        ObserveMessage(message, alt);
        if (Active)
        {
            if (alt) ReleaseConfinement();
            else if (FilterMouse(message)) { message.Result = 0; return; }
        }
        base.WndProc(ref message);
    }
    private bool FilterMouse(Message message)
    {
        if (message.Msg == 0x200) return true;
        if (message.Msg is 0x20A or 0x20E)
        {
            send(new InputPacket(InputOperation.Wheel, message.Msg == 0x20A ? 0 : 1, (short)((long)message.WParam >> 16)));
            return true;
        }
        var button = ButtonNumber(message);
        if (button == 0) return false;
        send(new InputPacket(InputOperation.Button, button, IsButtonUp(message.Msg) ? 0 : 1));
        return true;
    }
    private static bool IsButtonUp(int message) => message is 0x202 or 0x205 or 0x208 or 0x20C;
    private static int ButtonNumber(Message message) => message.Msg switch
        {
            >= 0x201 and <= 0x203 => 1, >= 0x204 and <= 0x206 => 2, >= 0x207 and <= 0x209 => 3,
            >= 0x20B and <= 0x20D => 3 + (int)(((long)message.WParam >> 16) & 0xFFFF), _ => 0
        };
    public void Dispose() => Detach();
}
