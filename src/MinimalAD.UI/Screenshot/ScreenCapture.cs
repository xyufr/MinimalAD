using System.Windows.Media.Imaging;
using MinimalAD.Core.Screenshot;

namespace MinimalAD.UI.Screenshot;

/// <summary>Frozen picture of the whole desktop. Image pixel (0,0) is the top-left of <see cref="Bounds"/>.</summary>
internal sealed record ScreenCapture(
    BitmapSource Image,
    PixelRect Bounds,
    IReadOnlyList<ScreenshotWin32.MonitorArea> Monitors)
{
    [ThreadStatic]
    private static byte[]? s_pixelScratch;

    public static ScreenCapture TakeDesktop()
    {
        using var _ = ScreenshotWin32.UsePhysicalPixels();
        var bounds = ScreenshotWin32.GetVirtualScreen();
        var image = ScreenshotWin32.CaptureScreenBgr32(bounds);

        // Everything after this works relative to the captured image, whose origin is (0,0).
        var monitors = ScreenshotWin32.GetMonitors()
            .Select(m => m with { Bounds = m.Bounds with { X = m.Bounds.X - bounds.X, Y = m.Bounds.Y - bounds.Y } })
            .ToArray();
        return new ScreenCapture(image, bounds, monitors);
    }

    public System.Windows.Media.Color ColorAt(int x, int y)
    {
        var pixel = s_pixelScratch ??= new byte[4];
        Image.CopyPixels(new System.Windows.Int32Rect(x, y, 1, 1), pixel, 4, 0);
        return System.Windows.Media.Color.FromRgb(pixel[2], pixel[1], pixel[0]);
    }

    public ScreenshotWin32.MonitorArea MonitorAt(double x, double y)
    {
        foreach (var monitor in Monitors)
        {
            if (monitor.Bounds.Contains(x, y))
            {
                return monitor;
            }
        }
        return Monitors.Count > 0 ? Monitors[0] : new(new PixelRect(0, 0, Bounds.Width, Bounds.Height), 1.0);
    }
}
