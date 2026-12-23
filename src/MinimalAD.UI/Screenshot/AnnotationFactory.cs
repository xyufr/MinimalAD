using System.Buffers;
using System.Globalization;
using System.Windows;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using Brush = System.Windows.Media.Brush;
using Color = System.Windows.Media.Color;
using FontFamily = System.Windows.Media.FontFamily;
using Pen = System.Windows.Media.Pen;
using Point = System.Windows.Point;

namespace MinimalAD.UI.Screenshot;

internal enum ScreenshotTool
{
    None,
    Shape,
    Line,
    Pencil,
    Marker,
    Mosaic,
    Text,
    Eraser,
    ColorPicker
}

/// <summary>
/// Turns pointer input into frozen drawings in image pixels, used both on screen and for the exported picture.
/// Mosaic and eraser are strokes painted with a pixelated or the untouched copy of the screenshot, so they
/// line up with the picture exactly and undo like any other annotation.
/// </summary>
internal sealed class AnnotationFactory
{
    public static readonly FontFamily TextFont = new("Segoe UI, Microsoft YaHei UI");
    private static readonly Typeface TextTypeface = new(TextFont, FontStyles.Normal, FontWeights.Normal, FontStretches.Normal);
    private static readonly Dictionary<Color, SolidColorBrush> BrushCache = new();
    private const byte MarkerAlpha = 0x66;

    private readonly BitmapSource _image;
    private readonly int _mosaicBlock;
    private readonly Brush _originalBrush;
    private Brush? _mosaicBrush;

    public AnnotationFactory(BitmapSource image, double maxMonitorScale)
    {
        _image = image;
        _mosaicBlock = Math.Max(8, (int)Math.Round(12 * maxMonitorScale));
        _originalBrush = CreateImageBrush(image, image.PixelWidth, image.PixelHeight);
    }

    private static SolidColorBrush BrushFor(Color color)
    {
        if (!BrushCache.TryGetValue(color, out var brush))
        {
            if (BrushCache.Count > 64)
            {
                BrushCache.Clear();
            }
            brush = new SolidColorBrush(color);
            brush.Freeze();
            BrushCache[color] = brush;
        }
        return brush;
    }

    public static Drawing Shape(Point from, Point to, bool ellipse, Color color, double width)
    {
        var rect = new Rect(from, to);
        Geometry geometry = ellipse ? new EllipseGeometry(rect) : new RectangleGeometry(rect);
        return Stroke(geometry, BrushFor(color), width);
    }

    /// <summary>Straight line through all points, optionally ending in an arrow head.</summary>
    public static Drawing Line(IReadOnlyList<Point> points, bool arrow, Color color, double width)
    {
        var brush = BrushFor(color);
        var tip = points[^1];
        int previous = points.Count - 2;
        while (previous >= 0 && (tip - points[previous]).Length < 1)
        {
            previous--;
        }
        if (!arrow || previous < 0)
        {
            return Stroke(Polyline(points), brush, width);
        }

        var direction = tip - points[previous];
        double headLength = Math.Min(width * 2.5 + 8, direction.Length);
        direction.Normalize();
        var normal = new Vector(-direction.Y, direction.X) * headLength * 0.5;
        var headBase = tip - direction * headLength;

        // The shaft stops inside the head so its round cap never pokes out of the tip.
        var shaft = new Point[previous + 2];
        for (int i = 0; i <= previous; i++)
        {
            shaft[i] = points[i];
        }
        shaft[previous + 1] = tip - direction * headLength * 0.8;
        var group = new DrawingGroup();
        group.Children.Add(Stroke(Polyline(shaft), brush, width));
        group.Children.Add(new GeometryDrawing(brush, null, Polyline(new[] { tip, headBase + normal, headBase - normal }, close: true)));
        group.Freeze();
        return group;
    }

    public static Drawing Pencil(IReadOnlyList<Point> points, Color color, double width) =>
        Stroke(Polyline(points), BrushFor(color), width);

    public static Drawing Marker(IReadOnlyList<Point> points, Color color, double width) =>
        Stroke(Polyline(points), BrushFor(Color.FromArgb(MarkerAlpha, color.R, color.G, color.B)), width);

    public Drawing Mosaic(IReadOnlyList<Point> points, double width)
    {
        _mosaicBrush ??= CreateMosaicBrush();
        var group = new DrawingGroup();
        RenderOptions.SetBitmapScalingMode(group, BitmapScalingMode.NearestNeighbor);
        group.Children.Add(Stroke(Polyline(points), _mosaicBrush, width));
        group.Freeze();
        return group;
    }

    public Drawing Eraser(IReadOnlyList<Point> points, double width) => Stroke(Polyline(points), _originalBrush, width);

    public static Drawing Text(string text, Point origin, Color color, double fontSize)
    {
        var formatted = new FormattedText(text, CultureInfo.CurrentUICulture, System.Windows.FlowDirection.LeftToRight,
            TextTypeface, fontSize, BrushFor(color), 1.0);
        var group = new DrawingGroup();
        using (var dc = group.Open())
        {
            dc.DrawText(formatted, origin);
        }
        group.Freeze();
        return group;
    }

    private static Drawing Stroke(Geometry geometry, Brush brush, double width)
    {
        var pen = new Pen(brush, width)
        {
            StartLineCap = PenLineCap.Round,
            EndLineCap = PenLineCap.Round,
            LineJoin = PenLineJoin.Round
        };
        var drawing = new GeometryDrawing(null, pen, geometry);
        drawing.Freeze();
        return drawing;
    }

    private static Geometry Polyline(IReadOnlyList<Point> points, bool close = false)
    {
        var geometry = new StreamGeometry();
        using (var context = geometry.Open())
        {
            context.BeginFigure(points[0], isFilled: close, isClosed: close);
            if (points.Count == 1)
            {
                // A zero-length segment with round caps renders a dot for a single click.
                context.LineTo(points[0] + new Vector(0.01, 0), isStroked: true, isSmoothJoin: true);
            }
            for (int i = 1; i < points.Count; i++)
            {
                context.LineTo(points[i], isStroked: true, isSmoothJoin: true);
            }
        }
        geometry.Freeze();
        return geometry;
    }

    private static Brush CreateImageBrush(BitmapSource source, double width, double height)
    {
        var brush = new ImageBrush(source)
        {
            ViewportUnits = BrushMappingMode.Absolute,
            Viewport = new Rect(0, 0, width, height),
            Stretch = Stretch.Fill
        };
        brush.Freeze();
        return brush;
    }

    /// <summary>Averages every block, so the original pixels cannot be read back from the exported picture.</summary>
    private Brush CreateMosaicBrush()
    {
        int width = _image.PixelWidth;
        int height = _image.PixelHeight;
        int block = _mosaicBlock;
        int columns = (width + block - 1) / block;
        int rows = (height + block - 1) / block;
        int stride = width * 4;
        byte[] band = ArrayPool<byte>.Shared.Rent(stride * block);
        var result = new byte[columns * rows * 4];

        try
        {
            for (int row = 0; row < rows; row++)
            {
                int top = row * block;
                int bandHeight = Math.Min(block, height - top);
                _image.CopyPixels(new Int32Rect(0, top, width, bandHeight), band, stride, 0);
                int rowResultOffset = row * columns * 4;

                for (int column = 0; column < columns; column++)
                {
                    int left = column * block;
                    int blockWidth = Math.Min(block, width - left);
                    int byteStart = left * 4;
                    int byteSpan = blockWidth * 4;
                    int b = 0, g = 0, r = 0;

                    for (int y = 0, rowOff = byteStart; y < bandHeight; y++, rowOff += stride)
                    {
                        int end = rowOff + byteSpan;
                        for (int i = rowOff; i < end; i += 4)
                        {
                            b += band[i];
                            g += band[i + 1];
                            r += band[i + 2];
                        }
                    }

                    int count = bandHeight * blockWidth;
                    int target = rowResultOffset + column * 4;
                    result[target] = (byte)(b / count);
                    result[target + 1] = (byte)(g / count);
                    result[target + 2] = (byte)(r / count);
                }
            }
        }
        finally
        {
            ArrayPool<byte>.Shared.Return(band);
        }

        var small = BitmapSource.Create(columns, rows, 96, 96, PixelFormats.Bgr32, null, result, columns * 4);
        small.Freeze();
        return CreateImageBrush(small, columns * block, rows * block);
    }
}

/// <summary>
/// Draws committed annotations and the active preview on separate DrawingVisuals,
/// so high-frequency mouse-move previews never re-render the committed annotation history.
/// </summary>
internal sealed class AnnotationLayer : FrameworkElement
{
    private readonly DrawingVisual _committedVisual = new();
    private readonly DrawingVisual _previewVisual = new();

    public AnnotationLayer()
    {
        AddVisualChild(_committedVisual);
        AddVisualChild(_previewVisual);
        IsHitTestVisible = false;
    }

    protected override int VisualChildrenCount => 2;

    protected override Visual GetVisualChild(int index) => index switch
    {
        0 => _committedVisual,
        1 => _previewVisual,
        _ => throw new ArgumentOutOfRangeException(nameof(index))
    };

    public void UpdateCommitted(IReadOnlyList<Drawing> items)
    {
        using var dc = _committedVisual.RenderOpen();
        for (int i = 0; i < items.Count; i++)
        {
            dc.DrawDrawing(items[i]);
        }
    }

    public void UpdatePreview(Drawing? preview)
    {
        using var dc = _previewVisual.RenderOpen();
        if (preview is not null)
        {
            dc.DrawDrawing(preview);
        }
    }
}
