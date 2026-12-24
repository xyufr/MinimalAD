using MinimalAD.Core.Recording;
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
    [InlineData(0, 0)]
    [InlineData(199, 99)]
    [InlineData(-20, 50)]
    [InlineData(-5000, 9000)]
    public void PointerEffects_AreCutOffAtTheEdge(int x, int y)
    {
        var effects = new PointerEffects(2);
        effects.Click(x, y, right: true, TimeSpan.Zero);
        effects.Draw(new uint[200 * 100], 200, 100, (x, y), PointerEffects.RightColor, TimeSpan.FromMilliseconds(100));
    }

    [Fact]
    public void ForArea_LimitsTheBitRate()
    {
        Assert.Equal(1_000_000, VideoFormat.ForArea(64, 64).BitRate);
        Assert.InRange(VideoFormat.ForArea(1920, 1080).BitRate, 5_000_000, 8_000_000);
        Assert.InRange(VideoFormat.ForArea(4096, 2304).BitRate, 20_000_000, 30_000_000);
    }
}
