using System.Windows;
using System.Windows.Media;
using MinimalAD.Core.Performance;
using Brush = System.Windows.Media.Brush;
using Pen = System.Windows.Media.Pen;
using Point = System.Windows.Point;
using Size = System.Windows.Size;

namespace MinimalAD.UI.Performance;

/// <summary>A ring that fills clockwise from the top. The text inside it is placed on top in XAML.</summary>
public sealed class RingGauge : FrameworkElement
{
    private const double Thickness = 5.5;

    public static readonly DependencyProperty ValueProperty = Register(nameof(Value), 0.0);
    public static readonly DependencyProperty TrackProperty = Register<Brush?>(nameof(Track), null);
    public static readonly DependencyProperty FillProperty = Register<Brush?>(nameof(Fill), null);

    /// <summary>0 to 100.</summary>
    public double Value { get => (double)GetValue(ValueProperty); set => SetValue(ValueProperty, value); }
    public Brush? Track { get => (Brush?)GetValue(TrackProperty); set => SetValue(TrackProperty, value); }
    public Brush? Fill { get => (Brush?)GetValue(FillProperty); set => SetValue(FillProperty, value); }

    private static DependencyProperty Register<T>(string name, T value) =>
        DependencyProperty.Register(name, typeof(T), typeof(RingGauge),
            new FrameworkPropertyMetadata(value, FrameworkPropertyMetadataOptions.AffectsRender));

    protected override void OnRender(DrawingContext dc)
    {
        double radius = (Math.Min(ActualWidth, ActualHeight) - Thickness) / 2;
        if (radius <= 0)
        {
            return;
        }
        var center = new Point(ActualWidth / 2, ActualHeight / 2);
        dc.DrawEllipse(null, new Pen(Track, Thickness), center, radius, radius);

        double share = Math.Clamp(Value / 100, 0, 1);
        if (share <= 0)
        {
            return;
        }
        var pen = new Pen(Fill, Thickness) { StartLineCap = PenLineCap.Round, EndLineCap = PenLineCap.Round };
        if (share > 0.995)
        {
            // An arc that ends where it starts draws nothing.
            dc.DrawEllipse(null, pen, center, radius, radius);
            return;
        }
        double angle = share * 2 * Math.PI;
        var arc = new StreamGeometry();
        using (var ctx = arc.Open())
        {
            ctx.BeginFigure(new Point(center.X, center.Y - radius), isFilled: false, isClosed: false);
            ctx.ArcTo(new Point(center.X + radius * Math.Sin(angle), center.Y - radius * Math.Cos(angle)),
                new Size(radius, radius), 0, share > 0.5, SweepDirection.Clockwise, isStroked: true, isSmoothJoin: true);
        }
        arc.Freeze();
        dc.DrawGeometry(null, pen, arc);
    }
}

/// <summary>CPU and Defender usage of the last minute, both from 0 to 100 percent.</summary>
public sealed class TelemetryChart : FrameworkElement
{
    public static readonly DependencyProperty GridBrushProperty = Register(nameof(GridBrush));
    public static readonly DependencyProperty CpuBrushProperty = Register(nameof(CpuBrush));
    public static readonly DependencyProperty DefenderBrushProperty = Register(nameof(DefenderBrush));

    private PerfHistoryPoint[] _points = Array.Empty<PerfHistoryPoint>();

    public Brush? GridBrush { get => (Brush?)GetValue(GridBrushProperty); set => SetValue(GridBrushProperty, value); }
    public Brush? CpuBrush { get => (Brush?)GetValue(CpuBrushProperty); set => SetValue(CpuBrushProperty, value); }
    public Brush? DefenderBrush { get => (Brush?)GetValue(DefenderBrushProperty); set => SetValue(DefenderBrushProperty, value); }

    private static DependencyProperty Register(string name) =>
        DependencyProperty.Register(name, typeof(Brush), typeof(TelemetryChart),
            new FrameworkPropertyMetadata(null, FrameworkPropertyMetadataOptions.AffectsRender));

    public void SetPoints(PerfHistoryPoint[] points)
    {
        _points = points;
        InvalidateVisual();
    }

    protected override void OnRender(DrawingContext dc)
    {
        if (ActualWidth < 10 || ActualHeight < 10)
        {
            return;
        }
        var gridPen = new Pen(GridBrush, 1);
        for (int i = 0; i <= 4; i++)
        {
            double y = Math.Round((ActualHeight - 1) * i / 4) + 0.5;
            dc.DrawLine(gridPen, new Point(0, y), new Point(ActualWidth, y));
        }
        if (_points.Length < 2)
        {
            return;
        }
        DrawSeries(dc, p => p.CpuPercent, CpuBrush);
        DrawSeries(dc, p => p.DefenderCpuPercent, DefenderBrush);
    }

    private void DrawSeries(DrawingContext dc, Func<PerfHistoryPoint, float> value, Brush? brush)
    {
        Point At(int i) => new(
            ActualWidth * i / (_points.Length - 1),
            ActualHeight - 1.5 - Math.Clamp(value(_points[i]) / 100.0, 0, 1) * (ActualHeight - 3));

        StreamGeometry Curve(bool closed)
        {
            var geometry = new StreamGeometry();
            using (var ctx = geometry.Open())
            {
                var previous = At(0);
                ctx.BeginFigure(closed ? new Point(0, ActualHeight) : previous, isFilled: closed, isClosed: closed);
                if (closed)
                {
                    ctx.LineTo(previous, isStroked: false, isSmoothJoin: true);
                }
                for (int i = 1; i < _points.Length; i++)
                {
                    // Level at every sample, so the curve never shows more or less than was measured.
                    var next = At(i);
                    double middle = (previous.X + next.X) / 2;
                    ctx.BezierTo(new Point(middle, previous.Y), new Point(middle, next.Y), next, isStroked: true, isSmoothJoin: true);
                    previous = next;
                }
                if (closed)
                {
                    ctx.LineTo(new Point(ActualWidth, ActualHeight), isStroked: false, isSmoothJoin: true);
                }
            }
            geometry.Freeze();
            return geometry;
        }

        dc.PushOpacity(0.18);
        dc.DrawGeometry(brush, null, Curve(closed: true));
        dc.Pop();
        dc.DrawGeometry(null, new Pen(brush, 1.8) { LineJoin = PenLineJoin.Round }, Curve(closed: false));
    }
}
