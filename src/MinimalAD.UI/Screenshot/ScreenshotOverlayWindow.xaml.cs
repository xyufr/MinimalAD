using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Shapes;
using MinimalAD.Core.Screenshot;
using MinimalAD.UI.Localization;
using Color = System.Windows.Media.Color;
using Cursors = System.Windows.Input.Cursors;
using Point = System.Windows.Point;
using TextBox = System.Windows.Controls.TextBox;

namespace MinimalAD.UI.Screenshot;

/// <summary>
/// Full-desktop overlay showing the frozen screen. The user drags a selection, annotates it with the toolbar and then
/// copies, saves or pins it. All coordinates are physical pixels of the captured image.
/// </summary>
internal partial class ScreenshotOverlayWindow : Window
{
    private enum DragMode
    {
        None,
        Select,
        Move,
        Resize,
        Draw
    }

    private sealed class ToolStyle(Color color)
    {
        public Color Color { get; set; } = color;
        public int SizeIndex { get; set; } = 1;
    }

    private const double HandleSize = 11;
    private const double EdgeTolerance = 6;
    private const double MinSelection = 3;

    private static readonly Color Red = Color.FromRgb(0xF5, 0x22, 0x2D);
    private static readonly Color Yellow = Color.FromRgb(0xFF, 0xD6, 0x00);
    private const int MagnifierPixels = 15;

    /// <summary>Fixed colours, followed by the last one taken with the colour picker.</summary>
    private readonly List<Color> _palette = new()
    {
        Red,
        Color.FromRgb(0xFA, 0x8C, 0x16),
        Yellow,
        Color.FromRgb(0x2F, 0xB3, 0x44),
        Color.FromRgb(0x1A, 0x82, 0xFF),
        Color.FromRgb(0x8E, 0x44, 0xEC),
        Color.FromRgb(0x1F, 0x1F, 0x1F),
        Colors.White
    };

    private readonly int _fixedColorCount;
    private readonly ImageBrush _magnifierBrush;
    private readonly ScreenCapture _capture;
    private readonly PixelRect _imageBounds;
    private readonly AnnotationFactory _factory;
    private readonly UndoHistory<Drawing> _history = new();
    private Geometry? _mosaicClip;
    private readonly Dictionary<ScreenshotTool, ToolStyle> _styles;
    private readonly Dictionary<ScreenshotTool, ToggleButton> _toolButtons;
    private readonly Ellipse[] _handles;
    private readonly List<Point> _points = new();
    private MosaicMode _mosaicMode = MosaicMode.Brush;
    private int _mosaicStrength = 1;
    private readonly ToolChoices _choices = SavedToolChoices.Load();
    private bool IsMosaicArea => _tool == ScreenshotTool.Mosaic && _mosaicMode != MosaicMode.Brush;

    // Cached visuals/geometries to keep 60-1000Hz MouseMove paths allocation-free
    private readonly System.Windows.Media.Brush _accentBrush;
    private readonly SolidColorBrush _brushCursorFill = new();
    private readonly SolidColorBrush _pickerSwatchBrush = new();
    private readonly RectangleGeometry _fullBoundsGeometry;
    private readonly RectangleGeometry _selectionCutoutGeometry = new();
    private readonly GeometryGroup _dimGeometry;
    private readonly RectangleGeometry _clipGeometry = new();

    private PixelRect _selection;
    /// <summary>The window selected when the overlay opened; empty once the user starts annotating.</summary>
    private PixelRect _suggestedSelection;
    private PixelRect _dragStartSelection;
    private SelectionEdge _dragEdges;
    private DragMode _drag;
    private Point _dragStart;
    private ScreenshotTool _tool;
    private bool _drawingPolyline;
    private TextBox? _textBox;
    private double _scale = 1;
    private double _appliedHandleScale = -1;
    private int _lastSizeLabelW = -1;
    private int _lastSizeLabelH = -1;
    private double _lastSizeLabelScale = -1;
    private System.Windows.Size _cachedSizeLabelSize;
    private double _lastMagnifierScale = -1;
    private bool _lastMagnifierCopied;
    private System.Windows.Size _cachedMagnifierSize;
    private (int X, int Y)? _copiedPixel;

    public ScreenshotOverlayWindow(ScreenCapture capture)
    {
        InitializeComponent();
        _capture = capture;
        _imageBounds = new PixelRect(0, 0, capture.Bounds.Width, capture.Bounds.Height);
        _factory = new AnnotationFactory(capture.Image, capture.Monitors.Select(m => m.Scale).DefaultIfEmpty(1).Max());
        _accentBrush = (System.Windows.Media.Brush)FindResource("ShotAccent");

        _fullBoundsGeometry = new RectangleGeometry(new Rect(0, 0, _imageBounds.Width, _imageBounds.Height));
        _fullBoundsGeometry.Freeze();
        _dimGeometry = new GeometryGroup
        {
            FillRule = FillRule.EvenOdd,
            Children = { _fullBoundsGeometry, _selectionCutoutGeometry }
        };
        Annotations.Clip = _clipGeometry;
        PickerSwatch.Background = _pickerSwatchBrush;

        _fixedColorCount = _palette.Count;
        _magnifierBrush = new ImageBrush(capture.Image) { ViewboxUnits = BrushMappingMode.Absolute, Stretch = Stretch.Fill };
        MagnifierView.Fill = _magnifierBrush;

        ScreenImage.Source = capture.Image;
        foreach (var element in new FrameworkElement[] { Root, Annotations, Surface })
        {
            element.Width = _imageBounds.Width;
            element.Height = _imageBounds.Height;
        }

        _toolButtons = new()
        {
            [ScreenshotTool.Shape] = ShapeButton,
            [ScreenshotTool.Line] = LineButton,
            [ScreenshotTool.Pencil] = PencilButton,
            [ScreenshotTool.Marker] = MarkerButton,
            [ScreenshotTool.Mosaic] = MosaicButton,
            [ScreenshotTool.Text] = TextButton,
            [ScreenshotTool.Eraser] = EraserButton,
            [ScreenshotTool.ColorPicker] = PickerButton
        };
        _styles = _toolButtons.Keys.ToDictionary(t => t, t => new ToolStyle(t == ScreenshotTool.Marker ? Yellow : Red));

        _handles = SelectionGeometry.Handles.Select(_ => new Ellipse
        {
            Fill = System.Windows.Media.Brushes.White,
            Stroke = _accentBrush,
            Visibility = Visibility.Collapsed
        }).ToArray();
        foreach (var handle in _handles)
        {
            HandleLayer.Children.Add(handle);
        }

        CreateStyleButtons();
        ApplySavedChoices();
        UpdateHistoryButtons();
        UpdateSelectionVisuals();
    }

    /// <summary>Raised with the picture and its top-left corner in physical screen pixels.</summary>
    public event Action<BitmapSource, int, int>? PinRequested;

    /// <summary>Raised with the picture whose text the user wants to read.</summary>
    public event Action<BitmapSource>? TextRequested;

    /// <summary>Raised just before closing, with the area to scroll in physical screen pixels and its monitor.</summary>
    public event Action<PixelRect, ScreenshotWin32.MonitorArea>? ScrollRequested;

    /// <summary>
    /// While the suggestion is unchanged, dragging inside it selects a new area. Otherwise a maximized window would
    /// leave no room to do so.
    /// </summary>
    private bool IsSuggestedSelection => !_selection.IsEmpty && _selection == _suggestedSelection;

    /// <summary>Shows the overlay, optionally with an area in physical screen pixels already selected.</summary>
    public void Open(PixelRect? suggestion = null)
    {
        using (ScreenshotWin32.UsePhysicalPixels())
        {
            IntPtr handle = new WindowInteropHelper(this).EnsureHandle();
            ScreenshotWin32.PlaceTopmost(handle, _capture.Bounds);
            Show();
            ScreenshotWin32.PlaceTopmost(handle, _capture.Bounds);
            ScreenshotWin32.SetForegroundWindow(handle);
        }
        if (suggestion is { } area)
        {
            // Parts of the window can be outside the desktop.
            double x = area.X - _capture.Bounds.X;
            double y = area.Y - _capture.Bounds.Y;
            var visible = SelectionGeometry.FromPoints(x, y, x + area.Width, y + area.Height, _imageBounds);
            if (visible.Width >= MinSelection && visible.Height >= MinSelection)
            {
                _suggestedSelection = visible;
                SetSelection(visible);
            }
        }
        Activate();
        Focus();
        var cursor = Mouse.GetPosition(Root);
        var monitor = _capture.MonitorAt(cursor.X, cursor.Y);
        var hint = MeasureScaled(CaptureHint, monitor.Scale);
        Canvas.SetLeft(CaptureHint, Math.Round(monitor.Bounds.X + (monitor.Bounds.Width - hint.Width) / 2));
        Canvas.SetTop(CaptureHint, monitor.Bounds.Y + Math.Round(24 * monitor.Scale));
    }

    protected override void OnSourceInitialized(EventArgs e)
    {
        base.OnSourceInitialized(e);
        // FromVisual would be null here: EnsureHandle runs before the content is attached to the window.
        var source = HwndSource.FromHwnd(new WindowInteropHelper(this).Handle)!;
        // The window spans all monitors, so it must not be rescaled to the DPI of one of them.
        source.AddHook((IntPtr _, int msg, IntPtr _, IntPtr _, ref bool handled) =>
        {
            handled |= msg == ScreenshotWin32.WM_DPICHANGED;
            return IntPtr.Zero;
        });
        var fromDevice = source.CompositionTarget.TransformFromDevice;
        Root.LayoutTransform = new ScaleTransform(fromDevice.M11, fromDevice.M22);
    }

    // ── Pointer input ───────────────────────────────────────────────────────────

    private void OnSurfaceMouseDown(object sender, MouseButtonEventArgs e)
    {
        var p = e.GetPosition(Root);
        if (_textBox is not null)
        {
            CommitText();
            return;
        }
        if (_drawingPolyline)
        {
            if (e.ClickCount >= 2)
            {
                FinishPolyline();
            }
            else
            {
                _points[^1] = SnapLine(p);
                _points.Add(_points[^1]);
            }
            return;
        }

        if (_tool == ScreenshotTool.ColorPicker)
        {
            PickColor(p);
            return;
        }

        var edges = HitTestEdges(p);
        bool inside = !_selection.IsEmpty && _selection.Contains(p.X, p.Y);
        if (edges != SelectionEdge.None)
        {
            BeginDrag(DragMode.Resize, p);
            _dragEdges = edges;
        }
        else if (_tool == ScreenshotTool.None)
        {
            if (inside && e.ClickCount == 2)
            {
                CopyAndClose();
                return;
            }
            BeginDrag(inside && !IsSuggestedSelection ? DragMode.Move : DragMode.Select, p);
        }
        else if (inside)
        {
            if (_tool == ScreenshotTool.Text)
            {
                // Without this the overlay takes the focus back from the new text box.
                e.Handled = true;
                BeginText(p);
                return;
            }
            _points.Clear();
            _points.Add(p);
            if (_tool == ScreenshotTool.Line && PolylineKind.IsChecked == true)
            {
                _points.Add(p);
                _drawingPolyline = true;
                RefreshAnnotations(BuildPreview());
                return;
            }
            BeginDrag(DragMode.Draw, p);
            RefreshAnnotations(BuildPreview());
        }
    }

    private void OnSurfaceMouseMove(object sender, System.Windows.Input.MouseEventArgs e)
    {
        var p = e.GetPosition(Root);
        double dx = p.X - _dragStart.X;
        double dy = p.Y - _dragStart.Y;
        switch (_drag)
        {
            case DragMode.Select:
                SetSelection(SelectionGeometry.FromPoints(_dragStart.X, _dragStart.Y, p.X, p.Y, _imageBounds));
                break;
            case DragMode.Move:
                SetSelection(SelectionGeometry.Move(_dragStartSelection, dx, dy, _imageBounds));
                break;
            case DragMode.Resize:
                SetSelection(SelectionGeometry.Resize(_dragStartSelection, _dragEdges, dx, dy, _imageBounds));
                break;
            case DragMode.Draw:
                ExtendDrawing(p);
                RefreshAnnotations(BuildPreview());
                break;
            case DragMode.None when _drawingPolyline:
                _points[^1] = SnapLine(p);
                RefreshAnnotations(BuildPreview());
                break;
        }
        UpdateCursor(p);
    }

    private void OnSurfaceMouseUp(object sender, MouseButtonEventArgs e)
    {
        if (_drag == DragMode.None)
        {
            return;
        }
        var finished = _drag;
        if (finished == DragMode.Draw && IsMosaicArea)
            ExtendDrawing(e.GetPosition(Root));
        var preview = finished == DragMode.Draw ? BuildPreview() : null;
        EndDrag();
        if (finished == DragMode.Draw)
        {
            bool needsExtent = _tool is ScreenshotTool.Shape or ScreenshotTool.Line;
            Commit(needsExtent && (_points[^1] - _points[0]).Length < 2 ? null : preview);
        }
        else if (_selection.Width < MinSelection || _selection.Height < MinSelection)
        {
            // An accidental click keeps the selection that was there before.
            SetSelection(_dragStartSelection);
        }
        UpdateSelectionVisuals();
        UpdateCursor(e.GetPosition(Root));
    }

    private void OnSurfaceLostCapture(object sender, System.Windows.Input.MouseEventArgs e)
    {
        if (_drag != DragMode.None)
        {
            _drag = DragMode.None;
            RefreshAnnotations();
            UpdateSelectionVisuals();
        }
    }

    private void OnSurfaceMouseLeave(object sender, System.Windows.Input.MouseEventArgs e)
    {
        BrushCursor.Visibility = Visibility.Collapsed;
        Magnifier.Visibility = Visibility.Collapsed;
    }

    private void OnSurfaceRightClick(object sender, MouseButtonEventArgs e)
    {
        if (_drag != DragMode.None)
        {
            return;
        }
        if (_drawingPolyline)
        {
            FinishPolyline();
        }
        else
        {
            CancelStep();
        }
    }

    private void BeginDrag(DragMode mode, Point p)
    {
        _drag = mode;
        _dragStart = p;
        _dragStartSelection = _selection;
        Surface.CaptureMouse();
        UpdateSelectionVisuals();
    }

    private void EndDrag()
    {
        // Cleared first because releasing the capture raises LostMouseCapture synchronously.
        _drag = DragMode.None;
        Surface.ReleaseMouseCapture();
    }

    private SelectionEdge HitTestEdges(Point p)
    {
        double t = EdgeTolerance * _scale;
        if (_selection.IsEmpty ||
            p.X < _selection.X - t || p.X > _selection.Right + t || p.Y < _selection.Y - t || p.Y > _selection.Bottom + t)
        {
            return SelectionEdge.None;
        }
        var edges = SelectionEdge.None;
        if (Math.Abs(p.X - _selection.Right) <= t)
        {
            edges |= SelectionEdge.Right;
        }
        else if (Math.Abs(p.X - _selection.X) <= t)
        {
            edges |= SelectionEdge.Left;
        }
        if (Math.Abs(p.Y - _selection.Bottom) <= t)
        {
            edges |= SelectionEdge.Bottom;
        }
        else if (Math.Abs(p.Y - _selection.Y) <= t)
        {
            edges |= SelectionEdge.Top;
        }
        return edges;
    }

    private void UpdateCursor(Point p)
    {
        if (_tool == ScreenshotTool.ColorPicker)
        {
            Surface.Cursor = Cursors.Cross;
            BrushCursor.Visibility = Visibility.Collapsed;
            ShowMagnifier(p);
            return;
        }

        var edges = _drag switch
        {
            DragMode.Resize => _dragEdges,
            DragMode.None when !_drawingPolyline => HitTestEdges(p),
            _ => SelectionEdge.None
        };
        bool inside = _drag == DragMode.Draw || _selection.Contains(p.X, p.Y);
        bool showBrush = !IsMosaicArea && edges == SelectionEdge.None && inside && _drag is DragMode.None or DragMode.Draw &&
                         _tool is ScreenshotTool.Line or ScreenshotTool.Pencil or ScreenshotTool.Marker
                             or ScreenshotTool.Mosaic or ScreenshotTool.Eraser;

        Surface.Cursor = edges switch
        {
            SelectionEdge.Left or SelectionEdge.Right => Cursors.SizeWE,
            SelectionEdge.Top or SelectionEdge.Bottom => Cursors.SizeNS,
            SelectionEdge.Left | SelectionEdge.Top or SelectionEdge.Right | SelectionEdge.Bottom => Cursors.SizeNWSE,
            SelectionEdge.Right | SelectionEdge.Top or SelectionEdge.Left | SelectionEdge.Bottom => Cursors.SizeNESW,
            _ when showBrush => Cursors.None,
            _ when _drag == DragMode.Move || (inside && !IsSuggestedSelection && _tool == ScreenshotTool.None && _drag == DragMode.None) => Cursors.SizeAll,
            _ when inside && _tool == ScreenshotTool.Text => Cursors.IBeam,
            _ when _tool != ScreenshotTool.None && !inside => Cursors.Arrow,
            _ => Cursors.Cross
        };

        BrushCursor.Visibility = showBrush ? Visibility.Visible : Visibility.Collapsed;
        if (showBrush)
        {
            bool outline = _tool is ScreenshotTool.Mosaic or ScreenshotTool.Eraser;
            double size = Math.Max(StrokeWidth, 6 * _scale);
            BrushCursor.Width = BrushCursor.Height = size;
            if (outline)
            {
                BrushCursor.Fill = null;
                BrushCursor.Stroke = _accentBrush;
            }
            else
            {
                var targetColor = _styles[_tool].Color;
                double targetOpacity = _tool == ScreenshotTool.Marker ? 0.5 : 1.0;
                if (_brushCursorFill.Color != targetColor) _brushCursorFill.Color = targetColor;
                if (_brushCursorFill.Opacity != targetOpacity) _brushCursorFill.Opacity = targetOpacity;
                BrushCursor.Fill = _brushCursorFill;
                BrushCursor.Stroke = null;
            }
            BrushCursor.StrokeThickness = 1.5 * _scale;
            Canvas.SetLeft(BrushCursor, p.X - size / 2);
            Canvas.SetTop(BrushCursor, p.Y - size / 2);
        }
    }

    // ── Colour picker ───────────────────────────────────────────────────────────

    private (int X, int Y) PixelAt(Point p) => (
        Math.Clamp((int)Math.Floor(p.X), 0, _imageBounds.Width - 1),
        Math.Clamp((int)Math.Floor(p.Y), 0, _imageBounds.Height - 1));

    private static string ToHex(Color color) => $"#{color.R:X2}{color.G:X2}{color.B:X2}";

    /// <summary>Copies the colour code and offers the colour to the drawing tools. Reads the untouched screenshot.</summary>
    private void PickColor(Point p)
    {
        var pixel = PixelAt(p);
        var color = _capture.ColorAt(pixel.X, pixel.Y);

        int index = _palette.IndexOf(color);
        if (index < 0 || index >= _fixedColorCount)
        {
            if (_palette.Count > _fixedColorCount)
            {
                _palette.RemoveAt(_fixedColorCount);
                ColorButtons.Children.RemoveAt(_fixedColorCount);
            }
            _palette.Add(color);
            AddColorButton(color);
        }
        // The highlighter keeps its own colour, which is usually light; the picked one is still in its palette.
        // Not saved: reading a colour code should not change the tools in later screenshots.
        foreach (var tool in new[] { ScreenshotTool.Shape, ScreenshotTool.Line, ScreenshotTool.Pencil, ScreenshotTool.Text, ScreenshotTool.Mosaic })
        {
            _styles[tool].Color = color;
        }

        if (ScreenshotOutput.CopyText(this, ToHex(color), "ShotCopyColorFailedFmt"))
        {
            _copiedPixel = pixel;
        }
        ShowMagnifier(p);
    }

    private void ShowMagnifier(Point p)
    {
        var pixel = PixelAt(p);
        var color = _capture.ColorAt(pixel.X, pixel.Y);
        if (_copiedPixel != pixel)
        {
            _copiedPixel = null;
        }

        const int half = MagnifierPixels / 2;
        _magnifierBrush.Viewbox = new Rect(pixel.X - half, pixel.Y - half, MagnifierPixels, MagnifierPixels);
        if (_pickerSwatchBrush.Color != color) _pickerSwatchBrush.Color = color;
        PickerHex.Text = ToHex(color);
        bool isCopied = _copiedPixel is not null;
        PickerDetail.Text = isCopied
            ? LocalizationManager.Get("ShotColorCopied")
            : $"RGB {color.R}, {color.G}, {color.B}";

        Magnifier.Visibility = Visibility.Visible;
        var monitor = _capture.MonitorAt(pixel.X, pixel.Y);
        if (Math.Abs(_lastMagnifierScale - monitor.Scale) > 0.001 || _lastMagnifierCopied != isCopied || _cachedMagnifierSize.Width <= 0)
        {
            _cachedMagnifierSize = MeasureScaled(Magnifier, monitor.Scale);
            _lastMagnifierScale = monitor.Scale;
            _lastMagnifierCopied = isCopied;
        }
        var size = _cachedMagnifierSize;
        double gap = 18 * monitor.Scale;
        double x = p.X + gap + size.Width <= monitor.Bounds.Right ? p.X + gap : p.X - gap - size.Width;
        double y = p.Y + gap + size.Height <= monitor.Bounds.Bottom ? p.Y + gap : p.Y - gap - size.Height;
        Canvas.SetLeft(Magnifier, x);
        Canvas.SetTop(Magnifier, y);
    }

    // ── Annotations ─────────────────────────────────────────────────────────────

    private double StrokeWidth
    {
        get
        {
            double width = new[] { 2.0, 4.0, 8.0 }[_styles[_tool].SizeIndex] * _scale;
            return _tool switch
            {
                ScreenshotTool.Marker => width * 4,
                ScreenshotTool.Mosaic or ScreenshotTool.Eraser => width * 6,
                _ => width
            };
        }
    }

    private double TextSize => new[] { 16.0, 24.0, 40.0 }[_styles[ScreenshotTool.Text].SizeIndex] * _scale;

    private void ExtendDrawing(Point p)
    {
        if (_tool is ScreenshotTool.Shape or ScreenshotTool.Line || IsMosaicArea)
        {
            var end = _tool == ScreenshotTool.Line ? SnapLine(p, _points[0]) : SnapSquare(p);
            if (_points.Count == 1)
            {
                _points.Add(end);
            }
            else
            {
                _points[1] = end;
            }
        }
        else if ((p - _points[^1]).Length >= 1)
        {
            _points.Add(p);
        }
    }

    private Drawing? BuildPreview()
    {
        var color = _styles[_tool].Color;
        return _tool switch
        {
            ScreenshotTool.Shape => AnnotationFactory.Shape(_points[0], _points[^1], EllipseKind.IsChecked == true, color, StrokeWidth),
            ScreenshotTool.Line => AnnotationFactory.Line(_points, StraightKind.IsChecked != true, color, StrokeWidth),
            ScreenshotTool.Pencil => AnnotationFactory.Pencil(_points, color, StrokeWidth),
            ScreenshotTool.Marker => AnnotationFactory.Marker(_points, color, StrokeWidth),
            ScreenshotTool.Mosaic => _factory.Mosaic(_points, StrokeWidth, _mosaicMode, _mosaicStrength, color, _mosaicClip),
            ScreenshotTool.Eraser => _factory.Eraser(_points, StrokeWidth),
            _ => null
        };
    }

    /// <summary>Shift draws squares and circles.</summary>
    private Point SnapSquare(Point p)
    {
        if (!Keyboard.Modifiers.HasFlag(ModifierKeys.Shift))
        {
            return p;
        }
        var delta = p - _points[0];
        double side = Math.Max(Math.Abs(delta.X), Math.Abs(delta.Y));
        return _points[0] + new Vector(delta.X < 0 ? -side : side, delta.Y < 0 ? -side : side);
    }

    private Point SnapLine(Point p) => SnapLine(p, _points[^2]);

    /// <summary>Shift snaps lines to multiples of 45 degrees.</summary>
    private static Point SnapLine(Point p, Point from)
    {
        if (!Keyboard.Modifiers.HasFlag(ModifierKeys.Shift))
        {
            return p;
        }
        var delta = p - from;
        double angle = Math.Round(Math.Atan2(delta.Y, delta.X) / (Math.PI / 4)) * (Math.PI / 4);
        return from + new Vector(Math.Cos(angle), Math.Sin(angle)) * delta.Length;
    }

    private void FinishPolyline()
    {
        _drawingPolyline = false;
        // The last point only follows the cursor and was never clicked.
        _points.RemoveAt(_points.Count - 1);
        Commit(_points.Count >= 2 ? BuildPreview() : null);
    }

    private void CancelPolyline()
    {
        _drawingPolyline = false;
        RefreshAnnotations();
    }

    private void BeginText(Point p)
    {
        var color = new SolidColorBrush(_styles[ScreenshotTool.Text].Color);
        _textBox = new TextBox
        {
            AcceptsReturn = true,
            Background = System.Windows.Media.Brushes.Transparent,
            Foreground = color,
            CaretBrush = color,
            BorderBrush = (System.Windows.Media.Brush)FindResource("ShotAccent"),
            BorderThickness = new Thickness(1),
            Padding = new Thickness(0),
            FontFamily = AnnotationFactory.TextFont,
            FontSize = TextSize,
            MinWidth = TextSize * 2
        };
        Canvas.SetLeft(_textBox, p.X);
        Canvas.SetTop(_textBox, p.Y - TextSize * 0.7);
        Root.Children.Insert(Root.Children.IndexOf(Surface) + 1, _textBox);
        _textBox.Focus();
    }

    private void CommitText()
    {
        if (_textBox is not { } box)
        {
            return;
        }
        // The box indents its text by its border plus 2 units; match it so the text does not jump.
        var origin = new Point(Canvas.GetLeft(box) + 3, Canvas.GetTop(box) + 1);
        string text = box.Text.TrimEnd();
        RemoveTextBox();
        if (text.Length > 0)
        {
            Commit(AnnotationFactory.Text(text, origin, ((SolidColorBrush)box.Foreground).Color, box.FontSize));
        }
    }

    private void RemoveTextBox()
    {
        Root.Children.Remove(_textBox);
        _textBox = null;
        Focus();
    }

    /// <summary>Completes whatever is half-finished before a toolbar command runs.</summary>
    private void CommitPending()
    {
        CommitText();
        if (_drawingPolyline)
        {
            FinishPolyline();
        }
    }

    private void Commit(Drawing? drawing)
    {
        if (drawing is not null)
        {
            _history.Add(drawing);
        }
        UpdateHistoryButtons();
        UpdateMosaicClip();
        Annotations.UpdateCommitted(_history.Items);
        Annotations.UpdatePreview(null);
    }

    // Both mosaic and blur sample the original screenshot. Preserve opaque masks underneath.
    // Rebuild only on history changes, not for each pointer move.
    private void UpdateMosaicClip()
    {
        GeometryGroup? masks = null;
        foreach (var drawing in _history.Items)
        {
            if (drawing is GeometryDrawing { Pen: null, Brush: SolidColorBrush { Color.A: 255 } } mask)
            {
                masks ??= new GeometryGroup { FillRule = FillRule.Nonzero };
                masks.Children.Add(mask.Geometry);
            }
        }
        _mosaicClip = masks is null ? null : new CombinedGeometry(GeometryCombineMode.Exclude, _fullBoundsGeometry, masks);
        _mosaicClip?.Freeze();
    }

    private void RefreshAnnotations(Drawing? preview = null) => Annotations.UpdatePreview(preview);

    private void UpdateHistoryButtons()
    {
        UndoButton.IsEnabled = _history.CanUndo;
        // The live content is captured again, so annotations would be lost.
        ScrollButton.IsEnabled = _history.Items.Count == 0;
        RedoButton.IsEnabled = _history.CanRedo;
    }

    // ── Selection visuals ───────────────────────────────────────────────────────

    private void SetSelection(PixelRect selection)
    {
        _selection = selection;
        UpdateSelectionVisuals();
    }

    private void UpdateSelectionVisuals()
    {
        bool visible = !_selection.IsEmpty;
        var rect = visible ? new Rect(_selection.X, _selection.Y, _selection.Width, _selection.Height) : Rect.Empty;
        if (visible)
        {
            _selectionCutoutGeometry.Rect = rect;
            if (!ReferenceEquals(Dim.Data, _dimGeometry))
            {
                Dim.Data = _dimGeometry;
            }
        }
        else if (!ReferenceEquals(Dim.Data, _fullBoundsGeometry))
        {
            Dim.Data = _fullBoundsGeometry;
        }
        _clipGeometry.Rect = rect;

        var visibility = visible ? Visibility.Visible : Visibility.Collapsed;
        CaptureHint.Visibility = !visible && _drag == DragMode.None ? Visibility.Visible : Visibility.Collapsed;
        Outline.Visibility = visibility;
        SizeLabel.Visibility = visibility;
        foreach (var handle in _handles)
        {
            handle.Visibility = visibility;
        }
        bool showToolbar = visible && _drag is DragMode.None or DragMode.Draw;
        Toolbar.Visibility = showToolbar ? Visibility.Visible : Visibility.Collapsed;
        OptionsBar.Visibility = showToolbar && HasOptions ? Visibility.Visible : Visibility.Collapsed;
        if (!visible)
        {
            return;
        }

        var monitor = _capture.MonitorAt(_selection.Right - 1, _selection.Bottom - 1);
        _scale = monitor.Scale;
        bool scaleChanged = Math.Abs(_appliedHandleScale - _scale) > 0.001;

        // The outline sits just outside the selection so it never covers the picture.
        double stroke = 2 * _scale;
        if (scaleChanged)
        {
            Outline.StrokeThickness = stroke;
        }
        Outline.Width = rect.Width + stroke * 2;
        Outline.Height = rect.Height + stroke * 2;
        Canvas.SetLeft(Outline, rect.X - stroke);
        Canvas.SetTop(Outline, rect.Y - stroke);

        double handleSize = HandleSize * _scale;
        double halfHandle = handleSize / 2;
        for (int i = 0; i < _handles.Length; i++)
        {
            var (x, y) = SelectionGeometry.GetHandlePosition(_selection, SelectionGeometry.Handles[i]);
            if (scaleChanged)
            {
                _handles[i].Width = _handles[i].Height = handleSize;
                _handles[i].StrokeThickness = 1.5 * _scale;
            }
            Canvas.SetLeft(_handles[i], x - halfHandle);
            Canvas.SetTop(_handles[i], y - halfHandle);
        }
        _appliedHandleScale = _scale;

        if (_lastSizeLabelW != _selection.Width || _lastSizeLabelH != _selection.Height || Math.Abs(_lastSizeLabelScale - _scale) > 0.001)
        {
            SizeText.Text = $"{_selection.Width} × {_selection.Height} px";
            _cachedSizeLabelSize = MeasureScaled(SizeLabel);
            _lastSizeLabelW = _selection.Width;
            _lastSizeLabelH = _selection.Height;
            _lastSizeLabelScale = _scale;
        }
        double labelY = rect.Y - _cachedSizeLabelSize.Height - 8 * _scale;
        Canvas.SetLeft(SizeLabel, Math.Max(0, Math.Min(rect.X, _imageBounds.Width - _cachedSizeLabelSize.Width)));
        Canvas.SetTop(SizeLabel, labelY >= monitor.Bounds.Y ? labelY : rect.Y + 8 * _scale);

        if (showToolbar)
        {
            PlaceToolbars(monitor.Bounds);
        }
    }

    private bool HasOptions => _tool is not (ScreenshotTool.None or ScreenshotTool.ColorPicker);

    private void PlaceToolbars(PixelRect monitor)
    {
        double gap = 8 * _scale;
        // Keep both rows at the same scale on narrow, high-DPI screens.
        var size = MeasureScaled(Toolbar);
        var options = HasOptions ? MeasureScaled(OptionsBar) : default;
        double widest = Math.Max(size.Width, options.Width);
        double barScale = _scale;
        if (widest > monitor.Width)
        {
            barScale *= monitor.Width / widest;
            size = MeasureScaled(Toolbar, barScale);
            if (HasOptions) options = MeasureScaled(OptionsBar, barScale);
        }
        var (x, y) = SelectionGeometry.PlaceToolbar(_selection, size.Width, size.Height, gap, monitor);
        // Root coordinates are physical pixels. Snap only the chrome, never the captured image.
        x = Math.Clamp(Math.Round(x), monitor.X, Math.Max(monitor.X, Math.Floor(monitor.Right - size.Width)));
        y = Math.Clamp(Math.Round(y), monitor.Y, Math.Max(monitor.Y, Math.Floor(monitor.Bottom - size.Height)));
        Canvas.SetLeft(Toolbar, x);
        Canvas.SetTop(Toolbar, y);
        if (y < _selection.Y && x < Canvas.GetLeft(SizeLabel) + SizeLabel.DesiredSize.Width)
        {
            // Both are above the selection and would overlap.
            Canvas.SetTop(SizeLabel, _selection.Y + gap);
        }
        if (!HasOptions)
        {
            return;
        }

        gap = 4 * _scale;
        double below = y + size.Height + gap;
        bool toolbarAboveSelection = y + size.Height <= _selection.Y;
        bool fitsBelow = !toolbarAboveSelection && below + options.Height <= monitor.Bottom;
        Canvas.SetLeft(OptionsBar, Math.Clamp(x, monitor.X, Math.Max(monitor.X, Math.Floor(monitor.Right - options.Width))));
        double optionsY = fitsBelow || y - gap - options.Height < monitor.Y ? below : y - gap - options.Height;
        Canvas.SetTop(OptionsBar, Math.Clamp(Math.Round(optionsY), monitor.Y, Math.Max(monitor.Y, Math.Floor(monitor.Bottom - options.Height))));
    }

    private System.Windows.Size MeasureScaled(FrameworkElement element) => MeasureScaled(element, _scale);

    /// <summary>Scales an element for a monitor and returns its size in pixels.</summary>
    private static System.Windows.Size MeasureScaled(FrameworkElement element, double scale)
    {
        if (element.LayoutTransform is ScaleTransform existing)
        {
            if (Math.Abs(existing.ScaleX - scale) > 0.001 || Math.Abs(existing.ScaleY - scale) > 0.001)
            {
                existing.ScaleX = scale;
                existing.ScaleY = scale;
            }
        }
        else
        {
            element.LayoutTransform = new ScaleTransform(scale, scale);
        }
        element.Measure(new System.Windows.Size(double.PositiveInfinity, double.PositiveInfinity));
        return element.DesiredSize;
    }

    // ── Toolbar ─────────────────────────────────────────────────────────────────

    private void CreateStyleButtons()
    {
        var swatch = (Style)FindResource("SwatchButton");
        foreach (double diameter in new[] { 6.0, 10.0, 16.0 })
        {
            SizeButtons.Children.Add(new ToggleButton
            {
                Style = swatch,
                Tag = diameter,
                Background = (System.Windows.Media.Brush)FindResource("TextPrimary")
            });
        }
        foreach (var color in _palette)
        {
            AddColorButton(color);
        }
        string[] sizeKeys = { "ShotSizeSmall", "ShotSizeMedium", "ShotSizeLarge" };
        for (int i = 0; i < sizeKeys.Length; i++)
        {
            var button = (ToggleButton)SizeButtons.Children[i];
            button.SetResourceReference(ToolTipProperty, sizeKeys[i]);
            button.SetResourceReference(AutomationProperties.NameProperty, sizeKeys[i]);
        }
    }

    /// <summary>Starts with the options chosen in earlier screenshots.</summary>
    private void ApplySavedChoices()
    {
        foreach (var (tool, style) in _styles)
        {
            if (_choices.Sizes.TryGetValue(tool.ToString(), out int size))
            {
                style.SizeIndex = size;
            }
            if (_choices.Colors.TryGetValue(tool.ToString(), out string? hex))
            {
                style.Color = (Color)System.Windows.Media.ColorConverter.ConvertFromString(hex);
                // The palette has room for one color taken from the screen.
                if (_palette.Count == _fixedColorCount && !_palette.Contains(style.Color))
                {
                    _palette.Add(style.Color);
                    AddColorButton(style.Color);
                }
            }
        }
        if (_choices.ShapeKind is { } shape)
        {
            CheckOnly(ShapeKinds, shape);
        }
        if (_choices.LineKind is { } line)
        {
            CheckOnly(LineKinds, line);
        }
        if (_choices.MosaicKind is { } mosaic)
        {
            _mosaicMode = (MosaicMode)CheckOnly(MosaicKinds, mosaic);
        }
        if (_choices.MosaicStrength is { } strength)
        {
            _mosaicStrength = CheckOnly(MosaicStrengths, strength);
        }
    }

    private void AddColorButton(Color color) => ColorButtons.Children.Add(new ToggleButton
    {
        Style = (Style)FindResource("SwatchButton"),
        Tag = 16.0,
        Background = new SolidColorBrush(color),
        ToolTip = ToHex(color)
    });

    private void SelectTool(ScreenshotTool tool)
    {
        CommitPending();
        Magnifier.Visibility = Visibility.Collapsed;
        _tool = tool;
        if (tool != ScreenshotTool.None)
        {
            _suggestedSelection = default;
        }
        foreach (var (candidate, button) in _toolButtons)
        {
            button.IsChecked = candidate == tool;
        }
        if (HasOptions)
        {
            ShapeKinds.Visibility = tool == ScreenshotTool.Shape ? Visibility.Visible : Visibility.Collapsed;
            LineKinds.Visibility = tool == ScreenshotTool.Line ? Visibility.Visible : Visibility.Collapsed;
            MosaicOptions.Visibility = tool == ScreenshotTool.Mosaic ? Visibility.Visible : Visibility.Collapsed;
            UpdateToolOptions();
            CheckOnly(SizeButtons, _styles[tool].SizeIndex);
            CheckOnly(ColorButtons, _palette.IndexOf(_styles[tool].Color));
        }
        UpdateSelectionVisuals();
    }

    private static int CheckOnly(System.Windows.Controls.Panel group, int index)
    {
        for (int i = 0; i < group.Children.Count; i++)
        {
            ((ToggleButton)group.Children[i]).IsChecked = i == index;
        }
        return index;
    }

    private static int CheckOnly(System.Windows.Controls.Panel group, RoutedEventArgs e) =>
        CheckOnly(group, group.Children.IndexOf((UIElement)e.OriginalSource));

    private void OnToolClick(object sender, RoutedEventArgs e)
    {
        var tool = _toolButtons.First(pair => ReferenceEquals(pair.Value, e.OriginalSource)).Key;
        SelectTool(tool == _tool ? ScreenshotTool.None : tool);
    }

    private void OnShapeKindClick(object sender, RoutedEventArgs e)
    {
        _choices.ShapeKind = CheckOnly(ShapeKinds, e);
        SavedToolChoices.Save(_choices);
    }

    private void OnMosaicKindClick(object sender, RoutedEventArgs e)
    {
        _mosaicMode = (MosaicMode)CheckOnly(MosaicKinds, e);
        _choices.MosaicKind = (int)_mosaicMode;
        SavedToolChoices.Save(_choices);
        UpdateToolOptions();
        UpdateSelectionVisuals();
    }

    private void UpdateToolOptions()
    {
        bool solid = _mosaicMode is MosaicMode.SolidRectangle or MosaicMode.SolidEllipse;
        MosaicStrengths.Visibility = solid || _mosaicMode == MosaicMode.Blackout ? Visibility.Collapsed : Visibility.Visible;
        SizeButtons.Visibility = IsMosaicArea ? Visibility.Collapsed : Visibility.Visible;
        ColorButtons.Visibility = _tool == ScreenshotTool.Eraser || (_tool == ScreenshotTool.Mosaic && !solid)
            ? Visibility.Collapsed : Visibility.Visible;
    }

    private void OnMosaicStrengthClick(object sender, RoutedEventArgs e)
    {
        _choices.MosaicStrength = _mosaicStrength = CheckOnly(MosaicStrengths, e);
        SavedToolChoices.Save(_choices);
    }

    private void OnLineKindClick(object sender, RoutedEventArgs e)
    {
        CommitPending();
        _choices.LineKind = CheckOnly(LineKinds, e);
        SavedToolChoices.Save(_choices);
    }

    private void OnSizeClick(object sender, RoutedEventArgs e)
    {
        _choices.Sizes[_tool.ToString()] = _styles[_tool].SizeIndex = CheckOnly(SizeButtons, e);
        SavedToolChoices.Save(_choices);
        if (_textBox is not null)
        {
            _textBox.FontSize = TextSize;
        }
    }

    private void OnColorClick(object sender, RoutedEventArgs e)
    {
        _styles[_tool].Color = _palette[CheckOnly(ColorButtons, e)];
        _choices.Colors[_tool.ToString()] = ToHex(_styles[_tool].Color);
        SavedToolChoices.Save(_choices);
        if (_textBox is not null)
        {
            _textBox.Foreground = _textBox.CaretBrush = new SolidColorBrush(_styles[_tool].Color);
        }
    }

    private void OnUndoClick(object sender, RoutedEventArgs e) => Undo();
    private void OnRedoClick(object sender, RoutedEventArgs e) => Redo();
    private void OnCloseClick(object sender, RoutedEventArgs e) => Close();
    private void OnSaveClick(object sender, RoutedEventArgs e) => SaveAndClose();
    private void OnCopyClick(object sender, RoutedEventArgs e) => CopyAndClose();

    private void OnReadTextClick(object sender, RoutedEventArgs e) => ReadTextAndClose();

    private void OnScrollClick(object sender, RoutedEventArgs e)
    {
        CommitPending();
        if (_history.Items.Count > 0)
        {
            return;
        }
        var monitor = _capture.MonitorAt(_selection.X + _selection.Width / 2.0, _selection.Y + _selection.Height / 2.0);
        PixelRect ToScreen(PixelRect r) => r with { X = r.X + _capture.Bounds.X, Y = r.Y + _capture.Bounds.Y };
        ScrollRequested?.Invoke(ToScreen(_selection), monitor with { Bounds = ToScreen(monitor.Bounds) });
        Close();
    }

    private void OnPinClick(object sender, RoutedEventArgs e)
    {
        CommitPending();
        PinRequested?.Invoke(RenderResult(), _capture.Bounds.X + _selection.X, _capture.Bounds.Y + _selection.Y);
        Close();
    }

    private void ReadTextAndClose()
    {
        CommitPending();
        // Includes the annotations, so covered text stays covered.
        TextRequested?.Invoke(RenderResult());
        Close();
    }

    private void Undo()
    {
        CommitPending();
        _history.Undo();
        Commit(null);
    }

    private void Redo()
    {
        CommitPending();
        _history.Redo();
        Commit(null);
    }

    private void CopyAndClose()
    {
        CommitPending();
        if (ScreenshotOutput.Copy(this, RenderResult()))
        {
            Close();
        }
    }

    private void SaveAndClose()
    {
        CommitPending();
        if (ScreenshotOutput.Save(this, RenderResult()))
        {
            Close();
        }
    }

    private BitmapSource RenderResult()
    {
        // Fast path: when there are no annotations, crop the frozen capture directly without WPF rasterization.
        if (_history.Items.Count == 0)
        {
            var cropped = new CroppedBitmap(_capture.Image, new Int32Rect(_selection.X, _selection.Y, _selection.Width, _selection.Height));
            var fastResult = new FormatConvertedBitmap(cropped, PixelFormats.Bgr24, null, 0);
            fastResult.Freeze();
            return fastResult;
        }

        var visual = new DrawingVisual();
        using (var dc = visual.RenderOpen())
        {
            dc.PushTransform(new TranslateTransform(-_selection.X, -_selection.Y));
            dc.DrawImage(_capture.Image, new Rect(0, 0, _imageBounds.Width, _imageBounds.Height));
            foreach (var item in _history.Items)
            {
                dc.DrawDrawing(item);
            }
        }
        var target = new RenderTargetBitmap(_selection.Width, _selection.Height, 96, 96, PixelFormats.Pbgra32);
        target.Render(visual);
        // Screenshots are opaque; dropping alpha avoids black pictures in programs that misread it.
        var result = new FormatConvertedBitmap(target, PixelFormats.Bgr24, null, 0);
        result.Freeze();
        return result;
    }

    // ── Keyboard ────────────────────────────────────────────────────────────────

    /// <summary>Steps back once: text, polyline, active tool, and finally the overlay itself.</summary>
    private void CancelStep()
    {
        if (_textBox is not null)
        {
            RemoveTextBox();
        }
        else if (_drawingPolyline)
        {
            CancelPolyline();
        }
        else if (_tool != ScreenshotTool.None)
        {
            SelectTool(ScreenshotTool.None);
        }
        else
        {
            Close();
        }
    }

    protected override void OnPreviewKeyDown(System.Windows.Input.KeyEventArgs e)
    {
        base.OnPreviewKeyDown(e);
        if (_drag != DragMode.None)
        {
            return;
        }
        if (e.Key == Key.Escape)
        {
            e.Handled = true;
            CancelStep();
            return;
        }
        // While typing, Enter, Ctrl+C and Ctrl+Z belong to the text box.
        if (_textBox is not null || _selection.IsEmpty)
        {
            return;
        }

        bool ctrl = Keyboard.Modifiers.HasFlag(ModifierKeys.Control);
        bool shift = Keyboard.Modifiers.HasFlag(ModifierKeys.Shift);
        Action? action = e.Key switch
        {
            Key.Enter when _drawingPolyline => FinishPolyline,
            Key.Enter => CopyAndClose,
            Key.C when ctrl => CopyAndClose,
            Key.S when ctrl => SaveAndClose,
            Key.T when ctrl => ReadTextAndClose,
            Key.Z when ctrl && shift => Redo,
            Key.Z when ctrl => Undo,
            Key.Y when ctrl => Redo,
            _ => null
        };
        if (action is not null)
        {
            e.Handled = true;
            action();
        }
    }
}
