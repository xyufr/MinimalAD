using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Interop;
using System.Windows.Media;
using MinimalAD.Core.Recording;
using MinimalAD.Core.Screenshot;
using MinimalAD.UI.Screenshot;

namespace MinimalAD.UI.Recording;

/// <summary>
/// Shows the frozen screen to choose what to record: drag an area, or click for the whole monitor.
/// Coordinates are physical pixels of the captured picture.
/// </summary>
internal partial class RecordingAreaWindow : Window
{
    private const double ClickTolerance = 4;

    private readonly ScreenCapture _capture;
    private readonly PixelRect _imageBounds;
    private readonly RectangleGeometry _cutout = new();
    private System.Windows.Point? _dragStart;

    public RecordingAreaWindow(ScreenCapture capture)
    {
        InitializeComponent();
        _capture = capture;
        _imageBounds = new PixelRect(0, 0, capture.Bounds.Width, capture.Bounds.Height);
        ScreenImage.Source = capture.Image;
        Root.Width = _imageBounds.Width;
        Root.Height = _imageBounds.Height;
        Dim.Data = new GeometryGroup
        {
            FillRule = FillRule.EvenOdd,
            Children = { new RectangleGeometry(new Rect(0, 0, _imageBounds.Width, _imageBounds.Height)), _cutout }
        };
    }

    /// <summary>The chosen area in physical screen pixels; null if the user canceled.</summary>
    public PixelRect? Area { get; private set; }

    public ScreenshotWin32.MonitorArea Monitor { get; private set; }

    public void Open()
    {
        using (ScreenshotWin32.UsePhysicalPixels())
        {
            IntPtr handle = new WindowInteropHelper(this).EnsureHandle();
            ScreenshotWin32.PlaceTopmost(handle, _capture.Bounds);
            Show();
            ScreenshotWin32.PlaceTopmost(handle, _capture.Bounds);
            ScreenshotWin32.SetForegroundWindow(handle);
        }
        Activate();
        Focus();
        var cursor = Mouse.GetPosition(Root);
        var monitor = _capture.MonitorAt(cursor.X, cursor.Y);
        var hint = MeasureScaled(Hint, monitor.Scale);
        Canvas.SetLeft(Hint, Math.Round(monitor.Bounds.X + (monitor.Bounds.Width - hint.Width) / 2));
        Canvas.SetTop(Hint, monitor.Bounds.Y + Math.Round(24 * monitor.Scale));
    }

    protected override void OnSourceInitialized(EventArgs e)
    {
        base.OnSourceInitialized(e);
        // Same as the screenshot overlay: the window spans all monitors and must keep physical pixels.
        var source = HwndSource.FromHwnd(new WindowInteropHelper(this).Handle)!;
        source.AddHook((IntPtr _, int msg, IntPtr _, IntPtr _, ref bool handled) =>
        {
            handled |= msg == ScreenshotWin32.WM_DPICHANGED;
            return IntPtr.Zero;
        });
        var fromDevice = source.CompositionTarget.TransformFromDevice;
        Root.LayoutTransform = new ScaleTransform(fromDevice.M11, fromDevice.M22);
    }

    protected override void OnMouseLeftButtonDown(MouseButtonEventArgs e)
    {
        base.OnMouseLeftButtonDown(e);
        _dragStart = e.GetPosition(Root);
        CaptureMouse();
    }

    protected override void OnMouseMove(System.Windows.Input.MouseEventArgs e)
    {
        base.OnMouseMove(e);
        if (_dragStart is { } start)
        {
            ShowSelection(Selection(start, e.GetPosition(Root)));
        }
    }

    protected override void OnMouseLeftButtonUp(MouseButtonEventArgs e)
    {
        base.OnMouseLeftButtonUp(e);
        if (_dragStart is not { } start)
        {
            return;
        }
        var end = e.GetPosition(Root);
        // Releasing raises LostMouseCapture, which resets the drag.
        ReleaseMouseCapture();
        if ((end - start).Length <= ClickTolerance)
        {
            Choose(_capture.MonitorAt(end.X, end.Y).Bounds, end);
            return;
        }
        var area = Selection(start, end);
        if (area.Width >= VideoFormat.MinSize && area.Height >= VideoFormat.MinSize)
        {
            Choose(area, end);
        }
    }

    protected override void OnLostMouseCapture(System.Windows.Input.MouseEventArgs e)
    {
        base.OnLostMouseCapture(e);
        _dragStart = null;
        ShowSelection(default);
    }

    protected override void OnMouseRightButtonUp(MouseButtonEventArgs e)
    {
        base.OnMouseRightButtonUp(e);
        Close();
    }

    protected override void OnKeyDown(System.Windows.Input.KeyEventArgs e)
    {
        base.OnKeyDown(e);
        if (e.Key == Key.Escape)
        {
            Close();
        }
    }

    private PixelRect Selection(System.Windows.Point start, System.Windows.Point end) =>
        SelectionGeometry.FromPoints(start.X, start.Y, end.X, end.Y, _imageBounds);

    private void Choose(PixelRect area, System.Windows.Point pointer)
    {
        var monitor = _capture.MonitorAt(pointer.X, pointer.Y);
        Monitor = monitor with { Bounds = ToScreen(monitor.Bounds) };
        Area = ToScreen(area);
        Close();
    }

    private PixelRect ToScreen(PixelRect r) => r with { X = r.X + _capture.Bounds.X, Y = r.Y + _capture.Bounds.Y };

    private void ShowSelection(PixelRect area)
    {
        _cutout.Rect = new Rect(area.X, area.Y, area.Width, area.Height);
        Outline.Visibility = SizeLabel.Visibility = area.IsEmpty ? Visibility.Collapsed : Visibility.Visible;
        if (area.IsEmpty)
        {
            return;
        }
        var monitor = _capture.MonitorAt(area.X, area.Y);
        double line = Math.Max(2, Math.Round(2 * monitor.Scale));
        Outline.StrokeThickness = line;
        Outline.Width = area.Width + 2 * line;
        Outline.Height = area.Height + 2 * line;
        Canvas.SetLeft(Outline, area.X - line);
        Canvas.SetTop(Outline, area.Y - line);

        SizeText.Text = $"{area.Width} × {area.Height}";
        var size = MeasureScaled(SizeLabel, monitor.Scale);
        double above = area.Y - size.Height - 6 * monitor.Scale;
        Canvas.SetLeft(SizeLabel, area.X);
        Canvas.SetTop(SizeLabel, above >= monitor.Bounds.Y ? above : area.Y + 6 * monitor.Scale);
    }

    private static System.Windows.Size MeasureScaled(FrameworkElement element, double scale)
    {
        element.LayoutTransform = new ScaleTransform(scale, scale);
        element.Measure(new System.Windows.Size(double.PositiveInfinity, double.PositiveInfinity));
        return element.DesiredSize;
    }
}
