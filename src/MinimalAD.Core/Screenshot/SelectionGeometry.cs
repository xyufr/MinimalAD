namespace MinimalAD.Core.Screenshot;

/// <summary>Integer rectangle in physical screen pixels.</summary>
public readonly record struct PixelRect(int X, int Y, int Width, int Height)
{
    public int Right => X + Width;
    public int Bottom => Y + Height;
    public bool IsEmpty => Width <= 0 || Height <= 0;

    public bool Contains(double x, double y) => x >= X && x < Right && y >= Y && y < Bottom;
}

[Flags]
public enum SelectionEdge
{
    None = 0,
    Left = 1,
    Top = 2,
    Right = 4,
    Bottom = 8
}

/// <summary>
/// Pure geometry behind the screenshot overlay: creating, moving and resizing the selection and placing the toolbar.
/// </summary>
public static class SelectionGeometry
{
    public static readonly IReadOnlyList<SelectionEdge> Handles = new[]
    {
        SelectionEdge.Left | SelectionEdge.Top, SelectionEdge.Top, SelectionEdge.Right | SelectionEdge.Top,
        SelectionEdge.Left, SelectionEdge.Right,
        SelectionEdge.Left | SelectionEdge.Bottom, SelectionEdge.Bottom, SelectionEdge.Right | SelectionEdge.Bottom
    };

    public static PixelRect FromPoints(double x1, double y1, double x2, double y2, PixelRect bounds)
    {
        int left = Clamp(Math.Min(x1, x2), bounds.X, bounds.Right);
        int top = Clamp(Math.Min(y1, y2), bounds.Y, bounds.Bottom);
        int right = Clamp(Math.Max(x1, x2), bounds.X, bounds.Right);
        int bottom = Clamp(Math.Max(y1, y2), bounds.Y, bounds.Bottom);
        return new PixelRect(left, top, right - left, bottom - top);
    }

    /// <summary>Moves the selection without letting it leave <paramref name="bounds"/>.</summary>
    public static PixelRect Move(PixelRect start, double dx, double dy, PixelRect bounds) => start with
    {
        X = Clamp(start.X + dx, bounds.X, Math.Max(bounds.X, bounds.Right - start.Width)),
        Y = Clamp(start.Y + dy, bounds.Y, Math.Max(bounds.Y, bounds.Bottom - start.Height))
    };

    /// <summary>Drags the given edges; dragging an edge past the opposite one flips the rectangle.</summary>
    public static PixelRect Resize(PixelRect start, SelectionEdge edges, double dx, double dy, PixelRect bounds)
    {
        double left = start.X + (edges.HasFlag(SelectionEdge.Left) ? dx : 0);
        double right = start.Right + (edges.HasFlag(SelectionEdge.Right) ? dx : 0);
        double top = start.Y + (edges.HasFlag(SelectionEdge.Top) ? dy : 0);
        double bottom = start.Bottom + (edges.HasFlag(SelectionEdge.Bottom) ? dy : 0);
        return FromPoints(left, top, right, bottom, bounds);
    }

    public static (double X, double Y) GetHandlePosition(PixelRect selection, SelectionEdge handle)
    {
        double x = handle.HasFlag(SelectionEdge.Left) ? selection.X
            : handle.HasFlag(SelectionEdge.Right) ? selection.Right
            : selection.X + selection.Width / 2.0;
        double y = handle.HasFlag(SelectionEdge.Top) ? selection.Y
            : handle.HasFlag(SelectionEdge.Bottom) ? selection.Bottom
            : selection.Y + selection.Height / 2.0;
        return (x, y);
    }

    /// <summary>
    /// Right-aligns the toolbar under the selection; when there is no room it goes above, then inside the selection.
    /// </summary>
    public static (double X, double Y) PlaceToolbar(PixelRect selection, double width, double height, double gap, PixelRect monitor)
    {
        double x = Math.Clamp(selection.Right - width, monitor.X, Math.Max(monitor.X, monitor.Right - width));

        double y = selection.Bottom + gap;
        if (y + height > monitor.Bottom)
        {
            y = selection.Y - gap - height;
        }
        if (y < monitor.Y)
        {
            y = Math.Min(selection.Bottom, monitor.Bottom) - gap - height;
        }
        return (x, Math.Max(y, monitor.Y));
    }

    private static int Clamp(double value, int min, int max) =>
        (int)Math.Clamp(Math.Round(value, MidpointRounding.AwayFromZero), min, max);
}
