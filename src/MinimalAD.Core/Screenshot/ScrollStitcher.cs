using System.IO.Compression;
using System.Runtime.InteropServices;

namespace MinimalAD.Core.Screenshot;

public enum ScrollStep
{
    /// <summary>The content moved up and the new part was added.</summary>
    Added,
    /// <summary>The content did not move.</summary>
    Unchanged,
    /// <summary>The picture changed, but it does not overlap the previous one.</summary>
    NoOverlap,
    /// <summary>Only a part scrolled, such as a code box inside the page. Nothing was added.</summary>
    Partial
}

/// <summary>
/// Joins pictures of a scrolling area into one tall picture. Pictures are 32-bit BGR without padding, all of one size.
/// Fixed headers, footers and sidebars are handled because only pixels that changed decide how far the content moved.
/// </summary>
public sealed class ScrollStitcher
{
    private const int ColorTolerance = 10;
    private const int EdgeContrast = 24;
    private const int MaxSamples = 6000;
    private const int MinSamples = 30;
    private const double MinScore = 0.75;

    // The joined picture from top to bottom. It always ends with the rows of the previous picture.
    private readonly List<Part> _parts = new();
    private readonly object _lock = new();
    private (Part Part, byte[] Pixels)? _unpacked;
    private int _packedCount;

    // Fixed header and footer: the fewest rows that stayed the same in any step.
    private int _fixedTop;
    private int _fixedBottom;
    private bool _hasFixedRows;
    private int _height;
    private byte[] _previous;

    public ScrollStitcher(int width, int height, byte[] first)
    {
        if (first.Length != width * height * 4)
        {
            throw new ArgumentException("The picture has the wrong size.", nameof(first));
        }
        Width = width;
        _height = height;
        _previous = (byte[])first.Clone();
        Append(_previous, height);
    }

    public int Width { get; }

    /// <summary>Rows of one picture.</summary>
    public int FrameHeight => _height;

    /// <summary>Rows joined so far.</summary>
    public int Height { get; private set; }

    /// <summary>How far the content moved in the last <see cref="ScrollStep.Added"/> step.</summary>
    public int LastShift { get; private set; }

    /// <summary>
    /// Part of the content outside a fixed header and footer that did not move in the last step, from 0 to 1.
    /// </summary>
    public double LastStillPart { get; private set; }

    /// <param name="maxStillPart">With more unmoved content than this, the result is <see cref="ScrollStep.Partial"/>.</param>
    /// <param name="expectedShift">Decides between equally good positions in repeating content; 0 if unknown.</param>
    public ScrollStep Add(byte[] frame, int expectedShift = 0, double maxStillPart = 1)
    {
        if (frame.Length != _previous.Length)
        {
            throw new ArgumentException("The picture has the wrong size.", nameof(frame));
        }
        // Rows at the bottom that did not change can be a fixed footer. They cannot show where the content went, and
        // they are replaced instead of kept.
        int footer = CountUnchangedRows(frame, fromTop: false);
        int header = CountUnchangedRows(frame, fromTop: true);
        var (step, shift) = FindShift(_previous, frame, footer, expectedShift);
        if (step != ScrollStep.Added)
        {
            return step;
        }
        if (LastStillPart > maxStillPart)
        {
            return ScrollStep.Partial;
        }
        _fixedTop = _hasFixedRows ? Math.Min(_fixedTop, header) : header;
        _fixedBottom = _hasFixedRows ? Math.Min(_fixedBottom, footer) : footer;
        _hasFixedRows = true;

        // Both pictures show the rows up to here. Joining them in the middle of these avoids everything that sticks to
        // the edges, such as a header, a footer, a floating button or a fade.
        int overlap = _height - shift;
        int last = overlap - Math.Min(footer, overlap);
        int first = Math.Min(header, last);
        int seam = (first + last) / 2;
        RemoveBottomRows(overlap - seam);
        int stride = Width * 4;
        int added = _height - seam;
        Append(frame.AsSpan((_height - added) * stride, added * stride).ToArray(), added);
        _previous = (byte[])frame.Clone();
        LastShift = shift;
        return ScrollStep.Added;
    }

    /// <summary>
    /// Changes the height of the pictures after the user moved the lower edge of the area. The joined picture gets longer
    /// or shorter with it.
    /// </summary>
    /// <param name="frame">The area with its new height. The content must be where it was in the last picture.</param>
    public void Resize(byte[] frame, int height)
    {
        if (height <= 0 || frame.Length != Width * height * 4)
        {
            throw new ArgumentException("The picture has the wrong size.", nameof(frame));
        }
        // The distance to the lower edge is another one now; the next step finds it again.
        _hasFixedRows = false;
        _fixedTop = _fixedBottom = 0;
        // Replaces the lower half as well, because the old edge can be faded.
        int seam = Math.Min(_height, height) / 2;
        RemoveBottomRows(_height - seam);
        Append(frame.AsSpan(seam * Width * 4).ToArray(), height - seam);
        _height = height;
        _previous = (byte[])frame.Clone();
    }

    /// <summary>Copies rows of the joined picture. Can be used from any thread once nothing is added any more.</summary>
    public void CopyRows(int firstRow, int rows, byte[] target)
    {
        int stride = Width * 4;
        lock (_lock)
        {
            int index = FindPart(firstRow);
            for (int done = 0; done < rows; index++)
            {
                var part = _parts[index];
                int skip = firstRow + done - part.Start;
                int count = Math.Min(part.Rows - skip, rows - done);
                Buffer.BlockCopy(Unpack(part), skip * stride, target, done * stride, count * stride);
                done += count;
            }
        }
    }

    private void Append(byte[] pixels, int rows)
    {
        lock (_lock)
        {
            _parts.Add(new Part { Start = Height, Rows = rows, Pixels = pixels });
            Height += rows;
            // Only the rows of the last picture can still be replaced. A long page would need gigabytes uncompressed.
            for (; _packedCount < _parts.Count && _parts[_packedCount].End <= Height - 2 * _height; _packedCount++)
            {
                var part = _parts[_packedCount];
                using var buffer = new MemoryStream();
                using (var zip = new DeflateStream(buffer, CompressionLevel.Fastest))
                {
                    zip.Write(part.Pixels!, 0, part.Rows * Width * 4);
                }
                part.Packed = buffer.ToArray();
                part.Pixels = null;
            }
        }
    }

    private int FindPart(int row)
    {
        int low = 0, high = _parts.Count - 1;
        while (low < high)
        {
            int middle = (low + high + 1) / 2;
            (low, high) = _parts[middle].Start <= row ? (middle, high) : (low, middle - 1);
        }
        return low;
    }

    private byte[] Unpack(Part part)
    {
        if (part.Pixels is not null)
        {
            return part.Pixels;
        }
        // Rows are mostly read in order, so one part is enough.
        if (_unpacked is not { } cached || cached.Part != part)
        {
            var pixels = new byte[part.Rows * Width * 4];
            using var zip = new DeflateStream(new MemoryStream(part.Packed!), CompressionMode.Decompress);
            zip.ReadExactly(pixels);
            _unpacked = cached = (part, pixels);
        }
        return cached.Pixels;
    }

    private sealed class Part
    {
        public int Start;
        public int Rows;
        public byte[]? Pixels;
        public byte[]? Packed;
        public int End => Start + Rows;
    }

    private (ScrollStep Step, int Shift) FindShift(byte[] before, byte[] after, int footer, int expected)
    {
        int width = Width, height = _height;
        var a = MemoryMarshal.Cast<byte, uint>(before);
        var b = MemoryMarshal.Cast<byte, uint>(after);

        // Horizontal edges such as the top and bottom of letters show a vertical move best; flat areas match anywhere.
        var changed = new List<int>();
        int edges = 0;
        var still = new List<int>();
        int columnStep = Math.Max(1, width / 400);
        for (int y = 1; y < height; y++)
        {
            int row = y * width;
            // Shifting the start of each row covers all columns over several rows.
            for (int x = y % columnStep; x < width; x += columnStep)
            {
                int i = row + x;
                if (Same(b[i], b[i - width], EdgeContrast))
                {
                    continue;
                }
                edges++;
                if (!Same(a[i], b[i], ColorTolerance) || !Same(a[i - width], b[i - width], ColorTolerance))
                {
                    changed.Add(i);
                }
                else
                {
                    still.Add(i);
                }
            }
        }

        if (changed.Count >= MinSamples)
        {
            int end = a.Length - footer * width;
            // Many programs fade the content out at the top and bottom, so the middle is compared first.
            int margin = height / 8;
            foreach (bool exact in new[] { true, false })
            {
                foreach (int ignored in new[] { margin, 0 })
                {
                    int shift = MatchShift(a, b, width, height, changed, ignored, end - ignored * width, exact, expected);
                    if (shift > 0)
                    {
                        LastStillPart = MeasureStillPart(a, b, changed, still, shift);
                        return (ScrollStep.Added, shift);
                    }
                }
            }
        }

        // A blinking cursor or a small animation is not a scroll.
        return (changed.Count < MinSamples || changed.Count < edges * 0.05 ? ScrollStep.Unchanged : ScrollStep.NoOverlap, 0);
    }

    /// <summary>Text with regular lines often looks the same after a scroll, so pixels that fit both are ignored.</summary>
    private double MeasureStillPart(ReadOnlySpan<uint> before, ReadOnlySpan<uint> after, List<int> changed, List<int> still, int shift)
    {
        // Rows below came into view with this step and have nothing to compare with.
        int first = _fixedTop * Width, end = (_height - Math.Max(_fixedBottom, shift)) * Width, offset = shift * Width;
        int moved = 0, stayed = 0;
        foreach (int i in changed)
        {
            moved += i >= first && i < end ? 1 : 0;
        }
        foreach (int i in still)
        {
            if (i < first || i >= end)
            {
                continue;
            }
            bool fits = Same(before[i + offset], after[i], ColorTolerance)
                        && Same(before[i + offset - Width], after[i - Width], ColorTolerance);
            stayed += fits ? 0 : 1;
        }
        return moved + stayed == 0 ? 0 : stayed / (double)(moved + stayed);
    }

    /// <summary>Compares every possible shift and returns the best one, or 0 if none is convincing.</summary>
    /// <param name="exact">False also accepts content that moved by a fraction of a pixel.</param>
    private static int MatchShift(ReadOnlySpan<uint> before, ReadOnlySpan<uint> after, int width, int height,
        List<int> changed, int firstRow, int end, bool exact, int expected)
    {
        int stride = Math.Max(1, changed.Count / MaxSamples);
        int needed = Math.Max(MinSamples / 2, changed.Count / stride / 20);
        var scores = new double[height];
        double best = 0;
        for (int shift = 1; shift < height; shift++)
        {
            int offset = shift * width;
            int tested = 0, matched = 0;
            for (int n = 0; n < changed.Count; n += stride)
            {
                int i = changed[n];
                if (i < firstRow * width)
                {
                    continue;
                }
                if (i + offset >= end)
                {
                    break; // Sorted from top to bottom.
                }
                tested++;
                if (exact
                        ? Same(after[i], before[i + offset], ColorTolerance) &&
                          Same(after[i - width], before[i + offset - width], ColorTolerance)
                        : IsBetweenRows(before, i + offset, width, after[i]) &&
                          IsBetweenRows(before, i + offset - width, width, after[i - width]))
                {
                    matched++;
                }
            }
            if (tested >= needed)
            {
                scores[shift] = matched / (double)tested;
                best = Math.Max(best, scores[shift]);
            }
        }
        if (best < MinScore)
        {
            return 0;
        }

        int found = 0;
        for (int shift = 1; shift < height; shift++)
        {
            if (scores[shift] >= best - 0.02 && (found == 0 || Math.Abs(shift - expected) < Math.Abs(found - expected)))
            {
                found = shift;
            }
        }
        if (!exact)
        {
            // This comparison is loose, so the position must stand out from all others.
            for (int shift = 1; shift < height; shift++)
            {
                if (Math.Abs(shift - found) > 4 && 1 - scores[shift] < 0.1 + 2.5 * (1 - best))
                {
                    return 0;
                }
            }
        }
        return found;
    }

    /// <summary>True if the colour can be a mix of the pixel and the one above or below it.</summary>
    private static bool IsBetweenRows(ReadOnlySpan<uint> pixels, int index, int width, uint color)
    {
        uint middle = pixels[index];
        uint above = index >= width ? pixels[index - width] : middle;
        uint below = index + width < pixels.Length ? pixels[index + width] : middle;
        for (int bits = 0; bits < 24; bits += 8)
        {
            int m = (int)(middle >> bits) & 0xFF, u = (int)(above >> bits) & 0xFF, d = (int)(below >> bits) & 0xFF;
            int value = (int)(color >> bits) & 0xFF;
            if (value < Math.Min(m, Math.Min(u, d)) - ColorTolerance || value > Math.Max(m, Math.Max(u, d)) + ColorTolerance)
            {
                return false;
            }
        }
        return true;
    }

    /// <summary>Counts from the top or bottom edge until the first row that differs from the previous picture.</summary>
    private int CountUnchangedRows(byte[] frame, bool fromTop)
    {
        var a = MemoryMarshal.Cast<byte, uint>(_previous);
        var b = MemoryMarshal.Cast<byte, uint>(frame);
        // The scroll bar moves next to a fixed header or footer.
        int allowed = Width / 50;
        for (int rows = 0; rows < _height; rows++)
        {
            int different = 0;
            int start = (fromTop ? rows : _height - 1 - rows) * Width;
            for (int i = start; i < start + Width; i++)
            {
                if (!Same(a[i], b[i], ColorTolerance) && ++different > allowed)
                {
                    return rows;
                }
            }
        }
        return _height;
    }

    private void RemoveBottomRows(int rows)
    {
        lock (_lock)
        {
            Height -= rows;
            while (_parts.Count > 0 && _parts[^1].Start >= Height)
            {
                _parts.RemoveAt(_parts.Count - 1);
            }
            if (_parts.Count > 0)
            {
                _parts[^1].Rows = Math.Min(_parts[^1].Rows, Height - _parts[^1].Start);
            }
            _packedCount = Math.Min(_packedCount, _parts.Count);
        }
    }

    private static bool Same(uint p, uint q, int tolerance) =>
        ((p ^ q) & 0xFFFFFF) == 0 ||
        (Math.Abs((int)(p & 0xFF) - (int)(q & 0xFF)) <= tolerance &&
         Math.Abs((int)((p >> 8) & 0xFF) - (int)((q >> 8) & 0xFF)) <= tolerance &&
         Math.Abs((int)((p >> 16) & 0xFF) - (int)((q >> 16) & 0xFF)) <= tolerance);
}
