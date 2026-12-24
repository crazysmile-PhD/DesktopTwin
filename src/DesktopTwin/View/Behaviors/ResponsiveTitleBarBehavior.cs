using System;
using System.Collections.Generic;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;
using System.Windows.Threading;
using Microsoft.Xaml.Behaviors;
using Wpf.Ui.Controls;

namespace DesktopTwin.View.Behaviors;

public sealed class ResponsiveTitleBarBehavior : Behavior<Panel>
{
    public static readonly DependencyProperty CollapseOrderProperty =
        DependencyProperty.RegisterAttached(
            "CollapseOrder",
            typeof(int),
            typeof(ResponsiveTitleBarBehavior),
            new PropertyMetadata(0));

    public static readonly DependencyProperty MinimumGapProperty =
        DependencyProperty.Register(
            nameof(MinimumGap),
            typeof(double),
            typeof(ResponsiveTitleBarBehavior),
            new PropertyMetadata(8d));

    private readonly Dictionary<FrameworkElement, double> _elementWidths = new();
    private readonly List<(int Order, FrameworkElement Element, double Width)> _collapsible = [];
    private Window? _window;
    private TitleBar? _titleBar;
    private double _rightReservedWidth;
    private double _headerRight;
    private bool _updatePending;

    public double MinimumGap
    {
        get => (double)GetValue(MinimumGapProperty);
        set => SetValue(MinimumGapProperty, value);
    }

    public static int GetCollapseOrder(DependencyObject obj)
    {
        return (int)obj.GetValue(CollapseOrderProperty);
    }

    public static void SetCollapseOrder(DependencyObject obj, int value)
    {
        obj.SetValue(CollapseOrderProperty, value);
    }

    protected override void OnAttached()
    {
        base.OnAttached();
        AssociatedObject.Loaded += OnAssociatedObjectLoaded;
        AssociatedObject.Unloaded += OnAssociatedObjectUnloaded;

        if (AssociatedObject.IsLoaded)
        {
            Attach();
        }
    }

    protected override void OnDetaching()
    {
        AssociatedObject.Loaded -= OnAssociatedObjectLoaded;
        AssociatedObject.Unloaded -= OnAssociatedObjectUnloaded;
        DetachTitleBar();
        base.OnDetaching();
    }

    private void OnAssociatedObjectLoaded(object sender, RoutedEventArgs e)
    {
        Attach();
    }

    private void OnAssociatedObjectUnloaded(object sender, RoutedEventArgs e)
    {
        DetachTitleBar();
    }

    private void Attach()
    {
        if (_window is not null)
        {
            return;
        }

        _window = Window.GetWindow(AssociatedObject);
        _titleBar = FindVisualAncestor<TitleBar>(AssociatedObject);
        if (_window is null || _titleBar is null)
        {
            _window = null;
            _titleBar = null;
            return;
        }

        CollectElements();
        _window.SizeChanged += OnWindowSizeChanged;
        _window.Closed += OnWindowClosed;
        ScheduleUpdate();
    }

    private void DetachTitleBar()
    {
        if (_window is not null)
        {
            _window.SizeChanged -= OnWindowSizeChanged;
            _window.Closed -= OnWindowClosed;
        }

        _window = null;
        _titleBar = null;
        _rightReservedWidth = 0;
        _headerRight = 0;
        _elementWidths.Clear();
        _collapsible.Clear();
        _updatePending = false;
    }

    private void OnWindowSizeChanged(object sender, SizeChangedEventArgs e)
    {
        ScheduleUpdate();
    }

    private void OnWindowClosed(object? sender, EventArgs e)
    {
        DetachTitleBar();
    }

    private void ScheduleUpdate()
    {
        if (_updatePending)
        {
            return;
        }

        _updatePending = true;
        _ = AssociatedObject.Dispatcher.BeginInvoke(
            DispatcherPriority.Loaded,
            new Action(() =>
            {
                _updatePending = false;
                if (_titleBar is { IsVisible: true } titleBar)
                    ApplyAvailableWidth(CalculateAvailableWidth(titleBar));
            }));
    }

    private double CollectElements()
    {
        _collapsible.Clear();
        var children = AssociatedObject.Children;
        double totalWidth = 0;
        for (var i = 0; i < children.Count; i++)
        {
            if (children[i] is not FrameworkElement element) continue;
            if (!_elementWidths.TryGetValue(element, out var width))
            {
                var margin = element.Margin;
                width = double.IsNaN(element.Width) ? element.DesiredSize.Width : element.Width;
                width = Math.Max(0, width + margin.Left + margin.Right);
                _elementWidths.Add(element, width);
            }
            totalWidth += width;

            var order = GetCollapseOrder(element);
            if (order <= 0) continue;
            var index = _collapsible.Count;
            while (index > 0 && _collapsible[index - 1].Order > order) index--;
            _collapsible.Insert(index, (order, element, width));
        }
        return totalWidth;
    }

    internal void ApplyAvailableWidth(double availableWidth)
    {
        var requiredWidth = CollectElements();
        if (_collapsible.Count == 0) return;

        foreach (var (_, element, width) in _collapsible)
        {
            var collapse = requiredWidth > availableWidth;
            if (collapse) requiredWidth -= width;
            var visibility = collapse ? Visibility.Collapsed : Visibility.Visible;
            if (element.Visibility != visibility) element.SetCurrentValue(UIElement.VisibilityProperty, visibility);
        }

        var stillOverflows = requiredWidth > availableWidth;
        var maxWidth = stillOverflows ? availableWidth : double.PositiveInfinity;
        if (AssociatedObject.ClipToBounds != stillOverflows) AssociatedObject.ClipToBounds = stillOverflows;
        if (AssociatedObject.MaxWidth != maxWidth) AssociatedObject.SetCurrentValue(FrameworkElement.MaxWidthProperty, maxWidth);
    }

    private double CalculateAvailableWidth(TitleBar titleBar)
    {
        var panelRight = AssociatedObject.TranslatePoint(new Point(AssociatedObject.ActualWidth, 0), titleBar).X;
        _rightReservedWidth = Math.Max(_rightReservedWidth, titleBar.ActualWidth - panelRight);
        if (titleBar.Header is FrameworkElement header)
            _headerRight = Math.Max(_headerRight, header.TranslatePoint(new Point(header.ActualWidth, 0), titleBar).X);

        return Math.Max(0, titleBar.ActualWidth - _rightReservedWidth - _headerRight - Math.Max(0, MinimumGap));
    }

    private static T? FindVisualAncestor<T>(DependencyObject child) where T : DependencyObject
    {
        for (var current = VisualTreeHelper.GetParent(child);
             current is not null;
             current = VisualTreeHelper.GetParent(current))
        {
            if (current is T ancestor)
            {
                return ancestor;
            }
        }

        return null;
    }
}
