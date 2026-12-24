using System;
using System.Drawing;
using System.Windows.Forms;

namespace DesktopTwin.View.Behaviors;

internal static class WindowPlacement
{
    internal static Rectangle ConstrainToScreens(Rectangle bounds, bool fitWindow, double dpiScale = 1) =>
        Constrain(bounds, Screen.AllScreens, static screen => screen.WorkingArea, fitWindow, dpiScale);

    internal static Rectangle Constrain(Rectangle bounds, ReadOnlySpan<Rectangle> workAreas,
        bool fitWindow, double dpiScale = 1) =>
        Constrain(bounds, workAreas, static area => area, fitWindow, dpiScale);

    private static Rectangle Constrain<T>(Rectangle bounds, ReadOnlySpan<T> screens,
        Func<T, Rectangle> getArea, bool fitWindow, double dpiScale)
    {
        if (screens.IsEmpty) return bounds;
        var captionHeight = Math.Max(1, (int)Math.Ceiling(32 * dpiScale));
        var captionWidth = Math.Min(bounds.Width, Math.Max(1, (int)Math.Ceiling(120 * dpiScale)));
        var caption = new Rectangle(bounds.X, bounds.Y, bounds.Width, captionHeight);
        var target = Rectangle.Empty;
        long maxOverlap = -1;
        foreach (var screen in screens)
        {
            var area = getArea(screen);
            if (!fitWindow)
            {
                var visible = Rectangle.Intersect(caption, area);
                if (visible.Height >= captionHeight && visible.Width >= captionWidth) return bounds;
            }

            var intersection = Rectangle.Intersect(bounds, area);
            var overlap = (long)intersection.Width * intersection.Height;
            if (overlap > maxOverlap || (overlap == maxOverlap
                && DistanceSquared(bounds.Location, area) < DistanceSquared(bounds.Location, target)))
            {
                maxOverlap = overlap;
                target = area;
            }
        }

        var width = fitWindow ? Math.Min(bounds.Width, target.Width) : bounds.Width;
        var height = fitWindow ? Math.Min(bounds.Height, target.Height) : bounds.Height;
        var minLeft = fitWindow ? target.Left : target.Left - width + captionWidth;
        var maxLeft = fitWindow ? target.Right - width : target.Right - captionWidth;
        var maxTop = target.Bottom - (fitWindow ? height : Math.Min(height, captionHeight));
        return new Rectangle(Math.Clamp(bounds.Left, minLeft, Math.Max(minLeft, maxLeft)),
            Math.Clamp(bounds.Top, target.Top, Math.Max(target.Top, maxTop)), width, height);
    }

    private static double DistanceSquared(Point point, Rectangle area)
    {
        var x = Math.Max(area.Left - (double)point.X, Math.Max(0, point.X - (double)area.Right));
        var y = Math.Max(area.Top - (double)point.Y, Math.Max(0, point.Y - (double)area.Bottom));
        return x * x + y * y;
    }
}
