using System.ComponentModel;
using System.Windows;
using System.Windows.Input;
using System.Windows.Interop;
using MinimalAD.Core.Screenshot;
using MinimalAD.UI.Localization;
using MinimalAD.UI.Services;

namespace MinimalAD.UI.Screenshot;

/// <summary>Owns the global hotkey, the capture overlay, scrolling capture, pinned pictures and recognized text.</summary>
internal sealed class ScreenshotManager : IDisposable
{
    private const int HotkeyId = 0x4D41;
    private static readonly IntPtr HWND_MESSAGE = new(-3);

    private readonly HwndSource _hotkeyWindow;
    private readonly Action<string> _onError;
    private readonly List<Window> _results = new();
    private ScreenshotOverlayWindow? _overlay;
    private bool _starting;
    private bool _disposed;
    private bool _scrolling;

    public ScreenshotManager(Action<string> onError)
    {
        _onError = onError;
        _hotkeyWindow = new HwndSource(new HwndSourceParameters("MinimalAD.Screenshot")
        {
            ParentWindow = HWND_MESSAGE,
            WindowStyle = 0
        });
        _hotkeyWindow.AddHook(OnMessage);
        Hotkey = ScreenshotHotkey.Load();
        Register(Hotkey);
    }

    public ScreenshotHotkey Hotkey { get; private set; }

    /// <summary>False when another application already owns the hotkey; the tray menu and button still work.</summary>
    public bool HotkeyRegistered { get; private set; }

    /// <summary>Shows the settings dialog and applies the chosen hotkey immediately.</summary>
    public void ShowSettings(Window owner)
    {
        // Otherwise pressing the current hotkey in the dialog would start a screenshot instead of being recorded.
        Unregister();
        var dialog = new ScreenshotSettingsWindow(Hotkey, hotkey =>
        {
            if (!Register(hotkey))
            {
                return false;
            }
            Hotkey = hotkey;
            hotkey.Save();
            return true;
        })
        { Owner = owner };
        if (dialog.ShowDialog() != true)
        {
            Register(Hotkey);
        }
    }

    private bool Register(ScreenshotHotkey hotkey)
    {
        Unregister();
        // ModifierKeys has the same values as the Win32 MOD_ flags.
        HotkeyRegistered = ScreenshotWin32.RegisterHotKey(_hotkeyWindow.Handle, HotkeyId,
            (uint)hotkey.Modifiers | ScreenshotWin32.MOD_NOREPEAT, (uint)KeyInterop.VirtualKeyFromKey(hotkey.Key));
        return HotkeyRegistered;
    }

    private void Unregister()
    {
        if (HotkeyRegistered)
        {
            ScreenshotWin32.UnregisterHotKey(_hotkeyWindow.Handle, HotkeyId);
            HotkeyRegistered = false;
        }
    }

    /// <summary>
    /// Freezes the screen and shows the overlay; completes when the overlay and a scrolling capture have ended.
    /// <paramref name="delay"/> gives a closing menu or window time to disappear from the picture.
    /// <paramref name="selectActiveWindow"/> starts with the active window selected instead of an empty selection.
    /// </summary>
    public async Task CaptureAsync(TimeSpan delay, bool selectActiveWindow = false)
    {
        if (_starting || _scrolling || _overlay is not null)
        {
            _overlay?.Activate();
            return;
        }

        var closed = new TaskCompletionSource();
        Func<Task>? scroll = null;
        _starting = true;
        try
        {
            if (delay > TimeSpan.Zero)
            {
                await Task.Delay(delay);
            }
            // Read before the overlay opens and becomes the active window itself.
            var activeWindow = selectActiveWindow ? ScreenshotWin32.GetActiveWindowBounds() : null;
            _overlay = new ScreenshotOverlayWindow(ScreenCapture.TakeDesktop());
            _overlay.PinRequested += (image, x, y) => Pin(image, x, y);
            _overlay.TextRequested += ReadText;
            _overlay.ScrollRequested += (area, monitor) => scroll = () => ScrollAsync(area, monitor);
            _overlay.Closed += (_, _) =>
            {
                _overlay = null;
                MemorySaver.CleanUpSoon();
                closed.TrySetResult();
            };
            _overlay.Open(activeWindow);
        }
        catch (Exception ex) when (ex is Win32Exception or System.Runtime.InteropServices.ExternalException or OutOfMemoryException)
        {
            // For example while the desktop is locked or a UAC prompt is showing.
            _overlay?.Close();
            _overlay = null;
            _onError(LocalizationManager.Format("ShotCaptureFailedFmt", ex.Message));
            return;
        }
        finally
        {
            _starting = false;
        }
        await closed.Task;
        if (scroll is not null)
        {
            await scroll();
        }
    }

    private async Task ScrollAsync(PixelRect area, ScreenshotWin32.MonitorArea monitor)
    {
        _scrolling = true;
        try
        {
            // Lets the overlay disappear and the program below repaint.
            await Task.Delay(200);
            var result = await ScrollCaptureWindow.RunAsync(area, monitor);
            if (_disposed)
            {
                return;
            }
            var window = new ScrollResultWindow(result.Picture, result.NoteKey);
            Track(window);
            window.Show();
            window.Activate();
        }
        catch (Exception ex) when (ex is Win32Exception or System.Runtime.InteropServices.ExternalException or OutOfMemoryException)
        {
            _onError(LocalizationManager.Format("ShotCaptureFailedFmt", ex.Message));
        }
        finally
        {
            _scrolling = false;
        }
    }

    private void Pin(System.Windows.Media.Imaging.BitmapSource image, int x, int y)
    {
        var window = PinnedImageWindow.Open(image, x, y);
        window.TextRequested += ReadText;
        Track(window);
    }

    private void ReadText(System.Windows.Media.Imaging.BitmapSource image)
    {
        var window = new TextResultWindow(image);
        Track(window);
        window.Show();
        window.Activate();
    }

    private void Track(Window window)
    {
        _results.Add(window);
        window.Closed += (_, _) =>
        {
            _results.Remove(window);
            MemorySaver.CleanUpSoon();
        };
    }

    private IntPtr OnMessage(IntPtr hwnd, int msg, IntPtr wParam, IntPtr lParam, ref bool handled)
    {
        if (msg == ScreenshotWin32.WM_HOTKEY && wParam.ToInt32() == HotkeyId)
        {
            handled = true;
            _ = CaptureAsync(TimeSpan.Zero, selectActiveWindow: true);
        }
        return IntPtr.Zero;
    }

    public void Dispose()
    {
        _disposed = true;
        Unregister();
        _hotkeyWindow.Dispose();
        _overlay?.Close();
        foreach (var window in _results.ToArray())
        {
            window.Close();
        }
    }
}
