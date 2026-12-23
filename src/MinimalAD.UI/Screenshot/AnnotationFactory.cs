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

internal enum MosaicMode { Brush, Rectangle, Ellipse, Blackout, Blur, SolidRectangle, SolidEllipse }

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
    private readonly double _mosaicScale;
    private readonly Brush _originalBrush;
    private readonly ImageBrush?[] _mosaicBrushes = new ImageBrush?[3];
    private readonly ImageBrush?[] _blurBrushes = new ImageBrush?[3];

    public AnnotationFactory(BitmapSource image, double maxMonitorScale)
    {
        _image = image;
        _mosaicScale = maxMonitorScale;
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

    public Drawing? Mosaic(IReadOnlyList<Point> points, double width, MosaicMode mode, int strength, Color color, Geometry? clip)
    {
        Geometry? area = null;
        if (mode != MosaicMode.Brush)
        {
            var rect = new Rect(points[0], points[^1]);
            if (rect.Width < 1 || rect.Height < 1) return null;
            // Round outward so no antialiased edge can leave a partly visible pixel in a blackout.
            var bounds = new Rect(new Point(Math.Floor(rect.Left), Math.Floor(rect.Top)),
                new Point(Math.Ceiling(rect.Right), Math.Ceiling(rect.Bottom)));
            area = mode is MosaicMode.Ellipse or MosaicMode.SolidEllipse
                ? new EllipseGeometry(bounds) : new RectangleGeometry(bounds);
            if (mode is MosaicMode.Blackout or MosaicMode.SolidRectangle or MosaicMode.SolidEllipse)
            {
                var fill = mode == MosaicMode.Blackout ? Colors.Black : Color.FromRgb(color.R, color.G, color.B);
                var mask = new GeometryDrawing(BrushFor(fill), null, area);
                mask.Freeze();
                return mask;
            }
        }

        // Compute each resolution at most once per capture, never on every pointer move.
        int block = Math.Max(4, (int)Math.Round((6 << strength) * _mosaicScale));
        var brush = _mosaicBrushes[strength] ??= CreateMosaicBrush(block);
        var group = new DrawingGroup { ClipGeometry = clip };
        bool blur = mode == MosaicMode.Blur;
        if (blur)
            brush = _blurBrushes[strength] ??= CreateBlurBrush(brush);
        RenderOptions.SetBitmapScalingMode(group, blur ? BitmapScalingMode.Linear : BitmapScalingMode.NearestNeighbor);
        group.Children.Add(area is null
            ? Stroke(Polyline(points), brush, width)
            : new GeometryDrawing(brush, null, area));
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

    private static ImageBrush CreateImageBrush(BitmapSource source, double width, double height)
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

    // Smooth the already downsampled capture with a 3x3 binomial kernel, then interpolate
    // back to desktop coordinates. This avoids a full-size blur on every drag frame.
    private static ImageBrush CreateBlurBrush(ImageBrush mosaic)
    {
        var source = (BitmapSource)mosaic.ImageSource;
        int width = source.PixelWidth, height = source.PixelHeight;
        int stride = width * 4;
        var pixels = new byte[stride * height];
        var result = new byte[pixels.Length];
        source.CopyPixels(pixels, stride, 0);
        for (int y = 0; y < height; y++)
        {
            int above = y == 0 ? 0 : -stride;
            int below = y == height - 1 ? 0 : stride;
            for (int x = 0; x < width; x++)
            {
                int left = x == 0 ? 0 : -4;
                int right = x == width - 1 ? 0 : 4;
                int Row(int i) => pixels[i + left] + 2 * pixels[i] + pixels[i + right];
                for (int channel = 0; channel < 3; channel++)
                {
                    int i = y * stride + x * 4 + channel;
                    result[i] = (byte)((Row(i + above) + 2 * Row(i) + Row(i + below) + 8) / 16);
                }
            }
        }
        var small = BitmapSource.Create(width, height, 96, 96, PixelFormats.Bgr32, null, result, stride);
        small.Freeze();
        return CreateImageBrush(small, mosaic.Viewport.Width, mosaic.Viewport.Height);
    }

    /// <summary>Average source pixels into blocks. Use an opaque mask for sensitive text.</summary>
    private ImageBrush CreateMosaicBrush(int block)
    {
        int width = _image.PixelWidth;
        int height = _image.PixelHeight;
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
