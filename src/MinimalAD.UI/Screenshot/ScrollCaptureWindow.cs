using System.Diagnostics;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Interop;
using System.Windows.Media;
using MinimalAD.Core.Screenshot;
using MinimalAD.UI.Localization;
using MinimalAD.UI.Services;

namespace MinimalAD.UI.Screenshot;

/// <summary>
/// Scrolls the program under the selected area with the mouse wheel and joins the pictures. At the end the area stays
/// open: the user can scroll further or drag its lower edge until everything is included. The window itself is the small
/// bar with the progress and the buttons; Windows leaves it out of the pictures.
/// </summary>
internal sealed class ScrollCaptureWindow : Window
{
    private const int StopHotkeyId = 0x4D42;
    /// <summary>Only for the time and memory it takes; an endless page has to stop somewhere.</summary>
    private const long MaxPixels = 500_000_000;
    private const int WheelNotch = 120;
    private const int MaxNotches = 10;
    private const int MaxReactionTime = 1200;
    private const int MinAreaHeight = 40;

    /// <summary>How much of the area one step should move; the rest is the overlap for joining.</summary>
    private const double StepPart = 0.5;

    private readonly double _scale;
    private readonly PixelRect _monitor;
    private readonly TextBlock _status = new() { Foreground = System.Windows.Media.Brushes.White, FontWeight = FontWeights.SemiBold };
    private readonly TextBlock _hint = new()
    {
        Foreground = new SolidColorBrush(System.Windows.Media.Color.FromRgb(0xCB, 0xD9, 0xED)),
        FontSize = 12,
        Margin = new Thickness(0, 2, 0, 0)
    };
    private readonly System.Windows.Controls.Button _doneButton;
    private readonly System.Windows.Controls.Button _continueButton;
    private readonly Window _frame;
    private readonly Window _grip;
    private PixelRect _area;
    private double _notchHeight;

    // Where the wheel scrolls the page, and how much of the area stays still then, for example a sidebar.
    private (int X, int Y)? _pointer;
    private double _stillPart;
    private bool _adjusting;
    private bool _stop;
    private bool _finish;
    private bool _continue;

    // While the lower edge is dragged: the distance between the pointer and the edge.
    private int? _dragOffset;
    private bool _resized;

    /// <param name="area">Physical screen pixels.</param>
    private ScrollCaptureWindow(PixelRect area, ScreenshotWin32.MonitorArea monitor)
    {
        _area = area;
        _scale = monitor.Scale;
        _monitor = monitor.Bounds;
        Title = LocalizationManager.Get("ShotScroll");
        WindowStyle = WindowStyle.None;
        ResizeMode = ResizeMode.NoResize;
        ShowInTaskbar = false;
        ShowActivated = false;
        Topmost = true;
        WindowStartupLocation = WindowStartupLocation.Manual;
        Background = new SolidColorBrush(System.Windows.Media.Color.FromRgb(0x13, 0x20, 0x37));
        FontFamily = new System.Windows.Media.FontFamily("Segoe UI, Microsoft YaHei UI");
        FontSize = 13;

        _doneButton = CreateButton("PrimaryButton", StopOrFinish);
        _continueButton = CreateButton("SecondaryButton", () => _continue = true);
        _continueButton.Content = LocalizationManager.Get("ShotScrollContinue");
        var text = new StackPanel { VerticalAlignment = VerticalAlignment.Center, Children = { _status, _hint } };
        Content = new DockPanel { Margin = new Thickness(14, 6, 10, 6), Children = { _doneButton, _continueButton, text } };

        _frame = CreateOverlay(new Border { BorderBrush = new SolidColorBrush(System.Windows.Media.Color.FromRgb(0x32, 0x85, 0xFF)) });
        _frame.IsHitTestVisible = false;
        _grip = CreateGrip();
        MemorySaver.Attach(this);
    }

    /// <param name="NoteKey">Text to show when the picture is not the whole content.</param>
    public sealed record Result(ScrollStitcher Picture, string? NoteKey);

    /// <summary>Must run on the UI thread, with the area free of our own windows. Completes when the user is done.</summary>
    public static async Task<Result> RunAsync(PixelRect area, ScreenshotWin32.MonitorArea monitor)
    {
        var window = new ScrollCaptureWindow(area, monitor);
        try
        {
            window.Open();
            return await window.CaptureAsync();
        }
        finally
        {
            window._grip.Close();
            window._frame.Close();
            window.Close();
        }
    }

    private void Open()
    {
        ShowAt(_frame, FrameBounds, ScreenshotWin32.WS_EX_TRANSPARENT);
        // The border thickness is in units of the window's own DPI, which is only known now.
        ((Border)_frame.Content).BorderThickness = new Thickness(BorderPixels / VisualTreeHelper.GetDpi(_frame).DpiScaleX);

        IntPtr handle = ShowAt(this, BarBounds, 0);
        // The content is laid out for the DPI Windows gave the window, which can differ from the monitor's.
        double ratio = _scale / VisualTreeHelper.GetDpi(this).DpiScaleX;
        if (Math.Abs(ratio - 1) > 0.01)
        {
            ((FrameworkElement)Content).LayoutTransform = new ScaleTransform(ratio, ratio);
        }

        ScreenshotWin32.RegisterHotKey(handle, StopHotkeyId, ScreenshotWin32.MOD_NOREPEAT, (uint)KeyInterop.VirtualKeyFromKey(Key.Escape));
        HwndSource.FromHwnd(handle)!.AddHook((IntPtr _, int msg, IntPtr id, IntPtr _, ref bool handled) =>
        {
            if (msg == ScreenshotWin32.WM_HOTKEY && id.ToInt32() == StopHotkeyId)
            {
                handled = true;
                StopOrFinish();
            }
            return IntPtr.Zero;
        });
        // Closing the bar in any way, for example when the app exits, ends the capture.
        Closing += (_, _) =>
        {
            _stop = _finish = true;
            ScreenshotWin32.UnregisterHotKey(handle, StopHotkeyId);
        };
    }

    /// <summary>The first time ends the automatic scrolling, the second time the capture.</summary>
    private void StopOrFinish()
    {
        _stop = true;
        _finish |= _adjusting;
    }

    // ── Windows around the area ─────────────────────────────────────────────────

    private int BorderPixels => Math.Max(2, (int)Math.Round(2 * _scale));

    private PixelRect FrameBounds => new(_area.X - BorderPixels, _area.Y - BorderPixels,
        _area.Width + 2 * BorderPixels, _area.Height + 2 * BorderPixels);

    private PixelRect BarBounds
    {
        get
        {
            int width = (int)Math.Round(560 * _scale), height = (int)Math.Round(58 * _scale);
            var (x, y) = SelectionGeometry.PlaceToolbar(_area, width, height, 18 * _scale, _monitor);
            return new PixelRect((int)x, (int)y, width, height);
        }
    }

    /// <summary>Centered on the lower edge, but always on the monitor.</summary>
    private PixelRect GripBounds
    {
        get
        {
            int width = (int)Math.Round(64 * _scale), height = (int)Math.Round(20 * _scale);
            return new PixelRect(_area.X + (_area.Width - width) / 2, Math.Min(_area.Bottom - height / 2, _monitor.Bottom - height), width, height);
        }
    }

    private void PlaceWindows()
    {
        ScreenshotWin32.PlaceTopmost(new WindowInteropHelper(_frame).Handle, FrameBounds);
        ScreenshotWin32.PlaceTopmost(new WindowInteropHelper(this).Handle, BarBounds);
        ScreenshotWin32.PlaceTopmost(new WindowInteropHelper(_grip).Handle, GripBounds);
    }

    internal static IntPtr ShowAt(Window window, PixelRect bounds, int extraStyle)
    {
        using var _ = ScreenshotWin32.UsePhysicalPixels();
        IntPtr handle = new WindowInteropHelper(window).EnsureHandle();
        // The scrolled program must stay active.
        ScreenshotWin32.AddExtendedStyle(handle, ScreenshotWin32.WS_EX_NOACTIVATE | extraStyle);
        ScreenshotWin32.ExcludeFromCapture(handle);
        ScreenshotWin32.PlaceTopmost(handle, bounds);
        window.Show();
        ScreenshotWin32.PlaceTopmost(handle, bounds);
        return handle;
    }

    internal static System.Windows.Controls.Button CreateButton(string style, Action action)
    {
        var button = new System.Windows.Controls.Button
        {
            Focusable = false,
            Padding = new Thickness(12, 5, 12, 5),
            Margin = new Thickness(8, 0, 0, 0),
            VerticalAlignment = VerticalAlignment.Center
        };
        button.SetResourceReference(StyleProperty, style);
        button.Click += (_, _) => action();
        DockPanel.SetDock(button, Dock.Right);
        return button;
    }

    internal static Window CreateOverlay(UIElement content) => new()
    {
        Title = "MinimalAD",
        WindowStyle = WindowStyle.None,
        ResizeMode = ResizeMode.NoResize,
        AllowsTransparency = true,
        Background = System.Windows.Media.Brushes.Transparent,
        ShowInTaskbar = false,
        ShowActivated = false,
        Topmost = true,
        WindowStartupLocation = WindowStartupLocation.Manual,
        Content = content
    };

    /// <summary>Handle for dragging the lower edge of the area.</summary>
    private Window CreateGrip()
    {
        var arrows = new System.Windows.Shapes.Path
        {
            Data = Geometry.Parse("M0,4 L4,0 L8,4 M0,8 L4,12 L8,8"),
            Stroke = System.Windows.Media.Brushes.White,
            StrokeThickness = 1.6,
            HorizontalAlignment = System.Windows.HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center
        };
        var grip = CreateOverlay(new Border
        {
            Background = new SolidColorBrush(System.Windows.Media.Color.FromRgb(0x32, 0x85, 0xFF)),
            CornerRadius = new CornerRadius(8),
            Child = arrows
        });
        grip.Cursor = System.Windows.Input.Cursors.SizeNS;
        grip.MouseLeftButtonDown += (_, _) =>
        {
            if (grip.CaptureMouse())
            {
                ScreenshotWin32.GetCursor(out int _, out int y);
                _dragOffset = _area.Bottom - y;
            }
        };
        grip.MouseMove += (_, _) =>
        {
            if (_dragOffset is { } offset)
            {
                ScreenshotWin32.GetCursor(out int _, out int y);
                _area = _area with { Height = Math.Clamp(y + offset - _area.Y, MinAreaHeight, Math.Max(MinAreaHeight, _monitor.Bottom - _area.Y)) };
                PlaceWindows();
            }
        };
        grip.MouseLeftButtonUp += (_, _) => grip.ReleaseMouseCapture();
        // Also raised when Windows takes the capture away.
        grip.LostMouseCapture += (_, _) =>
        {
            _resized |= _dragOffset is not null;
            _dragOffset = null;
        };
        return grip;
    }

    // ── Capture ─────────────────────────────────────────────────────────────────

    private async Task<Result> CaptureAsync()
    {
        PointAtArea();
        ShowStatus("ShotScrollRunning", "ShotScrollRunningHint", _area.Height);
        var stitcher = new ScrollStitcher(_area.Width, _area.Height, await CaptureSettledAsync());
        string? note;
        do
        {
            _continue = false;
            _stop = _finish;
            SetAdjusting(false);
            note = await ScrollToEndAsync(stitcher);
            if (!_finish)
            {
                SetAdjusting(true);
                note = await AdjustAsync(stitcher, note);
            }
        }
        while (_continue && !_finish);
        return new Result(stitcher, note);
    }

    private void SetAdjusting(bool adjusting)
    {
        _adjusting = adjusting;
        _doneButton.Content = LocalizationManager.Get(adjusting ? "ShotScrollDone" : "ShotScrollStop");
        _continueButton.Visibility = adjusting ? Visibility.Visible : Visibility.Collapsed;
        if (adjusting)
        {
            ShowAt(_grip, GripBounds, 0);
        }
        else
        {
            _grip.Hide();
            PointAtArea();
        }
    }

    private void PointAtArea()
    {
        var (x, y) = _pointer ?? PointerPositions[0];
        y = _area.Y + _area.Height / 2;
        ScreenshotWin32.MoveCursor(x, y);
        ScreenshotWin32.ActivateWindowAt(x, y);
    }

    /// <summary>
    /// The wheel scrolls whatever is under the pointer. The left margin comes first, because a code box in the middle of
    /// a page can have its own scroll bar.
    /// </summary>
    private (int X, int Y)[] PointerPositions
    {
        get
        {
            int margin = Math.Min((int)Math.Round(6 * _scale), _area.Width / 4);
            int y = _area.Y + _area.Height / 2;
            return new[] { (_area.X + margin, y), (_area.X + _area.Width / 2, y), (_area.Right - 4 * margin, y) };
        }
    }

    /// <summary>More unmoved content than this means that only something inside the page scrolled.</summary>
    private double StillLimit => _pointer is null ? 0.5 : Math.Max(0.2, _stillPart + 0.1);

    /// <summary>Finds the position that scrolls the largest part of the area. False if nothing scrolls.</summary>
    private async Task<bool> FindPointerAsync(ScrollStitcher stitcher)
    {
        double least = double.MaxValue;
        (int X, int Y)? found = null;
        foreach (var position in PointerPositions)
        {
            if (_stop)
            {
                break;
            }
            ScreenshotWin32.MoveCursor(position.X, position.Y);
            var step = await StepAsync(stitcher, 1, 0, 0.1);
            if (step == ScrollStep.Added)
            {
                _notchHeight = stitcher.LastShift;
                (_pointer, _stillPart) = (position, stitcher.LastStillPart);
                return true;
            }
            if (step == ScrollStep.Unchanged)
            {
                continue;
            }
            double still = step == ScrollStep.Partial ? stitcher.LastStillPart : 1;
            if (still < least)
            {
                (least, found) = (still, position);
            }
            await UndoAsync(1);
        }
        if (found is { } best)
        {
            (_pointer, _stillPart) = (best, least);
            ScreenshotWin32.MoveCursor(best.X, best.Y);
        }
        return found is not null;
    }

    /// <summary>The pointer is over something with its own scroll bar: goes back and tries the other positions.</summary>
    private async Task<ScrollStep> LeaveInnerAreaAsync(ScrollStitcher stitcher, int notches, int expected)
    {
        await UndoAsync(notches);
        bool onlyPartial = true;
        foreach (var position in PointerPositions)
        {
            if (_stop)
            {
                return ScrollStep.Unchanged;
            }
            ScreenshotWin32.MoveCursor(position.X, position.Y);
            var step = await StepAsync(stitcher, notches, expected, StillLimit);
            if (step is ScrollStep.Added or ScrollStep.NoOverlap)
            {
                _pointer = position;
                return step;
            }
            if (step == ScrollStep.Partial)
            {
                await UndoAsync(notches);
            }
            else
            {
                onlyPartial = false;
            }
        }
        PointAtArea();
        // The same everywhere: it is the page after all. Otherwise the page is at its end and only the inner part moves.
        return onlyPartial ? await StepAsync(stitcher, notches, expected, 1) : ScrollStep.Unchanged;
    }

    private async Task<ScrollStep> StepAsync(ScrollStitcher stitcher, int notches, int expectedShift, double maxStillPart)
    {
        ScreenshotWin32.Wheel(-notches * WheelNotch);
        var step = await AddFrameAsync(stitcher, expectedShift, maxStillPart);
        // A busy page can react late. Turning the wheel again now would move it twice.
        for (var wait = Stopwatch.StartNew(); step == ScrollStep.Unchanged && wait.ElapsedMilliseconds < MaxReactionTime && !_stop;)
        {
            step = await AddFrameAsync(stitcher, expectedShift, maxStillPart);
        }
        return step;
    }

    private async Task UndoAsync(int notches)
    {
        ScreenshotWin32.Wheel(notches * WheelNotch);
        await CaptureSettledAsync();
    }

    /// <summary>Returns the reason if it ended before the bottom.</summary>
    private async Task<string?> ScrollToEndAsync(ScrollStitcher stitcher)
    {
        if (_pointer is null && !await FindPointerAsync(stitcher))
        {
            return _stop ? null : "ShotScrollNotMoved";
        }
        int unchanged = 0;
        bool lost = false;
        while (!_stop)
        {
            if (IsFull(stitcher))
            {
                return "ShotScrollLimit";
            }
            if (!CanScroll())
            {
                // The user moved the pointer away, for example to the stop button. The wheel would scroll something else.
                ShowStatus("ShotScrollRunning", "ShotScrollPaused", stitcher.Height);
                await Task.Delay(100);
                continue;
            }
            ShowStatus("ShotScrollRunning", ScrollPicture.IsPdfOnly(stitcher) ? "ShotScrollPdfHint" : "ShotScrollRunningHint", stitcher.Height);

            int notches = _notchHeight > 0 ? Math.Clamp((int)(_area.Height * StepPart * (1 - _stillPart) / _notchHeight), 1, MaxNotches) : 1;
            int expected = (int)(notches * _notchHeight);
            var step = await StepAsync(stitcher, notches, expected, StillLimit);
            if (step == ScrollStep.Partial)
            {
                step = await LeaveInnerAreaAsync(stitcher, notches, expected);
            }

            bool exact = step == ScrollStep.Added;
            lost |= step == ScrollStep.NoOverlap;
            int back = Math.Max(1, notches / 2);
            for (int i = 1; i <= 3 && step == ScrollStep.NoOverlap && !_stop && CanScroll(); i++)
            {
                // It went too far, or something else moved: go back a little and compare again.
                ScreenshotWin32.Wheel(back * WheelNotch);
                step = await AddFrameAsync(stitcher, (int)(Math.Max(0, notches - i * back) * _notchHeight), StillLimit);
            }
            if (lost && step is ScrollStep.NoOverlap or ScrollStep.Unchanged && !_stop && CanScroll())
            {
                // At the end of the page the last step is shorter than expected, and a banner can cover most of it.
                step = await StepAsync(stitcher, notches, 0, 1);
            }

            if (step == ScrollStep.Added)
            {
                unchanged = 0;
                lost = false;
                if (exact)
                {
                    // The last step before the bottom is shorter than the others and must not change the measure.
                    _notchHeight = Math.Max(_notchHeight, stitcher.LastShift / (double)notches);
                }
            }
            else if (step == ScrollStep.NoOverlap)
            {
                return "ShotScrollLost";
            }
            else if (++unchanged == 2)
            {
                // Twice, because reaching the bottom can make a page load more content.
                // Going back after a failed step can also end where it started; that is not the bottom.
                return lost ? "ShotScrollLost" : null;
            }
        }
        return null;
    }

    /// <summary>Adds what the user scrolls to and follows the lower edge, until the user is done or continues.</summary>
    private async Task<string?> AdjustAsync(ScrollStitcher stitcher, string? note)
    {
        // The first line says why the scrolling ended.
        string status = note switch
        {
            "ShotScrollLimit" => "ShotScrollFull",
            "ShotScrollLost" => "ShotScrollBroken",
            "ShotScrollNotMoved" => "ShotScrollStill",
            _ => _stop ? "ShotScrollStopped" : "ShotScrollAtEnd"
        };
        ShowStatus(status, "ShotScrollAdjustHint", stitcher.Height);

        // False while the area shows something that does not continue the picture.
        bool aligned = note != "ShotScrollLost";
        string mismatchHint = "ShotScrollBackHint";
        byte[] last = Array.Empty<byte>();
        while (!_finish && !_continue)
        {
            await Task.Delay(60);
            if (_dragOffset is not null)
            {
                ShowStatus("ShotScrollStopped", "ShotScrollAdjustHint", stitcher.Height + _area.Height - stitcher.FrameHeight);
                continue;
            }
            if (_resized)
            {
                if (ApplyResize(stitcher, aligned))
                {
                    note = null;
                }
                ShowStatus("ShotScrollStopped", aligned ? "ShotScrollAdjustHint" : mismatchHint, stitcher.Height);
                last = Array.Empty<byte>();
                continue;
            }

            // Pictures taken during a smooth scroll are as good as any other.
            byte[] frame = ScreenshotWin32.CapturePixels(_area);
            if (frame.AsSpan().SequenceEqual(last))
            {
                continue;
            }
            last = frame;
            if (IsFull(stitcher))
            {
                note = "ShotScrollLimit";
                ShowStatus("ShotScrollFull", "ShotScrollAdjustHint", stitcher.Height);
                continue;
            }
            var (step, mismatch) = await Task.Run(() =>
            {
                var result = stitcher.Add(frame, 0, StillLimit);
                return (result, result == ScrollStep.NoOverlap ? stitcher.Explain(frame, StillLimit) : ScrollMismatch.Unknown);
            });
            // Changed content is still at the right position.
            aligned = step != ScrollStep.NoOverlap || mismatch == ScrollMismatch.ContentChanged;
            if (step == ScrollStep.Added)
            {
                note = null;
                ShowStatus("ShotScrollStopped", "ShotScrollAdjustHint", stitcher.Height);
            }
            else if (step == ScrollStep.NoOverlap)
            {
                // The capture continues as soon as the last part is visible again.
                mismatchHint = mismatch switch
                {
                    ScrollMismatch.ScrolledUp => "ShotScrollUpHint",
                    ScrollMismatch.ContentChanged => "ShotScrollChangedHint",
                    _ => "ShotScrollBackHint"
                };
                ShowStatus("ShotScrollStopped", mismatchHint, stitcher.Height);
            }
            else if (step == ScrollStep.Partial)
            {
                ShowStatus("ShotScrollStopped", "ShotScrollInnerHint", stitcher.Height);
            }
            else
            {
                ShowStatus(null, "ShotScrollAdjustHint", stitcher.Height);
            }
        }
        if (_resized && ApplyResize(stitcher, aligned))
        {
            note = null;
        }
        return note;
    }

    private bool ApplyResize(ScrollStitcher stitcher, bool aligned)
    {
        _resized = false;
        if (aligned)
        {
            stitcher.Resize(ScreenshotWin32.CapturePixels(_area), _area.Height);
        }
        else
        {
            _area = _area with { Height = stitcher.FrameHeight };
        }
        PlaceWindows();
        return aligned;
    }

    private bool IsFull(ScrollStitcher stitcher) => (long)stitcher.Height * _area.Width >= MaxPixels;

    private async Task<ScrollStep> AddFrameAsync(ScrollStitcher stitcher, int expectedShift, double maxStillPart)
    {
        byte[] frame = await CaptureSettledAsync();
        return await Task.Run(() =>
        {
            var step = stitcher.Add(frame, expectedShift, maxStillPart);
            // An animation, for example at the end of the page, is not a scroll.
            return step == ScrollStep.NoOverlap && stitcher.Explain(frame, maxStillPart) == ScrollMismatch.ContentChanged
                ? ScrollStep.Unchanged
                : step;
        });
    }

    private bool CanScroll()
    {
        ScreenshotWin32.GetCursor(out int x, out int y);
        return _area.Contains(x, y) && !IsMouseOver;
    }

    /// <param name="statusKey">Null keeps the current one.</param>
    private void ShowStatus(string? statusKey, string hintKey, int height)
    {
        if (statusKey is not null)
        {
            _status.Text = $"{LocalizationManager.Get(statusKey)}  ·  {_area.Width} × {height}";
        }
        _hint.Text = LocalizationManager.Get(hintKey);
    }

    /// <summary>Waits until smooth scrolling has ended. Animations never settle, so the wait is limited.</summary>
    private async Task<byte[]> CaptureSettledAsync()
    {
        await Task.Delay(120);
        byte[] previous = ScreenshotWin32.CapturePixels(_area);
        byte[] current = new byte[previous.Length];
        int same = 0;
        for (int i = 0; i < 16 && !_stop; i++)
        {
            await Task.Delay(50);
            ScreenshotWin32.CapturePixels(_area, current);
            same = current.AsSpan().SequenceEqual(previous) ? same + 1 : 0;
            (previous, current) = (current, previous);
            if (same == 2)
            {
                break;
            }
        }
        return previous;
    }
}
