using System.IO;
using System.Windows;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using MinimalAD.Core.Screenshot;

namespace MinimalAD.UI.Screenshot;

/// <summary>Turns a joined picture into something that can be shown and saved.</summary>
internal static class ScrollPicture
{
    /// <summary>Larger pictures need too much memory and many programs cannot open them.</summary>
    private const long MaxImagePixels = 50_000_000;
    private const int PreviewRows = 800;

    public static bool IsPdfOnly(ScrollStitcher picture) => (long)picture.Width * picture.Height > MaxImagePixels;

    public static BitmapSource ToImage(ScrollStitcher picture) => ToImage(picture, 0, picture.Height);

    /// <summary>Slices for the preview, which are only created while they are visible.</summary>
    public static IReadOnlyList<Slice> CreateSlices(ScrollStitcher picture) =>
        Enumerable.Range(0, (picture.Height + PreviewRows - 1) / PreviewRows)
            .Select(i => new Slice(picture, i * PreviewRows, Math.Min(PreviewRows, picture.Height - i * PreviewRows)))
            .ToArray();

    public static void WritePdf(ScrollStitcher picture, string path)
    {
        var source = new byte[picture.Width * 4];
        using var file = File.Create(path);
        PdfImageWriter.Write(file, picture.Width, picture.Height, (y, row) =>
        {
            picture.CopyRows(y, 1, source);
            for (int from = 0, to = 0; to < row.Length; from += 4, to += 3)
            {
                row[to] = source[from];
                row[to + 1] = source[from + 1];
                row[to + 2] = source[from + 2];
            }
        });
    }

    private static BitmapSource ToImage(ScrollStitcher picture, int firstRow, int rows)
    {
        const int block = 1000;
        int stride = picture.Width * 4;
        var image = new WriteableBitmap(picture.Width, rows, 96, 96, PixelFormats.Bgr32, null);
        var pixels = new byte[Math.Min(rows, block) * stride];
        for (int y = 0; y < rows; y += block)
        {
            int count = Math.Min(block, rows - y);
            picture.CopyRows(firstRow + y, count, pixels);
            image.WritePixels(new Int32Rect(0, y, picture.Width, count), pixels, stride, 0);
        }
        image.Freeze();
        return image;
    }

    internal sealed class Slice(ScrollStitcher picture, int firstRow, int rows)
    {
        /// <summary>Created for each request, so that slices scrolled out of view do not keep memory.</summary>
        public BitmapSource Image => ToImage(picture, firstRow, rows);
    }
}
