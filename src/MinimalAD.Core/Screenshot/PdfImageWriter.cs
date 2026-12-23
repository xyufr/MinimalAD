using System.Globalization;
using System.IO.Compression;
using System.Text;

namespace MinimalAD.Core.Screenshot;

/// <summary>Writes one picture as a lossless PDF with A4 pages. Tall pictures continue on the next page.</summary>
public static class PdfImageWriter
{
    // PDF units are 1/72 inch.
    private const double A4Short = 595.28;
    private const double A4Long = 841.89;
    private const double Margin = 24;
    /// <summary>A 96 DPI screen pixel; small pictures are not enlarged beyond this.</summary>
    private const double MaxScale = 0.75;

    /// <param name="readRow">Fills the buffer with one row of 24-bit BGR pixels. Rows can be requested repeatedly.</param>
    public static void Write(Stream output, int width, int height, Action<int, byte[]> readRow)
    {
        bool landscape = width > height;
        double pageWidth = landscape ? A4Long : A4Short;
        double pageHeight = landscape ? A4Short : A4Long;
        double scale = Math.Min(MaxScale, (pageWidth - 2 * Margin) / width);
        int rowsPerPage = Math.Max(1, (int)((pageHeight - 2 * Margin) / scale));
        if (landscape && height > rowsPerPage)
        {
            // A wide picture stays on one page.
            scale = (pageHeight - 2 * Margin) / height;
            rowsPerPage = height;
        }

        var row = new byte[width * 3];
        var pages = SplitRows(height, rowsPerPage, y =>
        {
            readRow(y, row);
            return CountColorChanges(row);
        });

        var offsets = new List<long>();
        long position = 0;
        Text("%PDF-1.4\n");
        Raw(new byte[] { (byte)'%', 0xE2, 0xE3, 0xCF, 0xD3, (byte)'\n' });

        // Objects: 1 catalog, 2 page list, then page, content and picture for every page.
        Begin();
        Text("<</Type/Catalog/Pages 2 0 R>>\nendobj\n");
        Begin();
        Text($"<</Type/Pages/Count {pages.Count}/Kids[{string.Join(' ', pages.Select((_, i) => $"{3 + i * 3} 0 R"))}]>>\nendobj\n");
        for (int i = 0; i < pages.Count; i++)
        {
            var (start, rows) = pages[i];
            int id = 3 + i * 3;
            double w = width * scale, h = rows * scale;
            Begin();
            Text($"<</Type/Page/Parent 2 0 R/MediaBox[0 0 {Number(pageWidth)} {Number(pageHeight)}]" +
                 $"/Resources<</XObject<</I {id + 2} 0 R>>>>/Contents {id + 1} 0 R>>\nendobj\n");

            string content = $"q {Number(w)} 0 0 {Number(h)} {Number((pageWidth - w) / 2)} {Number(pageHeight - Margin - h)} cm /I Do Q";
            Begin();
            Text($"<</Length {content.Length}>>\nstream\n{content}\nendstream\nendobj\n");

            byte[] data = Compress(start, rows);
            Begin();
            Text($"<</Type/XObject/Subtype/Image/Width {width}/Height {rows}/ColorSpace/DeviceRGB/BitsPerComponent 8" +
                 $"/Filter/FlateDecode/DecodeParms<</Predictor 15/Colors 3/Columns {width}>>/Length {data.Length}>>\nstream\n");
            Raw(data);
            Text("\nendstream\nendobj\n");
        }

        long table = position;
        Text($"xref\n0 {offsets.Count + 1}\n0000000000 65535 f \n");
        foreach (long offset in offsets)
        {
            Text(offset.ToString("D10", CultureInfo.InvariantCulture) + " 00000 n \n");
        }
        Text($"trailer\n<</Size {offsets.Count + 1}/Root 1 0 R>>\nstartxref\n{table}\n%%EOF\n");

        void Begin()
        {
            offsets.Add(position);
            Text($"{offsets.Count} 0 obj\n");
        }

        void Text(string text) => Raw(Encoding.ASCII.GetBytes(text));

        void Raw(byte[] bytes)
        {
            output.Write(bytes);
            position += bytes.Length;
        }

        byte[] Compress(int start, int rows)
        {
            using var buffer = new MemoryStream();
            using (var zlib = new ZLibStream(buffer, CompressionLevel.Optimal))
            {
                var above = new byte[row.Length];
                var line = new byte[row.Length + 1];
                line[0] = 2; // PNG filter "Up": the difference from the row above.
                for (int y = start; y < start + rows; y++)
                {
                    readRow(y, row);
                    for (int x = 0; x < row.Length; x += 3)
                    {
                        (row[x], row[x + 2]) = (row[x + 2], row[x]); // BGR to RGB
                    }
                    for (int x = 0; x < row.Length; x++)
                    {
                        line[x + 1] = (byte)(row[x] - above[x]);
                    }
                    zlib.Write(line);
                    (above, row) = (row, above);
                }
            }
            return buffer.ToArray();
        }
    }

    /// <summary>
    /// Splits the rows into pages. Each page ends at the plainest row in its last quarter, so that lines of text are not
    /// cut in half. Rows are compared because a scroll bar or sidebar can leave no row completely empty.
    /// </summary>
    public static IReadOnlyList<(int Start, int Rows)> SplitRows(int height, int rowsPerPage, Func<int, int> getDetail)
    {
        var pages = new List<(int, int)>();
        int start = 0;
        while (height - start > rowsPerPage)
        {
            int end = start + rowsPerPage;
            int least = int.MaxValue;
            for (int y = end, first = start + rowsPerPage * 3 / 4; y > first && least > 0; y--)
            {
                int detail = getDetail(y - 1);
                if (detail < least)
                {
                    (least, end) = (detail, y);
                }
            }
            pages.Add((start, end - start));
            start = end;
        }
        pages.Add((start, height - start));
        return pages;
    }

    private static int CountColorChanges(byte[] row)
    {
        int count = 0;
        for (int x = 3; x < row.Length; x += 3)
        {
            if (Math.Abs(row[x] - row[x - 3]) + Math.Abs(row[x + 1] - row[x - 2]) + Math.Abs(row[x + 2] - row[x - 1]) > 30)
            {
                count++;
            }
        }
        return count;
    }

    private static string Number(double value) => value.ToString("0.###", CultureInfo.InvariantCulture);
}
