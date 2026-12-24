using System.ComponentModel;
using System.IO;
using System.Runtime.InteropServices;
using System.Windows;
using Microsoft.VisualBasic.FileIO;
using MinimalAD.Core.Screenshot;
using MinimalAD.UI.Localization;
using MinimalAD.UI.Screenshot;
using MinimalAD.UI.Services;

namespace MinimalAD.UI.Recording;

/// <summary>Runs one screen recording at a time, from choosing the area to the finished file.</summary>
internal sealed class RecordingManager(Action<string> notify, Action hotkeyPressed) : IDisposable
{
    private RecordingAreaWindow? _areaWindow;
    private ScreenRecorder? _recorder;
    private bool _busy;
    private bool _disposed;

    /// <summary>True from the start of a recording until the user stops it.</summary>
    public event Action<bool>? RecordingChanged;

    public GlobalHotkey Hotkey { get; } = new("RecordingHotkey", ScreenshotHotkey.RecordingDefault, hotkeyPressed);

    /// <summary>
    /// Starts the recording whose area is chosen, or stops the running one. False if there is neither.
    /// </summary>
    public bool StartOrStop()
    {
        if (_recorder is not { } recorder)
        {
            return false;
        }
        if (recorder.IsStarted)
        {
            recorder.Stop();
        }
        else
        {
            recorder.Start();
        }
        return true;
    }

    /// <summary>
    /// Lets the user choose an area and records it once the user starts it. Returns the path of the video, or null if there is none,
    /// for example because the user canceled.
    /// <paramref name="delay"/> gives a closing menu or window time to disappear.
    /// </summary>
    public async Task<string?> RecordAsync(TimeSpan delay)
    {
        if (_busy)
        {
            _areaWindow?.Activate();
            return null;
        }
        _busy = true;
        RecordingBar? bar = null;
        try
        {
            await Task.Delay(delay);
            if (await ChooseAreaAsync() is not { } choice || _disposed)
            {
                return null;
            }
            // Lets the overlay disappear and the programs below repaint.
            await Task.Delay(200);
            if (_disposed)
            {
                return null;
            }

            var recorder = _recorder = new ScreenRecorder(choice.Area, choice.Monitor.Scale, NewPath) { MouseEffect = SavedMouseEffect.Load() };
            recorder.Started += () => RecordingChanged?.Invoke(true);
            recorder.Stopping += () => RecordingChanged?.Invoke(false);
            bar = new RecordingBar(choice.Area, choice.Monitor, recorder);
            bar.Open();
            await recorder.Finished;
            if (recorder.Path is not { } path)
            {
                return null;
            }
            if (recorder.IsCanceled)
            {
                // Not deleted for good: Esc is easily pressed by mistake.
                await Task.Run(() => FileSystem.DeleteFile(path, UIOption.OnlyErrorDialogs, RecycleOption.SendToRecycleBin, UICancelOption.DoNothing));
                notify(LocalizationManager.Get("RecordCanceled"));
                return null;
            }
            return path;
        }
        catch (Exception ex) when (ex is Win32Exception or ExternalException or IOException or UnauthorizedAccessException
            or OutOfMemoryException or DllNotFoundException)
        {
            // DllNotFound: the N editions of Windows come without the video encoder.
            notify(ex is DllNotFoundException
                ? LocalizationManager.Get("RecordNoEncoder")
                : LocalizationManager.Format("RecordFailedFmt", ex.Message));
            return null;
        }
        finally
        {
            // Still running when the bar could not be shown; without effect after a normal end.
            _recorder?.Stop();
            _recorder = null;
            bar?.Close();
            _busy = false;
            MemorySaver.CleanUpSoon();
        }
    }

    /// <summary>Ends a running recording and waits until the file is complete, because the app is about to exit.</summary>
    public void Finish()
    {
        if (_recorder is { } recorder)
        {
            recorder.Stop();
            // Does not throw: a failure is reported by RecordAsync.
            Task.WaitAny(new[] { recorder.Finished }, TimeSpan.FromSeconds(15));
        }
    }

    public void Dispose()
    {
        _disposed = true;
        Hotkey.Dispose();
        _areaWindow?.Close();
        Finish();
    }

    private async Task<(PixelRect Area, ScreenshotWin32.MonitorArea Monitor)?> ChooseAreaAsync()
    {
        var closed = new TaskCompletionSource();
        var window = _areaWindow = new RecordingAreaWindow(ScreenCapture.TakeDesktop());
        window.Closed += (_, _) =>
        {
            _areaWindow = null;
            closed.TrySetResult();
        };
        window.Open();
        await closed.Task;
        return window.Area is { } area ? (area, window.Monitor) : null;
    }

    private static string NewPath()
    {
        return Path.Combine(SaveFolder.Recordings.Current, $"MinimalAD_{DateTime.Now:yyyyMMdd_HHmmss}.mp4");
    }
}
