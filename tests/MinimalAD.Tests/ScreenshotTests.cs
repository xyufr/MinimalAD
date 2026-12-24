using MinimalAD.Core.Screenshot;
using Xunit;

namespace MinimalAD.Tests;

public sealed class ScreenshotTests
{
    // A secondary monitor to the left of the primary gives negative coordinates.
    private static readonly PixelRect Desktop = new(-1920, 0, 3840, 1080);

    [Fact]
    public void FromPoints_NormalizesDragDirection_AndClampsToDesktop()
    {
        Assert.Equal(new PixelRect(10, 20, 90, 180), SelectionGeometry.FromPoints(100, 200, 10, 20, Desktop));
        Assert.Equal(new PixelRect(-1920, 0, 1930, 1080), SelectionGeometry.FromPoints(-5000, -5, 10, 5000, Desktop));
    }

    [Fact]
    public void Move_KeepsSize_AndStaysInsideDesktop()
    {
        var start = new PixelRect(100, 100, 400, 300);
        Assert.Equal(new PixelRect(90, 130, 400, 300), SelectionGeometry.Move(start, -10, 30, Desktop));
        Assert.Equal(new PixelRect(1520, 780, 400, 300), SelectionGeometry.Move(start, 9999, 9999, Desktop));
        Assert.Equal(new PixelRect(-1920, 0, 400, 300), SelectionGeometry.Move(start, -9999, -9999, Desktop));
    }

    [Fact]
    public void Resize_ChangesOnlyDraggedEdges_AndFlipsPastOppositeEdge()
    {
        var start = new PixelRect(100, 100, 200, 200);
        Assert.Equal(new PixelRect(100, 100, 250, 200),
            SelectionGeometry.Resize(start, SelectionEdge.Right, 50, 999, Desktop));
        Assert.Equal(new PixelRect(80, 90, 220, 210),
            SelectionGeometry.Resize(start, SelectionEdge.Left | SelectionEdge.Top, -20, -10, Desktop));
        Assert.Equal(new PixelRect(300, 100, 50, 200),
            SelectionGeometry.Resize(start, SelectionEdge.Left, 250, 0, Desktop));
    }

    [Fact]
    public void PlaceToolbar_PrefersBelow_ThenAbove_ThenInside()
    {
        var monitor = new PixelRect(0, 0, 1920, 1080);
        Assert.Equal((500d, 608d), SelectionGeometry.PlaceToolbar(new PixelRect(400, 200, 600, 400), 500, 40, 8, monitor));
        Assert.Equal((500d, 652d), SelectionGeometry.PlaceToolbar(new PixelRect(400, 700, 600, 380), 500, 40, 8, monitor));
        Assert.Equal((1420d, 1032d), SelectionGeometry.PlaceToolbar(monitor, 500, 40, 8, monitor));
        // A narrow selection at the left edge must not push the toolbar off screen.
        Assert.Equal((0d, 108d), SelectionGeometry.PlaceToolbar(new PixelRect(0, 0, 50, 100), 500, 40, 8, monitor));
    }

    [Fact]
    public void UndoHistory_UndoRedo_AndNewItemDropsRedoBranch()
    {
        var history = new UndoHistory<string>();
        Assert.False(history.Undo());
        Assert.False(history.Redo());

        history.Add("a");
        history.Add("b");
        Assert.True(history.Undo());
        Assert.Equal(new[] { "a" }, history.Items);
        Assert.True(history.Redo());
        Assert.Equal(new[] { "a", "b" }, history.Items);

        history.Undo();
        history.Add("c");
        Assert.False(history.CanRedo);
        Assert.Equal(new[] { "a", "c" }, history.Items);
    }

    [Theory]
    [InlineData("使 用 C# 开 发 ， 共 3 项", "使用 C# 开发，共 3 项")]
    [InlineData("错 误 代 码 ： 0x80 （ 拒 绝 ）", "错误代码：0x80（拒绝）")]
    [InlineData("ひ ら が な", "ひらがな")]
    [InlineData("Hello big world", "Hello big world")]
    [InlineData("안녕 하세요", "안녕 하세요")]
    [InlineData("", "")]
    public void OcrText_CleanLine_RemovesOnlySpacesBetweenCjkCharacters(string line, string expected) =>
        Assert.Equal(expected, OcrText.CleanLine(line));

    [Fact]
    public void OcrText_ChooseLanguage_PrefersSaved_ThenChinese()
    {
        string[] installed = { "en-US", "fr-FR", "zh-Hans-CN" };
        Assert.Equal("fr-FR", OcrText.ChooseLanguage(installed, "fr-fr"));
        Assert.Equal("zh-Hans-CN", OcrText.ChooseLanguage(installed, null));
        Assert.Equal("zh-Hans-CN", OcrText.ChooseLanguage(installed, "de-DE"));
        Assert.Equal("en-US", OcrText.ChooseLanguage(new[] { "en-US" }, null));
        Assert.Null(OcrText.ChooseLanguage(Array.Empty<string>(), "en-US"));
    }

    private const int PageWidth = 200;

    /// <summary>A long page with text-like marks that differ on every line, white between the lines.</summary>
    private static int[] CreatePage(int height)
    {
        var random = new Random(7);
        var page = new int[PageWidth * height];
        Array.Fill(page, 0xFFFFFF);
        for (int line = 5; line + 10 < height; line += 20)
        {
            for (int x = 5; x < 150; x += 6)
            {
                int top = random.Next(5);
                for (int y = top; y < 10; y++)
                {
                    page[(line + y) * PageWidth + x] = page[(line + y) * PageWidth + x + 1] = 0x202020;
                }
            }
        }
        return page;
    }

    /// <summary>What a window shows: fixed header and footer, the page in between and a moving scroll bar.</summary>
    private static byte[] TakeFrame(int[] page, int scroll, int height, int header, int footer)
    {
        var frame = new int[PageWidth * height];
        Array.Copy(page, scroll * PageWidth, frame, 0, frame.Length);
        for (int y = 0; y < height; y++)
        {
            if (y < header || y >= height - footer)
            {
                // Stripes, so that the fixed parts have edges as well.
                Array.Fill(frame, y % 4 < 2 ? 0x1A56DB : 0xFFFFFF, y * PageWidth, PageWidth);
            }
            int thumb = scroll * height / (page.Length / PageWidth);
            for (int x = PageWidth - 3; x < PageWidth; x++)
            {
                frame[y * PageWidth + x] = y >= thumb && y < thumb + 40 ? 0x808080 : 0xE0E0E0;
            }
        }
        var bytes = new byte[frame.Length * 4];
        Buffer.BlockCopy(frame, 0, bytes, 0, bytes.Length);
        return bytes;
    }

    private static byte[] ReadAll(ScrollStitcher stitcher)
    {
        var result = new byte[PageWidth * 4 * stitcher.Height];
        stitcher.CopyRows(0, stitcher.Height, result);
        return result;
    }

    [Fact]
    public void ScrollStitcher_ReportsPartial_WhenOnlyAnInnerPartScrolls()
    {
        var page = CreatePage(1500);
        byte[] first = TakeFrame(page, 0, 300, 0, 0), inner = (byte[])first.Clone(), moved = TakeFrame(page, 60, 300, 0, 0);
        int stride = PageWidth * 4;
        Array.Copy(moved, 100 * stride, inner, 100 * stride, 120 * stride);

        var stitcher = new ScrollStitcher(PageWidth, 300, first);
        Assert.Equal(ScrollStep.Partial, stitcher.Add(inner, 0, 0.2));
        Assert.Equal(300, stitcher.Height);
        Assert.InRange(stitcher.LastStillPart, 0.25, 0.8);
        Assert.Equal(ScrollStep.Added, stitcher.Add(moved, 0, 0.2));
        Assert.InRange(stitcher.LastStillPart, 0, 0.05);
        Assert.Equal(360, stitcher.Height);
    }

    [Fact]
    public void ScrollStitcher_KeepsLongPages_AndReadsAnyRows()
    {
        var page = CreatePage(8000);
        var stitcher = new ScrollStitcher(PageWidth, 300, TakeFrame(page, 0, 300, 0, 0));
        for (int scroll = 130; scroll <= 7000; scroll += 130)
        {
            Assert.Equal(ScrollStep.Added, stitcher.Add(TakeFrame(page, scroll, 300, 0, 0), 130));
        }
        var rows = new byte[PageWidth * 4 * 500];
        foreach (int first in new[] { 6500, 0, 3333, 120, stitcher.Height - 500 })
        {
            stitcher.CopyRows(first, 500, rows);
            var pixels = new int[PageWidth * 500];
            Buffer.BlockCopy(rows, 0, pixels, 0, rows.Length);
            for (int y = 0; y < 500; y++)
            {
                Assert.Equal(page.AsSpan((first + y) * PageWidth, PageWidth - 3).ToArray(), pixels.AsSpan(y * PageWidth, PageWidth - 3).ToArray());
            }
        }
    }

    [Theory]
    [InlineData(0, 0)]
    [InlineData(30, 0)]
    [InlineData(30, 24)]
    public void ScrollStitcher_RebuildsPage_AndKeepsFixedPartsOnce(int header, int footer)
    {
        const int view = 300;
        var page = CreatePage(1500);
        var stitcher = new ScrollStitcher(PageWidth, view, TakeFrame(page, 0, view, header, footer));
        int[] positions = { 120, 125, 290, 440, 640, 700, 1200 - 300 };
        foreach (int scroll in positions)
        {
            int previous = stitcher.Height;
            Assert.Equal(ScrollStep.Added, stitcher.Add(TakeFrame(page, scroll, view, header, footer)));
            Assert.Equal(previous + stitcher.LastShift, stitcher.Height);
        }
        Assert.Equal(ScrollStep.Unchanged, stitcher.Add(TakeFrame(page, positions[^1], view, header, footer)));

        Assert.Equal(positions[^1] + view, stitcher.Height);
        var result = new int[PageWidth * stitcher.Height];
        Buffer.BlockCopy(ReadAll(stitcher), 0, result, 0, result.Length * 4);
        for (int y = header; y < stitcher.Height - footer; y++)
        {
            Assert.Equal(page.AsSpan(y * PageWidth, PageWidth - 3).ToArray(), result.AsSpan(y * PageWidth, PageWidth - 3).ToArray());
        }
    }

    [Theory]
    [InlineData(true, 0)]
    [InlineData(false, 0.5)]
    [InlineData(true, 0.4)]
    public void ScrollStitcher_AcceptsFadedEdges_AndFractionalShift(bool fade, double fraction)
    {
        const int view = 400, fadeRows = 50;
        var page = CreatePage(1200);
        byte[] Take(int scroll, double part)
        {
            byte[] frame = TakeFrame(page, scroll, view, 0, 0), below = TakeFrame(page, scroll + 1, view, 0, 0);
            for (int i = 0; i < frame.Length; i++)
            {
                double value = frame[i] * (1 - part) + below[i] * part;
                int edge = Math.Min(i / (PageWidth * 4), view - 1 - i / (PageWidth * 4));
                double visible = fade && edge < fadeRows ? edge / (double)fadeRows : 1;
                frame[i] = (byte)(value * visible + 255 * (1 - visible));
            }
            return frame;
        }

        var stitcher = new ScrollStitcher(PageWidth, view, Take(0, 0));
        Assert.Equal(ScrollStep.Added, stitcher.Add(Take(200, 0)));
        Assert.Equal(200, stitcher.LastShift);
        Assert.Equal(ScrollStep.Added, stitcher.Add(Take(330, fraction)));
        Assert.InRange(stitcher.LastShift, 130, 131);

        // The joins are not faded.
        byte[] result = ReadAll(stitcher);
        byte[] expected = TakeFrame(page, 0, 440, 0, 0);
        for (int y = fadeRows; y < 440; y++)
        {
            Assert.Equal(expected.AsSpan(y * PageWidth * 4, 600).ToArray(), result.AsSpan(y * PageWidth * 4, 600).ToArray());
        }
    }

    [Fact]
    public void ScrollStitcher_RejectsPicturesWithoutOverlap_AndCanContinue()
    {
        var page = CreatePage(3000);
        var stitcher = new ScrollStitcher(PageWidth, 300, TakeFrame(page, 0, 300, 0, 0));
        Assert.Equal(ScrollStep.NoOverlap, stitcher.Add(TakeFrame(page, 1000, 300, 0, 0)));
        Assert.Equal(300, stitcher.Height);
        Assert.Equal(ScrollStep.Added, stitcher.Add(TakeFrame(page, 150, 300, 0, 0)));
        Assert.Equal(450, stitcher.Height);
    }

    [Fact]
    public void ScrollStitcher_Explains_ScrollingUpAndTooFar()
    {
        var page = CreatePage(3000);
        var stitcher = new ScrollStitcher(PageWidth, 300, TakeFrame(page, 900, 300, 30, 0));
        Assert.Equal(ScrollStep.Added, stitcher.Add(TakeFrame(page, 1000, 300, 30, 0)));
        foreach (var (scroll, expected) in new[] { (900, ScrollMismatch.ScrolledUp), (100, ScrollMismatch.Unknown), (2000, ScrollMismatch.Unknown) })
        {
            byte[] frame = TakeFrame(page, scroll, 300, 30, 0);
            Assert.Equal(ScrollStep.NoOverlap, stitcher.Add(frame, 0, 0.5));
            Assert.Equal(expected, stitcher.Explain(frame, 0.5));
        }
        Assert.Equal(ScrollStep.Added, stitcher.Add(TakeFrame(page, 1120, 300, 30, 0), 0, 0.5));
        Assert.Equal(520, stitcher.Height);
    }

    [Fact]
    public void ScrollStitcher_ContinuesAfterChangedContent_WithoutKeepingIt()
    {
        var page = CreatePage(3000);
        // A menu that covers a part of the page, and stays while the page scrolls.
        byte[] WithMenu(int scroll)
        {
            byte[] frame = TakeFrame(page, scroll, 300, 0, 0);
            for (int y = 20; y < 130; y++)
            {
                frame.AsSpan((y * PageWidth + 10) * 4, 85 * 4).Fill((byte)(y % 8 < 4 ? 0x40 : 0xC0));
            }
            return frame;
        }

        var stitcher = new ScrollStitcher(PageWidth, 300, TakeFrame(page, 0, 300, 0, 0));
        Assert.Equal(ScrollStep.NoOverlap, stitcher.Add(WithMenu(0), 0, 0.5));
        Assert.Equal(ScrollMismatch.ContentChanged, stitcher.Explain(WithMenu(0), 0.5));
        Assert.Equal(300, stitcher.Height);
        Assert.Equal(TakeFrame(page, 0, 300, 0, 0), ReadAll(stitcher));

        Assert.Equal(ScrollStep.Added, stitcher.Add(TakeFrame(page, 100, 300, 0, 0), 0, 0.5));
        Assert.Equal(400, stitcher.Height);
    }

    [Fact]
    public void ScrollStitcher_ContinuesFromChangedContent_WhenTheOldOneIsGone()
    {
        int[] page = CreatePage(3000), other = CreatePage(3000);
        // An image loaded in the lower part: only the new content fits the next pictures.
        for (int y = 240; y < 3000; y++)
        {
            Array.Copy(CreateNoiseRow(y), 0, other, y * PageWidth, PageWidth);
        }
        var stitcher = new ScrollStitcher(PageWidth, 300, TakeFrame(page, 0, 300, 0, 0));
        byte[] changed = TakeFrame(other, 0, 300, 0, 0);
        Assert.Equal(ScrollStep.NoOverlap, stitcher.Add(changed));
        Assert.Equal(ScrollStep.NoOverlap, stitcher.Add(TakeFrame(other, 150, 300, 0, 0)));
        Assert.Equal(ScrollMismatch.ContentChanged, stitcher.Explain(changed, 0.3));
        Assert.Equal(ScrollStep.Added, stitcher.Add(TakeFrame(other, 150, 300, 0, 0)));
        Assert.Equal(150, stitcher.LastShift);
        Assert.Equal(450, stitcher.Height);
    }

    /// <summary>A banner that covers the lower part, animates and leaves a strip of the page free at the side.</summary>
    [Fact]
    public void ScrollStitcher_JoinsBehindAnimatedBanner_WithoutRepeatingIt()
    {
        const int view = 400, banner = 130, step = 150;
        var page = CreatePage(3000);
        byte[] Take(int scroll)
        {
            byte[] frame = TakeFrame(page, scroll, view, 30, 0);
            for (int y = view - banner; y < view; y++)
            {
                var fixedPart = new Random(y);
                var animated = new Random(y + scroll * 1000);
                for (int x = 20; x < PageWidth - 3; x++)
                {
                    BitConverter.TryWriteBytes(frame.AsSpan((y * PageWidth + x) * 4), (x < 80 ? animated : fixedPart).Next(0x1000000));
                }
            }
            return frame;
        }

        var stitcher = new ScrollStitcher(PageWidth, view, Take(0));
        for (int scroll = step; scroll <= 1500; scroll += step)
        {
            Assert.Equal(ScrollStep.Added, stitcher.Add(Take(scroll), step));
            Assert.Equal(step, stitcher.LastShift);
        }
        Assert.Equal(1500 + view, stitcher.Height);
        Assert.Equal(ScrollStep.Added, stitcher.Add(Take(1570), 70));
        // A step shorter than the header must not bring the header back.
        Assert.Equal(ScrollStep.Added, stitcher.Add(Take(1577), 7));
        Assert.Equal(1577 + view, stitcher.Height);
        byte[] result = ReadAll(stitcher), expected = TakeFrame(page, 0, 1577 + view, 0, 0);
        for (int y = 30; y < stitcher.Height - banner; y++)
        {
            Assert.Equal(expected.AsSpan(y * PageWidth * 4, 600).ToArray(), result.AsSpan(y * PageWidth * 4, 600).ToArray());
        }
    }

    /// <summary>The larger part of what both pictures show moved by itself while the page scrolled.</summary>
    [Fact]
    public void ScrollStitcher_FollowsTheWheel_WhenPartsOfThePageMove()
    {
        const int view = 400, step = 160, moved = 40;
        int[] page = CreatePage(2000), later = (int[])page.Clone();
        Array.Copy(page, 200 * PageWidth, later, (200 + moved) * PageWidth, 80 * PageWidth);
        Array.Fill(later, 0xFFFFFF, 200 * PageWidth, moved * PageWidth);
        var stitcher = new ScrollStitcher(PageWidth, view, TakeFrame(page, 0, view, 0, 0));
        // Nothing fits the distance and the rest is uncertain: better a second look than a wrong join.
        Assert.Equal(ScrollStep.NoOverlap, stitcher.Add(TakeFrame(later, step, view, 0, 0), 240));
        Assert.Equal(ScrollStep.Added, stitcher.Add(TakeFrame(later, step, view, 0, 0), step));
        Assert.Equal(step, stitcher.LastShift);
        Assert.Equal(view + step, stitcher.Height);
    }

    private static int[] CreateNoiseRow(int y)
    {
        var random = new Random(y);
        return Enumerable.Range(0, PageWidth).Select(_ => random.Next(0x1000000)).ToArray();
    }

    /// <summary>The lines of a table are at the same places after a scroll; that must not look like changed content.</summary>
    [Fact]
    public void ScrollStitcher_DoesNotTakeAScrolledTable_ForChangedContent()
    {
        var page = CreatePage(6000);
        for (int y = 0; y < 6000; y += 20)
        {
            Array.Fill(page, 0x404040, y * PageWidth, PageWidth);
        }
        var stitcher = new ScrollStitcher(PageWidth, 300, TakeFrame(page, 0, 300, 0, 0));
        byte[] frame = TakeFrame(page, 4000, 300, 0, 0);
        Assert.NotEqual(ScrollMismatch.ContentChanged, stitcher.Explain(frame, 0.5));
    }

    [Theory]
    [InlineData(380)]
    [InlineData(300)]
    [InlineData(90)]
    public void ScrollStitcher_Resize_MovesLowerEnd_AndCanContinue(int height)
    {
        var page = CreatePage(1500);
        var stitcher = new ScrollStitcher(PageWidth, 300, TakeFrame(page, 0, 300, 0, 0));
        stitcher.Add(TakeFrame(page, 150, 300, 0, 0));
        stitcher.Resize(TakeFrame(page, 150, height, 0, 0), height);
        Assert.Equal(150 + height, stitcher.Height);
        Assert.Equal(ScrollStep.Added, stitcher.Add(TakeFrame(page, 190, height, 0, 0)));
        Assert.Equal(190 + height, stitcher.Height);

        var result = new int[PageWidth * stitcher.Height];
        Buffer.BlockCopy(ReadAll(stitcher), 0, result, 0, result.Length * 4);
        for (int y = 0; y < stitcher.Height; y++)
        {
            Assert.Equal(page.AsSpan(y * PageWidth, PageWidth - 3).ToArray(), result.AsSpan(y * PageWidth, PageWidth - 3).ToArray());
        }
    }

    [Fact]
    public void ScrollStitcher_UsesExpectedShift_ForRepeatingContent()
    {
        var page = CreatePage(1000);
        for (int y = 20; y < 1000; y++)
        {
            Array.Copy(page, y % 20 * PageWidth, page, y * PageWidth, PageWidth);
        }
        var stitcher = new ScrollStitcher(PageWidth, 300, TakeFrame(page, 0, 300, 0, 0));
        // A multiple of 20 would look unchanged.
        Assert.Equal(ScrollStep.Added, stitcher.Add(TakeFrame(page, 110, 300, 0, 0), expectedShift: 108));
        Assert.Equal(110, stitcher.LastShift);
    }

    [Fact]
    public void Pdf_SplitRows_PrefersPlainestRow_AndCoversEverything()
    {
        Assert.Equal(new[] { (0, 100) }, PdfImageWriter.SplitRows(100, 100, _ => 5));
        Assert.Equal(new[] { (0, 100), (100, 100), (200, 50) }, PdfImageWriter.SplitRows(250, 100, _ => 5));
        Assert.Equal(new[] { (0, 91), (91, 100), (191, 9) }, PdfImageWriter.SplitRows(200, 100, y => y is 10 or 90 ? 2 : 9));
    }

    [Fact]
    public void Pdf_ContainsEveryPixel_AndValidOffsets()
    {
        const int width = 50, height = 3000;
        var pixels = new byte[width * height * 3];
        new Random(3).NextBytes(pixels);
        using var stream = new MemoryStream();
        PdfImageWriter.Write(stream, width, height, (y, row) => Array.Copy(pixels, y * width * 3, row, 0, row.Length));
        byte[] pdf = stream.ToArray();
        string text = System.Text.Encoding.Latin1.GetString(pdf);

        var offsets = System.Text.RegularExpressions.Regex.Matches(text, @"(\d{10}) 00000 n ");
        int pages = System.Text.RegularExpressions.Regex.Matches(text, "/Type/Page/").Count;
        Assert.InRange(pages, 3, 4);
        Assert.Equal(2 + 3 * pages, offsets.Count);
        for (int i = 0; i < offsets.Count; i++)
        {
            Assert.StartsWith($"{i + 1} 0 obj\n", text[int.Parse(offsets[i].Groups[1].Value)..][..12]);
        }

        int next = 0;
        foreach (System.Text.RegularExpressions.Match image in System.Text.RegularExpressions.Regex.Matches(
                     text, @"/Height (\d+).*?/Length (\d+)>>\nstream\n"))
        {
            int rows = int.Parse(image.Groups[1].Value);
            using var zlib = new System.IO.Compression.ZLibStream(
                new MemoryStream(pdf, image.Index + image.Length, int.Parse(image.Groups[2].Value)),
                System.IO.Compression.CompressionMode.Decompress);
            var above = new byte[width * 3];
            var line = new byte[width * 3 + 1];
            for (int y = 0; y < rows; y++, next++)
            {
                zlib.ReadExactly(line);
                Assert.Equal(2, line[0]);
                for (int x = 0; x < above.Length; x++)
                {
                    above[x] += line[x + 1];
                    Assert.Equal(pixels[next * width * 3 + x - x % 3 + 2 - x % 3], above[x]);
                }
            }
            Assert.Equal(-1, zlib.ReadByte());
        }
        Assert.Equal(height, next);
    }

    [Fact]
    public void ToolChoices_SurviveSavingAndKeepOnlyWhatWasChosen()
    {
        var choices = new ToolChoices { LineKind = 1, MosaicKind = 6 };
        choices.Sizes["Pencil"] = 0;
        choices.Colors["Text"] = "#1A82FF";

        var loaded = ToolChoices.Parse(choices.ToText());

        Assert.Equal(0, Assert.Single(loaded.Sizes, p => p.Key == "Pencil").Value);
        Assert.Equal("#1A82FF", Assert.Single(loaded.Colors, p => p.Key == "Text").Value);
        Assert.Equal(1, loaded.LineKind);
        Assert.Equal(6, loaded.MosaicKind);
        Assert.Null(loaded.ShapeKind);
        Assert.Null(loaded.MosaicStrength);
    }

    [Theory]
    [InlineData(null)]
    [InlineData("")]
    [InlineData("null")]
    [InlineData("{ not json")]
    [InlineData("""{"Sizes":{"Pencil":"big"}}""")]
    [InlineData("""{"Sizes":null,"Colors":null}""")]
    [InlineData("""{"Sizes":{"Pencil":3,"Line":-1},"Colors":{"Text":"red","Line":null,"Shape":"#12345G"},"ShapeKind":2,"LineKind":3,"MosaicKind":7,"MosaicStrength":-1}""")]
    public void ToolChoices_IgnoreDamagedValues(string? text)
    {
        var loaded = ToolChoices.Parse(text);

        Assert.Empty(loaded.Sizes);
        Assert.Empty(loaded.Colors);
        Assert.Null(loaded.ShapeKind);
        Assert.Null(loaded.LineKind);
        Assert.Null(loaded.MosaicKind);
        Assert.Null(loaded.MosaicStrength);
    }
}
