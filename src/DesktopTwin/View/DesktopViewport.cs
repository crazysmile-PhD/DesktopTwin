using System;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Forms.Integration;
using System.Windows.Media;
using DrawingSize = System.Drawing.Size;

namespace DesktopTwin.View;

public sealed class DesktopViewport : Decorator
{
    private bool _dpiChanged;

    internal DrawingSize? ReportedDesktopSize
    {
        get;
        set
        {
            if (field == value) return;
            field = value;
            InvalidateMeasure();
        }
    }

    public static readonly DependencyProperty AspectRatioProperty = DependencyProperty.Register(
        nameof(AspectRatio), typeof(double), typeof(DesktopViewport),
        new FrameworkPropertyMetadata(16d / 9d,
            FrameworkPropertyMetadataOptions.AffectsMeasure | FrameworkPropertyMetadataOptions.AffectsArrange),
        value => value is double ratio && double.IsFinite(ratio) && ratio > 0);

    public double AspectRatio
    {
        get => (double)GetValue(AspectRatioProperty);
        set => SetValue(AspectRatioProperty, value);
    }

    protected override Size MeasureOverride(Size constraint)
    {
        Child?.Measure(FitSize(constraint));
        return Child?.DesiredSize ?? new Size();
    }

    protected override void OnDpiChanged(DpiScale oldDpi, DpiScale newDpi)
    {
        base.OnDpiChanged(oldDpi, newDpi);
        _dpiChanged = true;
        InvalidateMeasure();
        Child?.InvalidateMeasure();
    }

    protected override Size ArrangeOverride(Size arrangeSize)
    {
        var contentSize = FitSize(arrangeSize);
        if (_dpiChanged)
        {
            _dpiChanged = false;
            if (Child is WindowsFormsHost { Child: { } container })
            {
                var dpi = VisualTreeHelper.GetDpi(this);
                container.Size = new DrawingSize((int)(contentSize.Width * dpi.DpiScaleX),
                    (int)(contentSize.Height * dpi.DpiScaleY));
            }
        }
        Child?.Arrange(new Rect(
            new Point((arrangeSize.Width - contentSize.Width) / 2,
                (arrangeSize.Height - contentSize.Height) / 2), contentSize));
        return arrangeSize;
    }

    private Size FitSize(Size available)
    {
        if (ReportedDesktopSize is { Width: > 0, Height: > 0 } desktop)
        {
            var dpi = VisualTreeHelper.GetDpi(this);
            var spareWidth = Math.BitIncrement(available.Width * dpi.DpiScaleX) - desktop.Width;
            var spareHeight = Math.BitIncrement(available.Height * dpi.DpiScaleY) - desktop.Height;
            if (spareWidth >= 0 && spareHeight >= 0 && (spareWidth < 2 || spareHeight < 1))
                return new Size(ToDips(desktop.Width, dpi.DpiScaleX), ToDips(desktop.Height, dpi.DpiScaleY));
        }

        if (double.IsPositiveInfinity(available.Width))
        {
            return double.IsPositiveInfinity(available.Height)
                ? available
                : new Size(available.Height * AspectRatio, available.Height);
        }

        var width = Math.Min(available.Width, available.Height * AspectRatio);
        return new Size(width, width / AspectRatio);
    }

    private static double ToDips(int pixels, double scale)
    {
        var dips = pixels / scale;
        return dips * scale < pixels ? Math.BitIncrement(dips) : dips;
    }
}
