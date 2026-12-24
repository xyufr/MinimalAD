namespace MinimalAD.Core.Recording;

/// <summary>Picture size and bit rate of a screen recording.</summary>
public readonly record struct VideoFormat(int Width, int Height, int BitRate)
{
    public const int FrameRate = 30;

    /// <summary>The H.264 encoder of Windows does not accept anything smaller.</summary>
    public const int MinSize = 64;

    // Largest picture of H.264 level 5.2, which the encoder and common players support.
    private const int MaxSide = 4096;
    private const double MaxPixels = 4096 * 2304;

    /// <summary>
    /// Keeps the size of the area when possible, because scaling blurs text. H.264 needs even numbers, so an odd
    /// row or column is left out. Larger areas, for example several monitors, are scaled down.
    /// </summary>
    public static VideoFormat ForArea(int width, int height)
    {
        if (width < MinSize || height < MinSize)
        {
            throw new ArgumentOutOfRangeException(nameof(width), $"The area must be at least {MinSize} x {MinSize} pixels.");
        }
        double scale = Math.Min(1, Math.Min((double)MaxSide / Math.Max(width, height), Math.Sqrt(MaxPixels / ((double)width * height))));
        int w = Math.Max(MinSize, (int)(width * scale) & ~1);
        int h = Math.Max(MinSize, (int)(height * scale) & ~1);
        return new VideoFormat(w, h, (int)Math.Clamp(w * (double)h * FrameRate * 0.1, 1_000_000, 30_000_000));
    }
}
