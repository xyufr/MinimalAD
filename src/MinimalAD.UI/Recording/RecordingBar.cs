using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Threading;
using MinimalAD.Core.Recording;
using MinimalAD.Core.Screenshot;
using MinimalAD.UI.Localization;
using MinimalAD.UI.Screenshot;
using MinimalAD.UI.Services;

namespace MinimalAD.UI.Recording;

/// <summary>
/// Small bar to start the recording, with the elapsed time, mouse effects, sound, pause, cancel and stop, plus a frame around the recorded area.
/// Until the start the area can be moved and resized.
/// Windows leaves all of them out of the video.
/// </summary>
internal sealed class RecordingBar : Window
{
    private const int CancelHotkeyId = 0x4D43;
    private static readonly System.Windows.Media.Brush Red = new SolidColorBrush(System.Windows.Media.Color.FromRgb(0xF5, 0x22, 0x2D));
    private static readonly System.Windows.Media.Brush Muted = new SolidColorBrush(System.Windows.Media.Color.FromRgb(0xCB, 0xD9, 0xED));

    private static readonly Geometry MouseOn = Geometry.Parse("M6,6 L14.5,9.5 L10.8,10.8 L9.5,14.5 Z M5.5,0.8 V3 M0.8,5.5 H3 M2.2,2.2 L3.7,3.7 M8.8,2.2 L7.3,3.7 M2.2,8.8 L3.7,7.3");
    private static readonly Geometry MouseLens = Geometry.Parse("M6.5,1 A5.5,5.5 0 1 1 6.49,1 Z M10.6,10.6 L15,15 M4,6.5 H9 M6.5,4 V9");
    private static readonly Geometry MouseOff = Geometry.Parse("M6,6 L14.5,9.5 L10.8,10.8 L9.5,14.5 Z M1.5,14.5 L14.5,1.5");

    private PixelRect _area;
    private ScreenshotWin32.MonitorArea _monitor;
    private readonly ScreenRecorder _recorder;
    private readonly DispatcherTimer _timer = new() { Interval = TimeSpan.FromMilliseconds(200) };
    private readonly System.Windows.Shapes.Ellipse _light = new() { Width = 11, Height = 11, Fill = Red, VerticalAlignment = VerticalAlignment.Center };
    private readonly TextBlock _time = new()
    {
        Foreground = System.Windows.Media.Brushes.White,
        FontWeight = FontWeights.SemiBold,
        Margin = new Thickness(9, 0, 0, 0),
        VerticalAlignment = VerticalAlignment.Center
    };
    private readonly System.Windows.Controls.Button _mouseButton;
    private readonly System.Windows.Controls.Button _soundButton;
    private readonly System.Windows.Controls.Button _pauseButton;
    private readonly System.Windows.Controls.Button _startButton;
    private readonly System.Windows.Controls.Button _stopButton;
    private readonly System.Windows.Controls.Button _cancelButton;
    private readonly System.Windows.Shapes.Path _mouseIcon;
    private readonly Window _frame;
    private readonly RecordingAreaEditor _editor;
    private IntPtr _handle;
    private bool _hotkeyRegistered;
    private bool _stopping;

    public RecordingBar(PixelRect area, ScreenshotWin32.MonitorArea monitor, ScreenRecorder recorder)
    {
        _area = area;
        _monitor = monitor;
        _recorder = recorder;
        Title = LocalizationManager.Get("RecordTitle");
        WindowStyle = WindowStyle.None;
        ResizeMode = ResizeMode.NoResize;
        ShowInTaskbar = false;
        ShowActivated = false;
        Topmost = true;
        WindowStartupLocation = WindowStartupLocation.Manual;
        Background = new SolidColorBrush(System.Windows.Media.Color.FromRgb(0x13, 0x20, 0x37));
        FontFamily = new System.Windows.Media.FontFamily("Segoe UI, Microsoft YaHei UI");
        FontSize = 13;

        _startButton = ScrollCaptureWindow.CreateButton("PrimaryButton", recorder.Start);
        _startButton.Content = LocalizationManager.Get("RecordStart");
        _stopButton = ScrollCaptureWindow.CreateButton("PrimaryButton", recorder.Stop);
        _stopButton.Content = LocalizationManager.Get("RecordStop");
        _cancelButton = ScrollCaptureWindow.CreateButton("SecondaryButton", recorder.Cancel);
        _cancelButton.Content = LocalizationManager.Get("RecordCancel");
        _pauseButton = ScrollCaptureWindow.CreateButton("SecondaryButton", () =>
        {
            recorder.IsPaused = !recorder.IsPaused;
            Update();
        });
        _soundButton = ScrollCaptureWindow.CreateButton("SecondaryButton", () =>
        {
            recorder.IsMuted = !recorder.IsMuted;
            Update();
        });
        _soundButton.FontFamily = new System.Windows.Media.FontFamily("Segoe MDL2 Assets");
        ToolTipService.SetShowOnDisabled(_soundButton, true);
        _mouseButton = ScrollCaptureWindow.CreateButton("SecondaryButton", () =>
        {
            recorder.MouseEffect = recorder.MouseEffect switch
            {
                MouseEffect.Colors => MouseEffect.Lens,
                MouseEffect.Lens => MouseEffect.None,
                _ => MouseEffect.Colors
            };
            SavedMouseEffect.Save(recorder.MouseEffect);
            Update();
        });
        // A pointer with rays, a magnifying glass, or a crossed out pointer while the effects are off.
        _mouseIcon = new System.Windows.Shapes.Path { StrokeThickness = 1.4, StrokeLineJoin = PenLineJoin.Round, Width = 16, Height = 16 };
        _mouseIcon.SetResourceReference(System.Windows.Shapes.Shape.StrokeProperty, "SecondaryButtonFg");
        _mouseButton.Content = _mouseIcon;
        var status = new StackPanel { Orientation = System.Windows.Controls.Orientation.Horizontal, Children = { _light, _time } };
        Content = new DockPanel { Margin = new Thickness(14, 6, 10, 6), Children = { _startButton, _stopButton, _cancelButton, _pauseButton, _soundButton, _mouseButton, status } };

        _frame = ScrollCaptureWindow.CreateOverlay(new Border { BorderBrush = Red });
        _frame.IsHitTestVisible = false;
        _editor = new RecordingAreaEditor(area);
        _editor.AreaChanged += newArea =>
        {
            _area = newArea;
            _monitor = RecordingAreaEditor.MonitorOf(newArea);
            recorder.SetArea(newArea, _monitor.Scale);
        };
        _editor.DragEnded += PlaceBar;
        // The bar can cover something the user needs.
        MouseLeftButtonDown += (_, _) => DragMove();
        _timer.Tick += (_, _) =>
        {
            Update();
            UpdateEscape();
        };
        recorder.Started += () =>
        {
            _editor.Close();
            ShowFrame();
            Update();
        };
        recorder.Stopping += ShowSaving;
        Closed += (_, _) =>
        {
            _timer.Stop();
            System.Windows.Application.Current.Activated -= OnActiveWindowChanged;
            System.Windows.Application.Current.Deactivated -= OnActiveWindowChanged;
            ListenForEscape(false);
            _editor.Close();
            _frame.Close();
        };
        MemorySaver.Attach(this);
        Update();
    }

    public void Open()
    {
        _editor.Open();
        // After the editor, so that the bar is on top of it.
        PlaceBar();
        _recorder.IgnoredWindow = _handle = new WindowInteropHelper(this).Handle;
        _timer.Start();

        HwndSource.FromHwnd(_handle)!.AddHook((IntPtr _, int msg, IntPtr id, IntPtr _, ref bool handled) =>
        {
            if (msg == ScreenshotWin32.WM_HOTKEY && id.ToInt32() == CancelHotkeyId)
            {
                handled = true;
                _recorder.Cancel();
            }
            return IntPtr.Zero;
        });
        System.Windows.Application.Current.Activated += OnActiveWindowChanged;
        System.Windows.Application.Current.Deactivated += OnActiveWindowChanged;
        UpdateEscape();
    }

    private void PlaceBar()
    {
        double scale = _monitor.Scale;
        int width = (int)Math.Round(490 * scale), height = (int)Math.Round(48 * scale);
        var (x, y) = SelectionGeometry.PlaceToolbar(_area, width, height, 12 * scale, _monitor.Bounds);
        ScrollCaptureWindow.ShowAt(this, new PixelRect((int)x, (int)y, width, height), 0);
        // The content is laid out for the DPI Windows gave the window, which can differ from the monitor's.
        double ratio = scale / VisualTreeHelper.GetDpi(this).DpiScaleX;
        ((FrameworkElement)Content).LayoutTransform = Math.Abs(ratio - 1) > 0.01 ? new ScaleTransform(ratio, ratio) : Transform.Identity;
    }

    private void ShowFrame()
    {
        int border = Math.Max(2, (int)Math.Round(2 * _monitor.Scale));
        ScrollCaptureWindow.ShowAt(_frame, new PixelRect(_area.X - border, _area.Y - border, _area.Width + 2 * border, _area.Height + 2 * border),
            ScreenshotWin32.WS_EX_TRANSPARENT);
        ((Border)_frame.Content).BorderThickness = new Thickness(border / VisualTreeHelper.GetDpi(_frame).DpiScaleX);
    }

    private void OnActiveWindowChanged(object? sender, EventArgs e) => UpdateEscape();

    /// <summary>
    /// In our own windows Esc keeps its meaning, for example closing a screenshot taken during the recording.
    /// WPF also reports the app as active after a click on the frame or this bar, although the recorded program stays active,
    /// so only Windows knows.
    /// </summary>
    private void UpdateEscape() =>
        ListenForEscape(!_stopping && !ScreenshotWin32.IsOwnWindowActive(_handle, new WindowInteropHelper(_editor).Handle));

    /// <summary>The recorded program is the active one, so only a global hotkey receives the key.</summary>
    private void ListenForEscape(bool listen)
    {
        if (listen && !_hotkeyRegistered)
        {
            _hotkeyRegistered = ScreenshotWin32.RegisterHotKey(_handle, CancelHotkeyId, ScreenshotWin32.MOD_NOREPEAT,
                (uint)KeyInterop.VirtualKeyFromKey(Key.Escape));
        }
        else if (!listen && _hotkeyRegistered)
        {
            ScreenshotWin32.UnregisterHotKey(_handle, CancelHotkeyId);
            _hotkeyRegistered = false;
        }
    }

    /// <summary>Writing the end of a long video can take a moment.</summary>
    private void ShowSaving()
    {
        _stopping = true;
        ListenForEscape(false);
        _timer.Stop();
        _editor.Close();
        _frame.Hide();
        _light.Fill = Muted;
        _time.Text = LocalizationManager.Get(_recorder.IsCanceled ? "RecordCanceling" : "RecordSaving");
        _mouseButton.Visibility = _soundButton.Visibility = _cancelButton.Visibility = _startButton.Visibility = _pauseButton.Visibility = _stopButton.Visibility = Visibility.Collapsed;
    }

    private void Update()
    {
        bool paused = _recorder.IsPaused;
        var elapsed = _recorder.Elapsed;
        bool started = _recorder.IsStarted;
        _startButton.Visibility = started ? Visibility.Collapsed : Visibility.Visible;
        _stopButton.Visibility = _pauseButton.Visibility = started ? Visibility.Visible : Visibility.Collapsed;
        _cancelButton.ToolTip = LocalizationManager.Get(started ? "RecordCancelHint" : "RecordCancelReadyHint");
        _light.Fill = started && !paused ? Red : Muted;
        _time.Text = !started ? LocalizationManager.Get("RecordReady")
            : elapsed.TotalHours >= 1 ? elapsed.ToString(@"h\:mm\:ss") : elapsed.ToString(@"mm\:ss");
        var (icon, mouseKey) = _recorder.MouseEffect switch
        {
            MouseEffect.Colors => (MouseOn, "RecordMouseColors"),
            MouseEffect.Lens => (MouseLens, "RecordMouseLens"),
            _ => (MouseOff, "RecordMouseOff")
        };
        _mouseIcon.Data = icon;
        string mouseText = LocalizationManager.Get(mouseKey);
        _mouseButton.ToolTip = mouseText;
        System.Windows.Automation.AutomationProperties.SetName(_mouseButton, mouseText);
        bool available = _recorder.IsSoundAvailable;
        bool on = available && !_recorder.IsMuted;
        _soundButton.IsEnabled = available;
        _soundButton.Content = on ? "\uE767" : "\uE74F"; // Volume, Mute
        string soundText = LocalizationManager.Get(!available ? "RecordNoSound" : on ? "RecordSoundOn" : "RecordSoundOff");
        _soundButton.ToolTip = soundText;
        System.Windows.Automation.AutomationProperties.SetName(_soundButton, soundText);
        _pauseButton.Content = LocalizationManager.Get(paused ? "RecordResume" : "RecordPause");
    }
}
