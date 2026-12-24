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

/// <summary>Why a picture does not continue the joined one.</summary>
public enum ScrollMismatch
{
    /// <summary>Scrolled too far in either direction, or something else is shown.</summary>
    Unknown,
    /// <summary>The content is a little above the end of the joined picture.</summary>
    ScrolledUp,
    /// <summary>Nothing scrolled, but a part looks different, such as a menu, an animation or a loaded image.</summary>
    ContentChanged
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

    // A large floating banner hides most of what both pictures show. A few exact matches are enough if nothing else fits.
    private const double MinClearScore = 0.12;
    private const int MinClearMatches = 60;
    private const int MinClearRows = 12;
    private const int CellsPerSide = 8;
    private const double MinSameCells = 0.6;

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

    /// <summary>Rows of the previous picture above this are not in the joined one; older pictures show them better.</summary>
    private int _previousSeam;

    /// <summary>Same position as <see cref="_previous"/>, but with changed content. Never part of the result itself.</summary>
    private byte[]? _changed;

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
    /// <param name="expectedShift">
    /// Decides between equally good positions in repeating content, and must fit if only little of the content does.
    /// 0 if unknown.
    /// </param>
    public ScrollStep Add(byte[] frame, int expectedShift = 0, double maxStillPart = 1)
    {
        if (frame.Length != _previous.Length)
        {
            throw new ArgumentException("The picture has the wrong size.", nameof(frame));
        }
        var step = Add(_previous, frame, expectedShift, maxStillPart);
        if (step == ScrollStep.NoOverlap && _changed is not null)
        {
            step = Add(_changed, frame, expectedShift, maxStillPart);
        }
        return step;
    }

    /// <summary>
    /// Explains <see cref="ScrollStep.NoOverlap"/>. After <see cref="ScrollMismatch.ContentChanged"/> the next pictures
    /// can also continue from <paramref name="frame"/>.
    /// </summary>
    /// <param name="maxStillPart">As in <see cref="Add(byte[], int, double)"/>: this much stays still in a normal scroll.</param>
    public ScrollMismatch Explain(byte[] frame, double maxStillPart)
    {
        if (frame.Length != _previous.Length)
        {
            throw new ArgumentException("The picture has the wrong size.", nameof(frame));
        }
        double limit = Math.Max(MinSameCells, maxStillPart);
        if (MeasureSameCells(_previous, frame) > limit || (_changed is not null && MeasureSameCells(_changed, frame) > limit))
        {
            _changed = (byte[])frame.Clone();
            return ScrollMismatch.ContentChanged;
        }

        double stillPart = LastStillPart;
        // Seen backwards, scrolling up is scrolling down.
        var (step, _) = FindShift(frame, _previous, CountUnchangedRows(_previous, frame, fromTop: false), 0);
        LastStillPart = stillPart;
        return step == ScrollStep.Added ? ScrollMismatch.ScrolledUp : ScrollMismatch.Unknown;
    }

    /// <summary>
    /// Part of the cells with content that look exactly the same. Whole cells, because table lines and regular text
    /// fit in many places after a scroll as well.
    /// </summary>
    private double MeasureSameCells(byte[] before, byte[] after)
    {
        var a = MemoryMarshal.Cast<byte, uint>(before);
        var b = MemoryMarshal.Cast<byte, uint>(after);
        Span<bool> hasContent = stackalloc bool[CellsPerSide * CellsPerSide];
        Span<bool> differs = stackalloc bool[CellsPerSide * CellsPerSide];
        // A fixed header and footer look the same wherever the page is.
        int top = _fixedTop, rows = _height - _fixedBottom - top;
        for (int y = 1; y < rows; y++)
        {
            int row = (top + y) * Width, cellRow = y * CellsPerSide / rows * CellsPerSide;
            for (int x = 0; x < Width; x++)
            {
                int cell = cellRow + x * CellsPerSide / Width;
                hasContent[cell] |= !Same(b[row + x], b[row + x - Width], EdgeContrast);
                differs[cell] |= !Same(a[row + x], b[row + x], ColorTolerance);
            }
        }
        int same = 0, total = 0;
        for (int i = 0; i < hasContent.Length; i++)
        {
            total += hasContent[i] || differs[i] ? 1 : 0;
            same += hasContent[i] && !differs[i] ? 1 : 0;
        }
        return total == 0 ? 0 : same / (double)total;
    }

    private ScrollStep Add(byte[] previous, byte[] frame, int expectedShift, double maxStillPart)
    {
        // Rows at the bottom that did not change can be a fixed footer. They cannot show where the content went, and
        // they are replaced instead of kept.
        int footer = CountUnchangedRows(previous, frame, fromTop: false);
        int header = CountUnchangedRows(previous, frame, fromTop: true);
        var (step, shift) = FindShift(previous, frame, footer, expectedShift);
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
        int seam = FindSeam(previous, frame, shift, first, last);
        _previousSeam = seam;
        RemoveBottomRows(overlap - seam);
        int stride = Width * 4;
        int added = _height - seam;
        Append(frame.AsSpan((_height - added) * stride, added * stride).ToArray(), added);
        _previous = (byte[])frame.Clone();
        _changed = null;
        LastShift = shift;
        return ScrollStep.Added;
    }

    /// <summary>
    /// The middle of the largest part that looks the same in both pictures. Floating banners and half-transparent headers
    /// do not, and would otherwise be repeated in every step.
    /// </summary>
    private int FindSeam(byte[] before, byte[] after, int shift, int first, int last)
    {
        if (last <= first)
        {
            return first;
        }
        var a = MemoryMarshal.Cast<byte, uint>(before);
        var b = MemoryMarshal.Cast<byte, uint>(after);
        int rows = last - first;
        var different = new int[rows];
        // Above the seam everything comes from the previous picture, possibly with a floating banner, and below it from
        // the new one, possibly with a header. Edges that stayed in place give them away.
        var banner = new int[rows];
        var header = new int[rows];
        for (int y = 0; y < rows; y++)
        {
            int row = (first + y) * Width, source = row + shift * Width;
            for (int x = 0; x < Width; x++)
            {
                if (Same(a[source + x], b[row + x], ColorTolerance))
                {
                    continue;
                }
                different[y]++;
                banner[y] += first + y + shift >= _previousSeam && IsFixedEdge(a, b, source + x) ? 1 : 0;
                header[y] += IsFixedEdge(a, b, row + x) ? 1 : 0;
            }
        }
        // Cut where the fewest of these end up in the picture.
        var kept = new long[rows + 1];
        kept[0] = header.Sum(n => (long)n);
        for (int y = 0; y < rows; y++)
        {
            kept[y + 1] = kept[y] + banner[y] - header[y];
        }
        long fewest = kept.Min() + Width / 50;
        // Something fixed at the side, such as the scroll bar, differs in every row.
        var sorted = (int[])different.Clone();
        Array.Sort(sorted);
        int allowed = sorted[sorted.Length / 10] + Width / 50;
        int bestStart = 0, bestLength = 0, start = 0;
        for (int i = 0; i <= different.Length; i++)
        {
            if (i < different.Length && different[i] <= allowed && kept[i] <= fewest)
            {
                continue;
            }
            if (i - start > bestLength)
            {
                (bestStart, bestLength) = (start, i - start);
            }
            start = i + 1;
        }
        return first + (bestLength > 0 ? bestStart + bestLength / 2 : Array.IndexOf(kept, kept.Min()));
    }

    private bool IsFixedEdge(ReadOnlySpan<uint> before, ReadOnlySpan<uint> after, int index) =>
        index >= Width && Same(before[index], after[index], ColorTolerance)
        && Same(before[index - Width], after[index - Width], ColorTolerance)
        && !Same(after[index], after[index - Width], EdgeContrast);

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
        _changed = null;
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
                    int shift = MatchShift(before, after, width, height, changed, ignored, end - ignored * width, exact, expected);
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
    private static int MatchShift(byte[] beforeBytes, byte[] afterBytes, int width, int height,
        List<int> changed, int firstRow, int end, bool exact, int expected)
    {
        int stride = Math.Max(1, changed.Count / MaxSamples);
        int needed = Math.Max(MinSamples / 2, changed.Count / stride / 20);
        var scores = new double[height];
        var matches = new int[height];
        Parallel.For(1, height, shift =>
        {
            var before = MemoryMarshal.Cast<byte, uint>(beforeBytes);
            var after = MemoryMarshal.Cast<byte, uint>(afterBytes);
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
                matches[shift] = matched;
            }
        });
        double best = scores.Max();
        if (best < MinScore)
        {
            return exact ? FindClearShift(beforeBytes, afterBytes, width, changed, stride, firstRow, end, scores, matches, expected) : 0;
        }

        int found = 0;
        for (int shift = 1; shift < height; shift++)
        {
            if (scores[shift] >= best - 0.02 && (found == 0 || Math.Abs(shift - expected) < Math.Abs(found - expected)))
            {
                found = shift;
            }
        }
        // Being close to the expected position must not cost a row.
        for (int shift = Math.Max(1, found - 3), last = Math.Min(found + 3, height - 1); shift <= last; shift++)
        {
            found = scores[shift] > scores[found] ? shift : found;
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

    /// <summary>
    /// The shift with the most matches, if it fits far better than all others and in enough rows. One line that fits by
    /// chance is not enough.
    /// </summary>
    private static int FindClearShift(byte[] beforeBytes, byte[] afterBytes, int width, List<int> changed, int stride,
        int firstRow, int end, double[] scores, int[] matches, int expected)
    {
        int found = Array.IndexOf(matches, matches.Max());
        if (expected > 0)
        {
            // Sections that open or close by themselves move parts of the page. The wheel says which part to follow.
            int nearby = expected;
            for (int shift = Math.Max(1, expected - 3); shift <= Math.Min(expected + 3, scores.Length - 1); shift++)
            {
                nearby = matches[shift] > matches[Math.Min(nearby, scores.Length - 1)] ? shift : nearby;
            }
            var sorted = (int[])matches.Clone();
            Array.Sort(sorted);
            if (nearby < scores.Length && matches[nearby] >= Math.Max(MinClearMatches, 5 * sorted[sorted.Length / 2])
                && matches[nearby] >= matches[found] / 4 && scores[nearby] >= MinClearScore && CountMatchingRows(nearby) >= MinClearRows)
            {
                return nearby;
            }
            if (Math.Abs(found - expected) > Math.Max(3, expected / 50))
            {
                // Too uncertain. A shorter step shows more of the same content.
                return 0;
            }
        }
        if (matches[found] < MinClearMatches || scores[found] < MinClearScore)
        {
            return 0;
        }
        for (int shift = 1; shift < scores.Length; shift++)
        {
            if (Math.Abs(shift - found) > 3 && (scores[shift] > scores[found] / 2 || matches[shift] > matches[found] / 2))
            {
                return 0;
            }
        }
        return CountMatchingRows(found) >= MinClearRows ? found : 0;

        int CountMatchingRows(int shift)
        {
            var before = MemoryMarshal.Cast<byte, uint>(beforeBytes);
            var after = MemoryMarshal.Cast<byte, uint>(afterBytes);
            var rows = new HashSet<int>();
            int offset = shift * width;
            for (int n = 0; n < changed.Count; n += stride)
            {
                int i = changed[n];
                if (i >= firstRow * width && i + offset < end && Same(after[i], before[i + offset], ColorTolerance)
                    && Same(after[i - width], before[i + offset - width], ColorTolerance))
                {
                    rows.Add(i / width);
                }
            }
            return rows.Count;
        }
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
    private int CountUnchangedRows(byte[] previous, byte[] frame, bool fromTop)
    {
        var a = MemoryMarshal.Cast<byte, uint>(previous);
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
