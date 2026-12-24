namespace MinimalAD.Core.Recording;

/// <summary>
/// Keeps the sound of a recording in step with the picture. Windows delivers nothing while no program plays sound, so
/// the gaps have to be filled with silence. Positions are counted in audio frames (one sample for every channel).
/// </summary>
public sealed class AudioTimeline
{
    public const int SampleRate = 48000;
    public const int Channels = 2;
    public const int BytesPerFrame = Channels * sizeof(short);

    /// <summary>Smaller differences are inaccurate timestamps; correcting them would be audible as clicks.</summary>
    private const long Tolerance = SampleRate * 40 / 1000;

    /// <summary>Sound arrives a little late. Silence is only certain after this time.</summary>
    private const long MaxDelay = SampleRate / 5;

    /// <summary>End of what has been written.</summary>
    public long Position { get; private set; }

    public static long ToFrames(TimeSpan time) => time.Ticks * SampleRate / TimeSpan.TicksPerSecond;

    public static long ToTicks(long frames) => frames * TimeSpan.TicksPerSecond / SampleRate;

    /// <summary>
    /// Places a packet that was played at <paramref name="start"/>: first write <c>Silence</c> frames, then the packet
    /// without its first <c>Skip</c> frames.
    /// </summary>
    public (int Silence, int Skip) Add(long start, int frames)
    {
        long difference = start - Position;
        int silence = difference > Tolerance ? (int)difference : 0;
        int skip = difference < -Tolerance ? (int)Math.Min(-difference, frames) : 0;
        Position += silence + frames - skip;
        return (silence, skip);
    }

    /// <summary>Silence to write when no sound has arrived until <paramref name="now"/>.</summary>
    public int FillGap(long now) => FillTo(now - Position > MaxDelay + Tolerance ? now - MaxDelay : Position);

    /// <summary>Silence to write so that the sound ends together with the picture.</summary>
    public int FillTo(long end)
    {
        int silence = (int)Math.Max(0, end - Position);
        Position += silence;
        return silence;
    }
}
