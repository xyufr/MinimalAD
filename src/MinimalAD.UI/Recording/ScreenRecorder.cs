using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using MinimalAD.Core.Recording;
using MinimalAD.Core.Screenshot;
using MinimalAD.UI.Screenshot;

namespace MinimalAD.UI.Recording;

/// <summary>Records an area of the screen to an MP4 file with the sound of the PC on its own thread.</summary>
internal sealed class ScreenRecorder
{
    private const uint ES_CONTINUOUS = 0x80000000;
    private const uint ES_SYSTEM_REQUIRED = 1;
    private const uint ES_DISPLAY_REQUIRED = 2;

    private PixelRect _area;
    private readonly Func<string> _newPath;
    private double _scale;
    private readonly ManualResetEvent _stop = new(false);
    private readonly TaskCompletionSource _finished = new(TaskCreationOptions.RunContinuationsAsynchronously);
    // Does not run while paused, so a pause leaves no gap in the video.
    private readonly Stopwatch _clock = new();
    private bool _paused;
    private volatile bool _muted;
    private volatile MouseEffect _mouseEffect;
    private volatile IntPtr _ignoredWindow;
    private volatile bool _soundAvailable = true;

    /// <param name="area">Physical screen pixels.</param>
    /// <param name="scale">Scale of the monitor, for the size of the mouse effects.</param>
    /// <param name="newPath">Gives the file to write; called when the recording starts.</param>
    public ScreenRecorder(PixelRect area, double scale, Func<string> newPath)
    {
        _area = area;
        _newPath = newPath;
        _scale = scale;
    }

    public bool IsStarted { get; private set; }

    /// <summary>Changes what will be recorded. Has no effect after the start, because a video cannot change its size.</summary>
    public void SetArea(PixelRect area, double scale)
    {
        if (!IsStarted)
        {
            _area = area;
            _scale = scale;
        }
    }

    /// <summary>The video, once <see cref="Finished"/> has completed; null if the recording was never started.</summary>
    public string? Path { get; private set; }

    /// <summary>Raised once, on the thread that calls <see cref="Start"/>.</summary>
    public event Action? Started;

    /// <summary>Nothing is recorded before. Call this, <see cref="Stop"/> and <see cref="Cancel"/> on the same thread.</summary>
    public void Start()
    {
        if (!IsStarted && !_stop.WaitOne(0))
        {
            IsStarted = true;
            new Thread(Run) { IsBackground = true, Name = "Screen recorder" }.Start();
            Started?.Invoke();
        }
    }

    /// <summary>Completes when the file is ready or nothing will be recorded, or fails with the reason why there is none.</summary>
    public Task Finished => _finished.Task;

    public TimeSpan Elapsed
    {
        get
        {
            lock (_clock)
            {
                return _clock.Elapsed;
            }
        }
    }

    public bool IsPaused
    {
        get
        {
            lock (_clock)
            {
                return _paused;
            }
        }
        set
        {
            lock (_clock)
            {
                _paused = value;
                if (value)
                {
                    _clock.Stop();
                }
                else
                {
                    _clock.Start();
                }
            }
        }
    }

    /// <summary>Leaves the sound out from now on.</summary>
    public bool IsMuted
    {
        get => _muted;
        set => _muted = value;
    }

    /// <summary>Highlights the pointer and clicks in the video, but not on the screen.</summary>
    public MouseEffect MouseEffect
    {
        get => _mouseEffect;
        set => _mouseEffect = value;
    }

    /// <summary>Clicks on this window are not shown, because the window itself is not in the video either.</summary>
    public IntPtr IgnoredWindow
    {
        set => _ignoredWindow = value;
    }

    /// <summary>False when the PC has no output device that can be recorded.</summary>
    public bool IsSoundAvailable => _soundAvailable;

    /// <summary>Raised once, on the thread that calls <see cref="Stop"/>.</summary>
    public event Action? Stopping;

    /// <summary>True when the user does not want the video.</summary>
    public bool IsCanceled { get; private set; }

    /// <summary>Stops too; the file is still completed, so that it can be restored from the recycle bin.</summary>
    public void Cancel()
    {
        if (!_stop.WaitOne(0))
        {
            IsCanceled = true;
            Stop();
        }
    }

    public void Stop()
    {
        if (!_stop.WaitOne(0))
        {
            _stop.Set();
            Stopping?.Invoke();
            if (!IsStarted)
            {
                _finished.SetResult();
            }
        }
    }

    private void Run()
    {
        try
        {
            using var _ = ScreenshotWin32.UsePhysicalPixels();
            // Waiting is otherwise only accurate to 16 ms, which makes the video uneven.
            timeBeginPeriod(1);
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
            try
            {
                Record();
            }
            finally
            {
                SetThreadExecutionState(ES_CONTINUOUS);
                timeEndPeriod(1);
            }
            _finished.SetResult();
        }
        catch (Exception ex)
        {
            _finished.SetException(ex);
        }
    }

    private void Record()
    {
        string path = Path = _newPath();
        var format = VideoFormat.ForArea(_area.Width, _area.Height);
        bool completed = false;
        try
        {
            using var source = new ScreenFrameSource(_area, format);
            using var writer = new Mp4Writer(path, format);
            using var sound = new SystemSound();
            Exception? error = null;
            try
            {
                WriteFrames(source, sound, writer);
            }
            catch (COMException ex)
            {
                // For example a full disk. What was recorded until now may still be usable.
                error = ex;
            }
            try
            {
                writer.Complete();
            }
            catch (COMException) when (error is not null)
            {
                throw error;
            }
            completed = true;
            if (error is not null)
            {
                throw error;
            }
        }
        finally
        {
            if (!completed)
            {
                TryDelete(path);
            }
        }
    }

    private void WriteFrames(ScreenFrameSource source, SystemSound sound, Mp4Writer writer)
    {
        const long interval = TimeSpan.TicksPerSecond / VideoFormat.FrameRate;
        lock (_clock)
        {
            if (!_paused)
            {
                _clock.Start();
            }
        }
        var timeline = new AudioTimeline();
        using var mouse = new MouseButtons();
        var effects = new PointerEffects(_scale);
        // Forgets the click that chose the area.
        mouse.Read(IntPtr.Zero);
        long last = -1;
        do
        {
            WriteSound(sound, timeline, writer);
            var now = Elapsed;
            // Also read while paused, so that those clicks do not show up afterwards.
            var click = mouse.Read(_ignoredWindow);
            effects.Effect = _mouseEffect;
            if (!IsPaused)
            {
                if (click.Left)
                {
                    effects.Click(click.X - _area.X, click.Y - _area.Y, right: false, now);
                }
                if (click.Right)
                {
                    effects.Click(click.X - _area.X, click.Y - _area.Y, right: true, now);
                }
            }
            long time = now.Ticks;
            if (time / interval == last)
            {
                continue;
            }
            // The time in the video is the real one, so a slow PC gets fewer pictures but the right speed.
            last = time / interval;
            source.Capture(effects, mouse.Held, now);
            writer.WritePicture(source.Pixels, last * interval, interval);
        }
        while (!_stop.WaitOne(NextWait(last, interval)));

        WriteSound(sound, timeline, writer);
        WriteSilence(writer, timeline, timeline.FillTo(AudioTimeline.ToFrames(TimeSpan.FromTicks((last + 1) * interval))));
    }

    /// <summary>
    /// Writes what was played since the last call. Also needed during silence: the file is written in the order of
    /// time, so the encoder would wait for the sound.
    /// </summary>
    private void WriteSound(SystemSound sound, AudioTimeline timeline, Mp4Writer writer)
    {
        sound.Read((data, frames, age) =>
        {
            // Read while paused too, but thrown away.
            if (_muted || IsPaused)
            {
                return;
            }
            var (silence, skip) = timeline.Add(AudioTimeline.ToFrames(Elapsed - age), frames);
            int rest = frames - skip;
            WriteSilence(writer, timeline, silence, before: rest);
            if (rest > 0)
            {
                writer.WriteSound(data + skip * AudioTimeline.BytesPerFrame, timeline.Position - rest, rest);
            }
        });
        _soundAvailable = sound.IsAvailable;
        WriteSilence(writer, timeline, timeline.FillGap(AudioTimeline.ToFrames(Elapsed)));
    }

    /// <param name="before">Frames at the end of the timeline that follow the silence.</param>
    private static void WriteSilence(Mp4Writer writer, AudioTimeline timeline, int frames, int before = 0)
    {
        if (frames > 0)
        {
            writer.WriteSound(IntPtr.Zero, timeline.Position - before - frames, frames);
        }
    }

    private int NextWait(long last, long interval) =>
        IsPaused ? 50 : (int)Math.Clamp(((last + 1) * interval - Elapsed.Ticks) / TimeSpan.TicksPerMillisecond + 1, 0, 50);

    private static void TryDelete(string path)
    {
        try
        {
            File.Delete(path);
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
        }
    }

    [DllImport("winmm.dll")]
    private static extern uint timeBeginPeriod(uint period);

    [DllImport("winmm.dll")]
    private static extern uint timeEndPeriod(uint period);

    [DllImport("kernel32.dll")]
    private static extern uint SetThreadExecutionState(uint flags);
}
