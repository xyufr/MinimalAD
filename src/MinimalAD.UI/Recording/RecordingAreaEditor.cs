using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Shapes;
using MinimalAD.Core.Recording;
using MinimalAD.Core.Screenshot;
using MinimalAD.UI.Screenshot;
using MinimalAD.UI.Services;

namespace MinimalAD.UI.Recording;

/// <summary>
/// Frame with handles to move and resize the area until the recording starts. It covers all monitors, but is transparent
/// for the mouse everywhere else, so the user can still prepare the programs below.
/// Coordinates are physical pixels relative to the virtual screen.
/// </summary>
internal sealed class RecordingAreaEditor : Window
{
    private static readonly System.Windows.Media.Brush Accent = new SolidColorBrush(System.Windows.Media.Color.FromRgb(0x32, 0x85, 0xFF));
    // Windows sends the mouse to the program below where a pixel is fully transparent.
    private static readonly System.Windows.Media.Brush Invisible = new SolidColorBrush(System.Windows.Media.Color.FromArgb(1, 0, 0, 0));

    private readonly Canvas _root = new() { HorizontalAlignment = System.Windows.HorizontalAlignment.Left, VerticalAlignment = VerticalAlignment.Top };
    private readonly System.Windows.Shapes.Rectangle _outline = new() { Stroke = Accent, IsHitTestVisible = false };
    private readonly List<(SelectionEdge Edges, System.Windows.Shapes.Rectangle Grab, System.Windows.Shapes.Rectangle Mark)> _handles = new();
    private readonly Grid _move;
    private readonly TextBlock _sizeText = new() { Foreground = System.Windows.Media.Brushes.White, FontSize = 12, FontWeight = FontWeights.SemiBold };
    private readonly Border _sizeLabel;
    private PixelRect _screen;
    private PixelRect _area;
    private (int X, int Y, PixelRect Area, SelectionEdge Edges)? _drag;

    /// <param name="area">Physical screen pixels.</param>
    public RecordingAreaEditor(PixelRect area)
    {
        _area = area;
        Title = "MinimalAD";
        WindowStyle = WindowStyle.None;
        ResizeMode = ResizeMode.NoResize;
        AllowsTransparency = true;
        Background = System.Windows.Media.Brushes.Transparent;
        ShowInTaskbar = false;
        ShowActivated = false;
        Topmost = true;
        WindowStartupLocation = WindowStartupLocation.Manual;
        FontFamily = new System.Windows.Media.FontFamily("Segoe UI, Microsoft YaHei UI");

        _root.Children.Add(_outline);
        // Sides first, so that the corners are on top of them.
        foreach (var edges in SelectionGeometry.Handles.OrderBy(IsCorner))
        {
            var cursor = edges switch
            {
                SelectionEdge.Left or SelectionEdge.Right => System.Windows.Input.Cursors.SizeWE,
                SelectionEdge.Top or SelectionEdge.Bottom => System.Windows.Input.Cursors.SizeNS,
                SelectionEdge.Left | SelectionEdge.Top or SelectionEdge.Right | SelectionEdge.Bottom => System.Windows.Input.Cursors.SizeNWSE,
                _ => System.Windows.Input.Cursors.SizeNESW
            };
            var grab = new System.Windows.Shapes.Rectangle { Fill = Invisible, Cursor = cursor };
            var mark = new System.Windows.Shapes.Rectangle { Fill = System.Windows.Media.Brushes.White, Stroke = Accent, Cursor = cursor };
            _handles.Add((edges, grab, mark));
            foreach (var shape in new[] { grab, mark })
            {
                shape.MouseLeftButtonDown += (_, _) => BeginDrag(edges, cursor);
            }
        }
        _handles.ForEach(h => _root.Children.Add(h.Grab));
        _handles.ForEach(h => _root.Children.Add(h.Mark));

        _move = new Grid
        {
            Width = 32,
            Height = 32,
            Cursor = System.Windows.Input.Cursors.SizeAll,
            Children =
            {
                new Ellipse { Fill = Accent, Stroke = System.Windows.Media.Brushes.White, StrokeThickness = 1.5 },
                new Path
                {
                    Data = Geometry.Parse("M8,0 V16 M0,8 H16 M5.5,2.5 L8,0 L10.5,2.5 M5.5,13.5 L8,16 L10.5,13.5 M2.5,5.5 L0,8 L2.5,10.5 M13.5,5.5 L16,8 L13.5,10.5"),
                    Stroke = System.Windows.Media.Brushes.White,
                    StrokeThickness = 1.5,
                    HorizontalAlignment = System.Windows.HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center
                }
            }
        };
        _move.MouseLeftButtonDown += (_, _) => BeginDrag(SelectionEdge.None, System.Windows.Input.Cursors.SizeAll);
        _root.Children.Add(_move);

        _sizeLabel = new Border
        {
            Background = new SolidColorBrush(System.Windows.Media.Color.FromArgb(0xF2, 0x13, 0x20, 0x37)),
            CornerRadius = new CornerRadius(6),
            Padding = new Thickness(9, 4, 9, 4),
            Visibility = Visibility.Collapsed,
            Child = _sizeText
        };
        _root.Children.Add(_sizeLabel);
        Content = _root;
        MemorySaver.Attach(this);
    }

    /// <summary>The user moved or resized the area; it is given in physical screen pixels.</summary>
    public event Action<PixelRect>? AreaChanged;

    public event Action? DragEnded;

    public void Open()
    {
        using (ScreenshotWin32.UsePhysicalPixels())
        {
            _screen = ScreenshotWin32.GetVirtualScreen();
        }
        SourceInitialized += (_, _) =>
        {
            // Same as the screenshot overlay: the window spans all monitors and must keep physical pixels.
            var source = HwndSource.FromHwnd(new WindowInteropHelper(this).Handle)!;
            source.AddHook((IntPtr _, int msg, IntPtr _, IntPtr _, ref bool handled) =>
            {
                handled |= msg == ScreenshotWin32.WM_DPICHANGED;
                return IntPtr.Zero;
            });
            var fromDevice = source.CompositionTarget.TransformFromDevice;
            _root.LayoutTransform = new ScaleTransform(fromDevice.M11, fromDevice.M22);
        };
        _root.Width = _screen.Width;
        _root.Height = _screen.Height;
        ArrangeParts();
        ScrollCaptureWindow.ShowAt(this, _screen, 0);
    }

    /// <summary>The monitor that shows the middle of the area.</summary>
    public static ScreenshotWin32.MonitorArea MonitorOf(PixelRect area)
    {
        using var _ = ScreenshotWin32.UsePhysicalPixels();
        var monitors = ScreenshotWin32.GetMonitors();
        double x = area.X + area.Width / 2.0, y = area.Y + area.Height / 2.0;
        foreach (var monitor in monitors)
        {
            if (monitor.Bounds.Contains(x, y))
            {
                return monitor;
            }
        }
        // The middle can be beside monitors of different sizes.
        return monitors.Count > 0 ? monitors[0] : new(ScreenshotWin32.GetVirtualScreen(), 1.0);
    }

    protected override void OnMouseMove(System.Windows.Input.MouseEventArgs e)
    {
        base.OnMouseMove(e);
        if (_drag is not { } drag)
        {
            return;
        }
        ScreenshotWin32.GetCursor(out int x, out int y);
        var area = drag.Edges == SelectionEdge.None
            ? SelectionGeometry.Move(drag.Area, x - drag.X, y - drag.Y, _screen)
            : RecordingArea.Resize(drag.Area, drag.Edges, x - drag.X, y - drag.Y, _screen);
        if (area != _area)
        {
            _area = area;
            ArrangeParts();
            AreaChanged?.Invoke(area);
        }
    }

    protected override void OnMouseLeftButtonUp(MouseButtonEventArgs e)
    {
        base.OnMouseLeftButtonUp(e);
        // Raises LostMouseCapture, which ends the drag.
        ReleaseMouseCapture();
    }

    protected override void OnLostMouseCapture(System.Windows.Input.MouseEventArgs e)
    {
        base.OnLostMouseCapture(e);
        if (_drag is not null)
        {
            _drag = null;
            Cursor = null;
            _sizeLabel.Visibility = Visibility.Collapsed;
            DragEnded?.Invoke();
        }
    }

    private static bool IsCorner(SelectionEdge edges) =>
        (edges & (SelectionEdge.Left | SelectionEdge.Right)) != 0 && (edges & (SelectionEdge.Top | SelectionEdge.Bottom)) != 0;

    private void BeginDrag(SelectionEdge edges, System.Windows.Input.Cursor cursor)
    {
        if (CaptureMouse())
        {
            ScreenshotWin32.GetCursor(out int x, out int y);
            _drag = (x, y, _area, edges);
            Cursor = cursor;
            _sizeLabel.Visibility = Visibility.Visible;
            ArrangeParts();
        }
    }

    private void ArrangeParts()
    {
        var area = _area with { X = _area.X - _screen.X, Y = _area.Y - _screen.Y };
        double scale = MonitorOf(_area).Scale;
        double line = Math.Max(2, Math.Round(2 * scale));
        _outline.StrokeThickness = line;
        Place(_outline, area.X - line, area.Y - line, area.Width + 2 * line, area.Height + 2 * line);

        double outside = Math.Round(9 * scale), inside = Math.Round(4 * scale), size = Math.Round(11 * scale);
        foreach (var (edges, grab, mark) in _handles)
        {
            var (x, y) = SelectionGeometry.GetHandlePosition(area, edges);
            // Along the sides everything between the corners can be grabbed.
            var (left, width) = Span(edges.HasFlag(SelectionEdge.Left), edges.HasFlag(SelectionEdge.Right), area.X, area.Right);
            var (top, height) = Span(edges.HasFlag(SelectionEdge.Top), edges.HasFlag(SelectionEdge.Bottom), area.Y, area.Bottom);
            Place(grab, left, top, width, height);
            mark.StrokeThickness = Math.Max(1, Math.Round(1.5 * scale));
            // At the edge of the screen the handles stay visible.
            Place(mark, Math.Clamp(Math.Round(x - size / 2), 0, _screen.Width - size), Math.Clamp(Math.Round(y - size / 2), 0, _screen.Height - size), size, size);
        }

        _move.LayoutTransform = new ScaleTransform(scale, scale);
        Canvas.SetLeft(_move, Math.Round(area.X + area.Width / 2.0 - _move.Width * scale / 2));
        Canvas.SetTop(_move, Math.Round(area.Y + area.Height / 2.0 - _move.Height * scale / 2));

        _sizeText.Text = $"{area.Width} × {area.Height}";
        _sizeLabel.LayoutTransform = new ScaleTransform(scale, scale);
        _sizeLabel.Measure(new System.Windows.Size(double.PositiveInfinity, double.PositiveInfinity));
        double above = area.Y - _sizeLabel.DesiredSize.Height - 12 * scale;
        Canvas.SetLeft(_sizeLabel, area.X + 12 * scale);
        Canvas.SetTop(_sizeLabel, above >= 0 ? above : area.Y + 12 * scale);

        (double Start, double Length) Span(bool atStart, bool atEnd, double start, double end) =>
            atStart ? (start - outside, outside + inside)
            : atEnd ? (end - inside, outside + inside)
            : (start, end - start);
    }

    private static void Place(FrameworkElement element, double x, double y, double width, double height)
    {
        Canvas.SetLeft(element, x);
        Canvas.SetTop(element, y);
        element.Width = width;
        element.Height = height;
    }
}
