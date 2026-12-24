using MinimalAD.Core.Recording;
using MinimalAD.Core.Screenshot;
using Xunit;

namespace MinimalAD.Tests;

public sealed class RecordingTests
{
    [Theory]
    [InlineData(1920, 1080, 1920, 1080)]
    [InlineData(3840, 2160, 3840, 2160)]
    [InlineData(801, 603, 800, 602)] // H.264 needs even numbers
    [InlineData(64, 65, 64, 64)]
    public void ForArea_KeepsSizeWithoutScaling(int width, int height, int videoWidth, int videoHeight)
    {
        var format = VideoFormat.ForArea(width, height);
        Assert.Equal((videoWidth, videoHeight), (format.Width, format.Height));
    }

    [Theory]
    [InlineData(7680, 2160)]
    [InlineData(5120, 2880)]
    [InlineData(2160, 7680)]
    public void ForArea_ScalesLargeAreasDown_AndKeepsTheirShape(int width, int height)
    {
        var format = VideoFormat.ForArea(width, height);
        Assert.True(Math.Max(format.Width, format.Height) <= 4096);
        Assert.True(format.Width * format.Height <= 4096 * 2304);
        Assert.Equal(0, format.Width % 2 + format.Height % 2);
        Assert.Equal((double)width / height, (double)format.Width / format.Height, 0.01);
    }

    [Fact]
    public void ForArea_RejectsAreasTheEncoderCannotUse() =>
        Assert.Throws<ArgumentOutOfRangeException>(() => VideoFormat.ForArea(63, 500));

    [Theory]
    [InlineData(SelectionEdge.Left | SelectionEdge.Top, -30, 20, 70, 220, 330, 180)]
    [InlineData(SelectionEdge.Right, 50, 999, 100, 200, 350, 200)]
    [InlineData(SelectionEdge.Left | SelectionEdge.Top, -900, -900, -500, 0, 900, 400)] // stops at the screen
    [InlineData(SelectionEdge.Right | SelectionEdge.Bottom, 9000, 9000, 100, 200, 1900, 800)]
    [InlineData(SelectionEdge.Left | SelectionEdge.Top, 900, 900, 336, 336, 64, 64)] // stops at the smallest video
    [InlineData(SelectionEdge.Right | SelectionEdge.Bottom, -900, -900, 100, 200, 64, 64)]
    public void Resize_StaysOnTheScreen_AndLargeEnoughForTheEncoder(SelectionEdge edges, int dx, int dy, int x, int y, int width, int height)
    {
        // A second monitor to the left gives negative coordinates.
        var area = RecordingArea.Resize(new PixelRect(100, 200, 300, 200), edges, dx, dy, new PixelRect(-500, 0, 2500, 1000));
        Assert.Equal(new PixelRect(x, y, width, height), area);
    }

    [Fact]
    public void AudioTimeline_JoinsPacketsWithSmallTimingErrors()
    {
        var timeline = new AudioTimeline();
        Assert.Equal((0, 0), timeline.Add(0, 480));
        Assert.Equal((0, 0), timeline.Add(500, 480));
        Assert.Equal((0, 0), timeline.Add(940, 480));
        Assert.Equal(1440, timeline.Position);
    }

    [Fact]
    public void AudioTimeline_FillsGaps_AndDropsWhatIsTooLate()
    {
        var timeline = new AudioTimeline();
        Assert.Equal((48000, 0), timeline.Add(48000, 480));
        // Starts 4800 frames before the end of what is there.
        Assert.Equal((0, 4800), timeline.Add(48480 - 4800, 9600));
        Assert.Equal(48480 + 4800, timeline.Position);
        Assert.Equal((0, 480), timeline.Add(-48000, 480));
        Assert.Equal(48480 + 4800, timeline.Position);
    }

    [Fact]
    public void AudioTimeline_KeepsUpDuringSilence_ButLeavesRoomForLateSound()
    {
        var timeline = new AudioTimeline();
        Assert.Equal(0, timeline.FillGap(9600));
        Assert.Equal(38400, timeline.FillGap(48000));
        Assert.Equal((0, 0), timeline.Add(38400, 480));
        Assert.Equal(48000 - 38880, timeline.FillTo(48000));
        Assert.Equal(0, timeline.FillTo(100));
    }

    [Fact]
    public void PointerEffects_DrawHalo_AndRingThatDisappears()
    {
        var effects = new PointerEffects(1);
        var pixels = new uint[200 * 200];
        effects.Click(100, 100, right: false, TimeSpan.Zero);
        effects.Draw(pixels, 200, 200, null, null, TimeSpan.Zero);
        Assert.Equal(0u, pixels[100 * 200 + 100]);
        Assert.Equal(PointerEffects.LeftColor, pixels[100 * 200 + 110]);

        Array.Clear(pixels);
        effects.Draw(pixels, 200, 200, null, null, PointerEffects.RingTime);
        Assert.All(pixels, p => Assert.Equal(0u, p));

        effects.Draw(pixels, 200, 200, (100, 100), null, PointerEffects.RingTime);
        Assert.NotEqual(0u, pixels[100 * 200 + 100]);
        Assert.Equal(0u, pixels[100 * 200 + 130]);
    }

    [Theory]
    [InlineData(0, 0, MouseEffect.Colors)]
    [InlineData(199, 99, MouseEffect.Colors)]
    [InlineData(-20, 50, MouseEffect.Colors)]
    [InlineData(-5000, 9000, MouseEffect.Colors)]
    [InlineData(0, 0, MouseEffect.Lens)]
    [InlineData(199, 99, MouseEffect.Lens)]
    [InlineData(-20, 50, MouseEffect.Lens)]
    [InlineData(-5000, 9000, MouseEffect.Lens)]
    public void PointerEffects_AreCutOffAtTheEdge(int x, int y, MouseEffect effect)
    {
        var effects = new PointerEffects(2) { Effect = effect };
        effects.Click(x, y, right: true, TimeSpan.Zero);
        for (int time = 0; time < 2000; time += 100)
        {
            effects.Draw(new uint[200 * 100], 200, 100, (x, y), PointerEffects.RightColor, TimeSpan.FromMilliseconds(time));
        }
    }

    [Theory]
    [InlineData(MouseEffect.Colors, true, false)]
    [InlineData(MouseEffect.Lens, false, true)]
    [InlineData(MouseEffect.None, false, false)]
    public void PointerEffects_ShowEitherColorsOrTheLens(MouseEffect effect, bool colors, bool lens)
    {
        const int size = 600;
        var pixels = new uint[size * size];
        for (int i = 0; i < pixels.Length; i++)
        {
            pixels[i] = i % size == 340 ? 0u : 0x808080u;
        }
        var effects = new PointerEffects(1) { Effect = effect };
        effects.Click(300, 300, right: false, TimeSpan.Zero);
        effects.Draw(pixels, size, size, (300, 300), PointerEffects.LeftColor, TimeSpan.FromMilliseconds(300));
        Assert.Equal(colors, pixels.Any(p => (p & 0xFF) != (p >> 16 & 0xFF)));
        // The line has moved away from the pointer.
        Assert.Equal(lens, pixels[250 * size + 340] != 0);
    }

    [Fact]
    public void PointerEffects_EnlargeTheClickedPlace_ForAMoment()
    {
        const int size = 600, click = 300;
        var effects = new PointerEffects(1) { Effect = MouseEffect.Lens };
        effects.Click(click, click, right: false, TimeSpan.Zero);

        // A line 50 pixels beside the click moves to 50 x 1.8.
        Assert.Equal(50, LineDistance(TimeSpan.Zero, click));
        int growing = LineDistance(PointerEffects.LensGrowTime / 2, click);
        Assert.InRange(growing, 60, 80);
        Assert.InRange(LineDistance(TimeSpan.FromMilliseconds(700), click), 89, 91);
        Assert.InRange(LineDistance(PointerEffects.LensTime, click), 50, 50 + 90);
        Assert.Equal(50, LineDistance(PointerEffects.LensTime + PointerEffects.LensGrowTime * 2, click));

        // Leaving the clicked place closes the lens early.
        var again = TimeSpan.FromSeconds(5);
        effects.Click(click, click, right: false, again);
        LineDistance(again, click);
        LineDistance(again + PointerEffects.LensGrowTime, click);
        LineDistance(again + PointerEffects.LensGrowTime, click - 100);
        Assert.Equal(50, LineDistance(again + PointerEffects.LensGrowTime * 2, click - 100));

        int LineDistance(TimeSpan now, int pointerX)
        {
            var pixels = new uint[size * size];
            for (int y = 0; y < size; y++)
            {
                pixels[y * size + click + 50] = 0x00FF00;
            }
            effects.Draw(pixels, size, size, (pointerX, click), null, now);
            // Beyond the rings; the brightest green that is not the white rim.
            return Enumerable.Range(45, 65).MaxBy(d => (int)(pixels[click * size + click + d] >> 8 & 0xFF) - (int)(pixels[click * size + click + d] & 0xFF));
        }
    }

    [Fact]
    public void ForArea_LimitsTheBitRate()
    {
        Assert.Equal(1_000_000, VideoFormat.ForArea(64, 64).BitRate);
        Assert.InRange(VideoFormat.ForArea(1920, 1080).BitRate, 5_000_000, 8_000_000);
        Assert.InRange(VideoFormat.ForArea(4096, 2304).BitRate, 20_000_000, 30_000_000);
    }
}
