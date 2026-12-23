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
}
