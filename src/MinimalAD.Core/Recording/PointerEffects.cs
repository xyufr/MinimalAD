namespace MinimalAD.Core.Recording;

/// <summary>How a video highlights the mouse.</summary>
public enum MouseEffect
{
    /// <summary>A halo around the pointer that changes color while a button is held, and a growing ring for every click.</summary>
    Colors,

    /// <summary>A lens without colors that enlarges the clicked place for a moment.</summary>
    Lens,

    None
}

/// <summary>
/// Makes the mouse easy to follow in a video. Coordinates are pixels of the picture.
/// </summary>
public sealed class PointerEffects(double scale)
{
    public static readonly TimeSpan RingTime = TimeSpan.FromMilliseconds(500);

    /// <summary>From the click until the lens starts to shrink.</summary>
    public static readonly TimeSpan LensTime = TimeSpan.FromMilliseconds(1200);
    public static readonly TimeSpan LensGrowTime = TimeSpan.FromMilliseconds(250);

    // 0xRRGGBB, which is also the order of a 32-bit BGR pixel.
    public const uint HaloColor = 0xFFD600;
    public const uint LeftColor = 0xF5222D;
    public const uint RightColor = 0x1A82FF;

    private const double HaloRadius = 24;
    private const double HaloOpacity = 0.35;
    private const double HeldOpacity = 0.45;
    private const double RingStart = 12;
    private const double RingEnd = 42;
    private const double RingWidth = 4;

    private const double LensRadius = 130;
    private const double LensZoom = 1.8;
    // Large enough for a double click with a shaky hand, but the lens is gone when the pointer reaches the next target.
    private const double LensLeaveDistance = 60;

    private MouseEffect _effect;
    private (int X, int Y, TimeSpan Time)? _lensClick;
    private (int X, int Y) _lensCenter;
    // From 0 (no lens) to 1 (full size).
    private double _lensSize;
    private TimeSpan _lastDraw;
    private uint[] _lensSource = Array.Empty<uint>();

    private readonly List<(int X, int Y, uint Color, TimeSpan Start)> _rings = new();

    public MouseEffect Effect
    {
        get => _effect;
        set
        {
            if (value != _effect)
            {
                _effect = value;
                _rings.Clear();
                _lensClick = null;
                _lensSize = 0;
            }
        }
    }

    public void Click(int x, int y, bool right, TimeSpan now)
    {
        if (_effect == MouseEffect.Colors)
        {
            _rings.Add((x, y, right ? RightColor : LeftColor, now));
        }
        else if (_effect == MouseEffect.Lens)
        {
            _lensClick = (x, y, now);
            _lensCenter = (x, y);
        }
    }

    /// <param name="pointer">Null while the pointer is hidden.</param>
    /// <param name="held">Color of the button that is held down, if any.</param>
    public void Draw(Span<uint> pixels, int width, int height, (int X, int Y)? pointer, uint? held, TimeSpan now)
    {
        if (_effect == MouseEffect.Lens)
        {
            UpdateLens(pointer, now);
            DrawLens(pixels, width, height);
        }
        if (_effect != MouseEffect.Colors)
        {
            return;
        }
        if (pointer is { } p)
        {
            DrawRing(pixels, width, height, p.X, p.Y, 0, HaloRadius * scale, held ?? HaloColor, held is null ? HaloOpacity : HeldOpacity);
        }
        _rings.RemoveAll(r => now - r.Start >= RingTime);
        foreach (var ring in _rings)
        {
            double part = Math.Max(0, (now - ring.Start) / RingTime);
            // Fast at first, then slowing down.
            double radius = (RingStart + (RingEnd - RingStart) * (1 - (1 - part) * (1 - part))) * scale;
            DrawRing(pixels, width, height, ring.X, ring.Y, radius - RingWidth * scale, radius, ring.Color, 1 - part * part);
        }
    }

    private void UpdateLens((int X, int Y)? pointer, TimeSpan now)
    {
        if (pointer is { } p)
        {
            // The place under the pointer is the one that does not shift, so the pointer always shows what it really points at.
            _lensCenter = p;
        }
        if (_lensClick is { } click)
        {
            double dx = _lensCenter.X - click.X, dy = _lensCenter.Y - click.Y;
            if (now - click.Time >= LensTime || Math.Sqrt(dx * dx + dy * dy) > LensLeaveDistance * scale)
            {
                _lensClick = null;
            }
        }
        // Continues from the current size, so that several clicks in a row do not make the lens jump.
        double change = Math.Max(0, (now - _lastDraw) / LensGrowTime);
        _lensSize = Math.Clamp(_lensSize + (_lensClick is null ? -change : change), 0, 1);
        _lastDraw = now;
    }

    private void DrawLens(Span<uint> pixels, int width, int height)
    {
        var (centerX, centerY) = _lensCenter;
        if (_lensSize <= 0 || centerX < 0 || centerY < 0 || centerX >= width || centerY >= height)
        {
            return;
        }
        // Slow at both ends.
        double size = _lensSize * _lensSize * (3 - 2 * _lensSize);
        double zoom = 1 + (LensZoom - 1) * size;
        double radius = Math.Min(LensRadius * scale, 0.35 * Math.Min(width, height)) * (0.6 + 0.4 * size);

        // The picture is changed in place, so the enlarged part is copied first.
        int sourceReach = (int)Math.Ceiling(radius / zoom) + 2;
        int sourceLeft = Math.Max(0, centerX - sourceReach), sourceTop = Math.Max(0, centerY - sourceReach);
        int sourceWidth = Math.Min(width, centerX + sourceReach + 1) - sourceLeft;
        int sourceHeight = Math.Min(height, centerY + sourceReach + 1) - sourceTop;
        if (_lensSource.Length < sourceWidth * sourceHeight)
        {
            _lensSource = new uint[sourceWidth * sourceHeight];
        }
        for (int y = 0; y < sourceHeight; y++)
        {
            pixels.Slice((sourceTop + y) * width + sourceLeft, sourceWidth).CopyTo(_lensSource.AsSpan(y * sourceWidth));
        }

        // Positions in the copy have 16 binary places.
        int step = (int)(65536 / zoom);
        int reach = (int)radius;
        for (int y = Math.Max(0, centerY - reach); y <= Math.Min(height - 1, centerY + reach); y++)
        {
            int dy = y - centerY;
            int half = (int)Math.Sqrt(radius * radius - dy * dy);
            int sourceY = ((centerY - sourceTop) << 16) + dy * step;
            int row = sourceY >> 16;
            var upper = _lensSource.AsSpan(row * sourceWidth, sourceWidth);
            var lower = _lensSource.AsSpan(Math.Min(row + 1, sourceHeight - 1) * sourceWidth, sourceWidth);
            uint downPart = (uint)(sourceY >> 8) & 255;
            int left = Math.Max(0, centerX - half), right = Math.Min(width - 1, centerX + half);
            int sourceX = ((centerX - sourceLeft) << 16) + (left - centerX) * step;
            var target = pixels.Slice(y * width + left, right - left + 1);
            for (int x = 0; x < target.Length; x++, sourceX += step)
            {
                int column = sourceX >> 16, next = Math.Min(column + 1, sourceWidth - 1);
                uint rightPart = (uint)(sourceX >> 8) & 255;
                target[x] = Blend(Blend(upper[column], upper[next], rightPart), Blend(lower[column], lower[next], rightPart), downPart);
            }
        }

        // A white rim with a dark line around it is visible on every background.
        DrawRing(pixels, width, height, centerX, centerY, radius - 1.5 * scale, radius + 3 * scale, 0x000000, 0.45 * size);
        DrawRing(pixels, width, height, centerX, centerY, radius - 2 * scale, radius + 1.5 * scale, 0xFFFFFF, size);
    }

    /// <summary>Blends a smooth ring over the picture; an inner radius of 0 gives a disc.</summary>
    private static void DrawRing(Span<uint> pixels, int width, int height, int centerX, int centerY,
        double inner, double outer, uint color, double opacity)
    {
        int reach = (int)Math.Ceiling(outer) + 1;
        int left = Math.Max(0, centerX - reach), right = Math.Min(width - 1, centerX + reach);
        int top = Math.Max(0, centerY - reach), bottom = Math.Min(height - 1, centerY + reach);
        for (int y = top; y <= bottom; y++)
        {
            for (int x = left; x <= right; x++)
            {
                double dx = x - centerX, dy = y - centerY;
                double distance = Math.Sqrt(dx * dx + dy * dy);
                double cover = Math.Clamp(outer - distance + 0.5, 0, 1);
                if (inner > 0)
                {
                    cover *= Math.Clamp(distance - inner + 0.5, 0, 1);
                }
                if (cover > 0)
                {
                    ref uint pixel = ref pixels[y * width + x];
                    pixel = Blend(pixel, color, (uint)(cover * opacity * 256));
                }
            }
        }
    }

    private static uint Blend(uint under, uint over, uint alpha)
    {
        uint redBlue = ((under & 0xFF00FF) * (256 - alpha) + (over & 0xFF00FF) * alpha) >> 8 & 0xFF00FF;
        uint green = ((under & 0x00FF00) * (256 - alpha) + (over & 0x00FF00) * alpha) >> 8 & 0x00FF00;
        return redBlue | green;
    }
}
