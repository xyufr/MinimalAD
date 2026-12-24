using MinimalAD.Core.Screenshot;

namespace MinimalAD.Core.Recording;

/// <summary>Changes the area of a recording before it starts.</summary>
public static class RecordingArea
{
    /// <summary>
    /// Drags the given edges. They stop at <paramref name="bounds"/> and where the area would become too small for the encoder.
    /// </summary>
    public static PixelRect Resize(PixelRect start, SelectionEdge edges, int dx, int dy, PixelRect bounds)
    {
        int left = start.X, top = start.Y, right = start.Right, bottom = start.Bottom;
        if (edges.HasFlag(SelectionEdge.Left))
        {
            left = Math.Max(bounds.X, Math.Min(left + dx, right - VideoFormat.MinSize));
        }
        if (edges.HasFlag(SelectionEdge.Right))
        {
            right = Math.Min(bounds.Right, Math.Max(right + dx, left + VideoFormat.MinSize));
        }
        if (edges.HasFlag(SelectionEdge.Top))
        {
            top = Math.Max(bounds.Y, Math.Min(top + dy, bottom - VideoFormat.MinSize));
        }
        if (edges.HasFlag(SelectionEdge.Bottom))
        {
            bottom = Math.Min(bounds.Bottom, Math.Max(bottom + dy, top + VideoFormat.MinSize));
        }
        return new PixelRect(left, top, right - left, bottom - top);
    }
}
