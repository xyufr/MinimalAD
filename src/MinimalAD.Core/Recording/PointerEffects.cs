namespace MinimalAD.Core.Recording;

/// <summary>
/// Makes the mouse easy to follow in a video: a halo around the pointer that changes color while a button is held, and
/// a growing ring for every click. Coordinates are pixels of the picture.
/// </summary>
public sealed class PointerEffects(double scale)
{
    public static readonly TimeSpan RingTime = TimeSpan.FromMilliseconds(500);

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

    private readonly List<(int X, int Y, uint Color, TimeSpan Start)> _rings = new();

    public void Click(int x, int y, bool right, TimeSpan now) => _rings.Add((x, y, right ? RightColor : LeftColor, now));

    public void Clear() => _rings.Clear();

    /// <param name="pointer">Null while the pointer is hidden.</param>
    /// <param name="held">Color of the button that is held down, if any.</param>
    public void Draw(Span<uint> pixels, int width, int height, (int X, int Y)? pointer, uint? held, TimeSpan now)
    {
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
