using System.Drawing;
using System.Runtime.InteropServices;
using DesktopTwin.Interop;
using DesktopTwin.View.Behaviors;
using Screen = System.Windows.Forms.Screen;

namespace DesktopTwin.Tests;

[Collection(WindowsDesktopTestGroup.Name)]
public sealed class WindowMovingTests
{
    [Fact]
    public void MovingRectPreservesAndCorrectsBoundsWithoutAllocating()
    {
        const double dpi = 1.25;
        var areas = Screen.AllScreens.Select(screen => screen.WorkingArea).ToArray();
        var visible = new Rectangle(areas[0].Left + 12, areas[0].Top + 8, 641, 481);
        var outside = new Rectangle(areas.Min(area => area.Left) - 2000,
            areas.Min(area => area.Top) - 2000, visible.Width, visible.Height);
        var expected = WindowPlacement.Constrain(outside, areas, fitWindow: false, dpi);
        Assert.NotEqual(outside.Location, expected.Location);
        Assert.Equal(visible.Size, expected.Size);

        var address = Marshal.AllocHGlobal(Marshal.SizeOf<WindowNativeMethods.NativeRect>());
        try
        {
            Write(address, visible);
            WindowResizeBehavior.ConstrainMovingRect(address, dpi);
            Assert.Equal(visible, Read(address));
            Write(address, outside);
            WindowResizeBehavior.ConstrainMovingRect(address, dpi);
            Assert.Equal(expected, Read(address));

            var before = GC.GetAllocatedBytesForCurrentThread();
            for (var i = 0; i < 10_000; i++)
            {
                Write(address, outside);
                WindowResizeBehavior.ConstrainMovingRect(address, dpi);
                WindowResizeBehavior.ConstrainMovingRect(address, dpi);
            }
            var allocated = GC.GetAllocatedBytesForCurrentThread() - before;
            Assert.Equal(expected, Read(address));
            Assert.Equal(0, allocated);
        }
        finally { Marshal.FreeHGlobal(address); }
    }

    private static void Write(nint address, Rectangle bounds)
    {
        Marshal.WriteInt32(address, 0, bounds.Left);
        Marshal.WriteInt32(address, 4, bounds.Top);
        Marshal.WriteInt32(address, 8, bounds.Right);
        Marshal.WriteInt32(address, 12, bounds.Bottom);
    }

    private static Rectangle Read(nint address)
    {
        var rect = Marshal.PtrToStructure<WindowNativeMethods.NativeRect>(address);
        return Rectangle.FromLTRB(rect.Left, rect.Top, rect.Right, rect.Bottom);
    }
}
