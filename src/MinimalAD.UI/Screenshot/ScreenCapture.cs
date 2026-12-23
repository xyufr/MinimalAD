using System.Drawing.Imaging;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using MinimalAD.Core.Screenshot;

namespace MinimalAD.UI.Screenshot;

/// <summary>Frozen picture of the whole desktop. Image pixel (0,0) is the top-left of <see cref="Bounds"/>.</summary>
internal sealed record ScreenCapture(
    BitmapSource Image,
    PixelRect Bounds,
    IReadOnlyList<ScreenshotWin32.MonitorArea> Monitors)
{
    public static ScreenCapture TakeDesktop()
    {
        using var _ = ScreenshotWin32.UsePhysicalPixels();
        var bounds = ScreenshotWin32.GetVirtualScreen();
        using var bitmap = new System.Drawing.Bitmap(bounds.Width, bounds.Height, System.Drawing.Imaging.PixelFormat.Format32bppRgb);
        using (var g = System.Drawing.Graphics.FromImage(bitmap))
        {
            g.CopyFromScreen(bounds.X, bounds.Y, 0, 0, bitmap.Size);
        }

        var data = bitmap.LockBits(new System.Drawing.Rectangle(0, 0, bitmap.Width, bitmap.Height),
            ImageLockMode.ReadOnly, bitmap.PixelFormat);
        try
        {
            var image = BitmapSource.Create(data.Width, data.Height, 96, 96, PixelFormats.Bgr32, null,
                data.Scan0, data.Stride * data.Height, data.Stride);
            image.Freeze();

            // Everything after this works relative to the captured image, whose origin is (0,0).
            var monitors = ScreenshotWin32.GetMonitors()
                .Select(m => m with { Bounds = m.Bounds with { X = m.Bounds.X - bounds.X, Y = m.Bounds.Y - bounds.Y } })
                .ToArray();
            return new ScreenCapture(image, bounds, monitors);
        }
        finally
        {
            bitmap.UnlockBits(data);
        }
    }

    public System.Windows.Media.Color ColorAt(int x, int y)
    {
        var pixel = new byte[4];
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
