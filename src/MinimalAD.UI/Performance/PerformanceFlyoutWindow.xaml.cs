using System.Diagnostics;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Shapes;
using MinimalAD.Core.Configuration;
using MinimalAD.Core.Performance;
using MinimalAD.UI.Localization;
using Drawing = System.Drawing;
using WinForms = System.Windows.Forms;
using Brush = System.Windows.Media.Brush;
using Brushes = System.Windows.Media.Brushes;
using Button = System.Windows.Controls.Button;
using Color = System.Windows.Media.Color;
using ColorConverter = System.Windows.Media.ColorConverter;
using HorizontalAlignment = System.Windows.HorizontalAlignment;
using Point = System.Windows.Point;

namespace MinimalAD.UI.Performance;

public sealed partial class PerformanceFlyoutWindow : Window
{
    private readonly PerformanceMonitorService _monitorService;
    private readonly ThemeDetector _themeDetector;
    private HistoryTimeRange _selectedRange = HistoryTimeRange.Seconds60;
    private string _selectedProcTab = "Cpu";
    private bool _isPinned;
    private DateTime _lastClosedUtc = DateTime.MinValue;

    // Reusable per-core UI bars (avoid recreating controls every second!)
    private readonly List<(TextBlock PctText, Border FillBar, Border Track)> _coreBars = new();

    // Reusable chart polylines/polygons (zero visual tree churn!)
    private readonly ChartVisual _cpuChart;
    private readonly ChartVisual _ramChart;
    private readonly ChartVisual _gpuChart;
    private readonly ChartVisual _defChart;

    public PerformanceFlyoutWindow(PerformanceMonitorService monitorService, ThemeDetector themeDetector)
    {
        InitializeComponent();
        _monitorService = monitorService;
        _themeDetector = themeDetector;

        _cpuChart = new ChartVisual(CpuChartCanvas);
        _ramChart = new ChartVisual(RamChartCanvas);
        _gpuChart = new ChartVisual(GpuChartCanvas);
        _defChart = new ChartVisual(DefChartCanvas);

        InitializePerCoreGrid(_monitorService.LogicalCoreCount);
        UpdateSegmentButtonVisuals();

        KeyDown += (_, e) =>
        {
            if (e.Key == Key.Escape)
            {
                HideFlyout();
            }
        };

        Deactivated += (_, _) =>
        {
            if (!_isPinned && IsVisible)
            {
                HideFlyout();
            }
        };

        _themeDetector.ThemeChanged += () =>
        {
            Dispatcher.BeginInvoke(ApplyTheme);
        };
    }

    public event Action? OpenSettingsRequested;

    public void ToggleAtAnchor(Drawing.Rectangle anchorScreenPx, uint dpi)
    {
        // Prevent double-toggle when clicking the taskbar widget caused Deactivated moments earlier
        if (!IsVisible && (DateTime.UtcNow - _lastClosedUtc).TotalMilliseconds < 220)
        {
            return;
        }

        if (IsVisible)
        {
            HideFlyout();
            return;
        }

        ApplyTheme();

        double scale = Math.Max(1.0, dpi / 96.0);
        var screen = WinForms.Screen.FromPoint(new Drawing.Point(anchorScreenPx.Left + anchorScreenPx.Width / 2, anchorScreenPx.Top));
        var workDip = new Rect(
            screen.WorkingArea.Left / scale,
            screen.WorkingArea.Top / scale,
            screen.WorkingArea.Width / scale,
            screen.WorkingArea.Height / scale);

        double targetHeight = Math.Min(690, Math.Max(480, workDip.Height - 24));
        Height = targetHeight;

        double anchorCenterX = (anchorScreenPx.Left + anchorScreenPx.Width / 2.0) / scale;
        double left = anchorCenterX - (Width / 2.0);
        left = Math.Clamp(left, workDip.Left + 8, Math.Max(workDip.Left + 8, workDip.Right - Width - 8));

        double anchorTopDip = anchorScreenPx.Top / scale;
        double top = anchorTopDip - Height - 6;
        if (top < workDip.Top + 8)
        {
            // Taskbar at top of screen
            top = Math.Min(workDip.Bottom - Height - 8, (anchorScreenPx.Bottom / scale) + 6);
        }

        Left = left;
        Top = top;

        _monitorService.DetailPanelOpen = true;
        Show();
        Activate();

        var hwnd = new WindowInteropHelper(this).Handle;
        bool isDark = !_themeDetector.ResolveIsLightTheme(_monitorService.GetConfigSnapshot().ThemeMode, forTaskbar: false);
        TaskbarWin32.ApplyFluentRoundedCorners(hwnd, isDark);

        if (_monitorService.LatestSnapshot is not null)
        {
            UpdateSnapshot(_monitorService.LatestSnapshot);
        }
    }

    public void ShowDefaultBottomRight()
    {
        var wa = WinForms.Screen.PrimaryScreen?.WorkingArea ?? new Drawing.Rectangle(0, 0, 1920, 1040);
        var anchor = new Drawing.Rectangle(wa.Right - 220, wa.Bottom, 200, 40);
        uint dpi = TaskbarWin32.GetDpiSafe(TaskbarWin32.FindWindowW("Shell_TrayWnd", null));
        ToggleAtAnchor(anchor, dpi);
    }

    public void HideFlyout()
    {
        _lastClosedUtc = DateTime.UtcNow;
        _monitorService.DetailPanelOpen = false;
        Hide();
    }

    public void ApplyTheme()
    {
        var cfg = _monitorService.GetConfigSnapshot();
        bool isLight = _themeDetector.ResolveIsLightTheme(cfg.ThemeMode, forTaskbar: false);

        Resources["FlyBg"] = new SolidColorBrush(isLight ? Color.FromRgb(244, 247, 251) : Color.FromRgb(24, 26, 32));
        Resources["FlyCard"] = new SolidColorBrush(isLight ? Color.FromRgb(255, 255, 255) : Color.FromRgb(34, 37, 46));
        Resources["FlyBorder"] = new SolidColorBrush(isLight ? Color.FromRgb(226, 232, 240) : Color.FromRgb(54, 60, 74));
        Resources["FlyText"] = new SolidColorBrush(isLight ? Color.FromRgb(15, 23, 42) : Color.FromRgb(241, 245, 249));
        Resources["FlySubText"] = new SolidColorBrush(isLight ? Color.FromRgb(71, 85, 105) : Color.FromRgb(189, 201, 218));
        Resources["FlyPillBg"] = new SolidColorBrush(isLight ? Color.FromRgb(226, 232, 240) : Color.FromRgb(48, 53, 66));
        Resources["FlyTrack"] = new SolidColorBrush(isLight ? Color.FromRgb(226, 232, 240) : Color.FromRgb(54, 60, 74));

        var hwnd = new WindowInteropHelper(this).Handle;
        if (hwnd != IntPtr.Zero)
        {
            TaskbarWin32.ApplyFluentRoundedCorners(hwnd, !isLight);
        }

        UpdateSegmentButtonVisuals();
    }

    public void UpdateSnapshot(PerformanceSnapshot snap)
    {
        if (!IsVisible) return;

        var cfg = _monitorService.GetConfigSnapshot();
        HeaderSubText.Text = $"{snap.CapturedUtc.ToLocalTime():HH:mm:ss} • {cfg.RefreshIntervalMs}ms";

        // 1. CPU Header & Per-Core Grid
        string freqText = snap.CpuFrequencyMhz.HasValue ? $"{snap.CpuFrequencyMhz.Value / 1000.0:0.00} GHz" : "N/A";
        string cpuTempText = snap.CpuTemperatureC.HasValue ? $"{snap.CpuTemperatureC.Value:0.#}°C" : "N/A";
        CpuDetailText.Text = $"{snap.CpuPercent:0.0}%  •  {freqText}  •  {cpuTempText}";
        CpuDetailText.Foreground = BrushFromHex(MetricColorRules.GetGeneralColorHex(snap.CpuPercent, cfg));

        for (int i = 0; i < _coreBars.Count && i < snap.PerCoreCpuPercent.Length; i++)
        {
            float pct = snap.PerCoreCpuPercent[i];
            var (pctText, fillBar, track) = _coreBars[i];
            pctText.Text = $"{pct:0}%";
            fillBar.Width = track.ActualWidth * Math.Clamp(pct / 100.0, 0.0, 1.0);
            fillBar.Background = BrushFromHex(MetricColorRules.GetGeneralColorHex(pct, cfg));
        }

        // 2. RAM
        RamPctText.Text = $"{snap.RamPercent:0.0}%";
        RamPctText.Foreground = BrushFromHex(MetricColorRules.GetGeneralColorHex(snap.RamPercent, cfg));
        RamDetailText.Text = $"{snap.RamUsedGb:0.0} / {snap.RamTotalGb:0.0} GB";

        // 3. GPU
        GpuPctText.Text = snap.GpuPercent.HasValue ? $"{snap.GpuPercent.Value:0.0}%" : "N/A";
        GpuPctText.Foreground = snap.GpuPercent.HasValue
            ? BrushFromHex(MetricColorRules.GetGeneralColorHex(snap.GpuPercent.Value, cfg))
            : (Brush)Resources["FlySubText"];

        string vramStr = snap.GpuVramPercent.HasValue
            ? $"VRAM {snap.GpuVramPercent.Value:0}% ({snap.GpuVramUsedMb:0}/{snap.GpuVramTotalMb:0} MB)"
            : "VRAM N/A";
        string gpuTempStr = snap.GpuTemperatureC.HasValue ? $"{snap.GpuTemperatureC.Value:0}°C" : "N/A";
        GpuDetailText.Text = $"{vramStr} • {gpuTempStr}";
        GpuDetailText.ToolTip = snap.GpuName;

        // 4. SSD & NET
        string ssdTempStr = snap.SsdTemperatureC.HasValue ? $" • {snap.SsdTemperatureC.Value:0}°C" : " • Temp N/A";
        SsdDetailText.Text = $"R {MetricColorRules.FormatBytesPerSec(snap.DiskReadBytesPerSec)}  W {MetricColorRules.FormatBytesPerSec(snap.DiskWriteBytesPerSec)}{ssdTempStr}";
        NetDetailText.Text = $"↓ {MetricColorRules.FormatBytesPerSec(snap.NetDownloadBytesPerSec)}  ↑ {MetricColorRules.FormatBytesPerSec(snap.NetUploadBytesPerSec)}";

        // 5. Microsoft Defender Dedicated Card
        ApplyDefenderBadge(snap.DefenderMode, snap.DefenderRealTimeProtectionEnabled);
        string defDisk = $"R {MetricColorRules.FormatBytesPerSec(snap.DefenderDiskReadBytesPerSec)} / W {MetricColorRules.FormatBytesPerSec(snap.DefenderDiskWriteBytesPerSec)}";
        DefLiveStatsText.Text = snap.DefenderProcessFound
            ? $"CPU {snap.DefenderCpuPercent:0.0}%  •  RAM {snap.DefenderMemoryMb:0.0} MB  •  IO {defDisk}"
            : LocalizationManager.Get("PerfDefNotRunning");
        Def24hStatsText.Text = LocalizationManager.Format("PerfDef24hFmt", snap.Defender24hAvgCpu, snap.Defender24hPeakCpu);

        var recentSpikes = _monitorService.SpikeTracker.GetRecentIncidents(2);
        if (recentSpikes.Count == 0)
        {
            DefSpikesSummaryText.Text = LocalizationManager.Format(
                "PerfDefNoSpikesFmt", cfg.DefenderAlertCpuThreshold, cfg.DefenderAlertDurationSeconds);
        }
        else
        {
            var latest = recentSpikes[0];
            string devStr = latest.CorrelatedDevProcesses.Count > 0
                ? string.Join(", ", latest.CorrelatedDevProcesses.Take(3))
                : LocalizationManager.Get("PerfDefNoDevCorr");
            DefSpikesSummaryText.Text = LocalizationManager.Format(
                "PerfDefLastSpikeFmt",
                latest.StartedUtc.ToLocalTime().ToString("HH:mm:ss"),
                latest.DurationSeconds,
                latest.PeakCpuPercent,
                devStr);
        }

        // 6. MinimalAD Self
        AvSelfText.Text = $"Total {snap.MinimalAdCpuPercent:0.00}% / {snap.MinimalAdMemoryMb:0.0} MB  (UI {snap.MinimalAdUiMemoryMb:0.0}M • Svc {snap.MinimalAdServiceMemoryMb:0.0}M)";

        // 7. Real-Time History Charts (only rendered while flyout is open!)
        var history = _monitorService.History.GetHistory(_selectedRange);
        _cpuChart.Render(history, p => p.CpuPercent, 100f, ParseColor(MetricColorRules.GetGeneralColorHex(snap.CpuPercent, cfg)));
        _ramChart.Render(history, p => p.RamPercent, 100f, ParseColor(MetricColorRules.GetGeneralColorHex(snap.RamPercent, cfg)));
        _gpuChart.Render(history, p => p.GpuPercent >= 0 ? p.GpuPercent : 0f, 100f, ParseColor(MetricColorRules.GetGeneralColorHex(snap.GpuPercent ?? 0, cfg)));
        _defChart.Render(history, p => p.DefenderCpuPercent, 50f, ParseColor(MetricColorRules.GetDefenderColorHex(snap.DefenderCpuPercent, cfg)));

        // 8. Top 10 Processes
        var list = _selectedProcTab switch
        {
            "Ram" => snap.TopMemoryProcesses,
            "Disk" => snap.TopDiskProcesses,
            _ => snap.TopCpuProcesses
        };

        TopProcessesList.ItemsSource = list.Select(p => new ProcessRowVm(
            DisplayName: p.IsDevTool ? $"{p.Name} [DEV]" : p.Name,
            CpuText: $"{p.CpuPercent:0.0}%",
            RamText: $"{p.MemoryMb:0.0} MB",
            DiskText: p.TotalDiskBytesPerSec > 0 ? MetricColorRules.FormatCompactSpeed(p.TotalDiskBytesPerSec) + "/s" : "0",
            CpuBrush: BrushFromHex(p.Name.Equals("MsMpEng.exe", StringComparison.OrdinalIgnoreCase)
                ? MetricColorRules.GetDefenderColorHex(p.CpuPercent, cfg)
                : MetricColorRules.GetGeneralColorHex(p.CpuPercent, cfg))
        )).ToList();
    }

    private void ApplyDefenderBadge(DefenderRunningMode mode, bool? rtp)
    {
        string rtpText = rtp.HasValue ? (rtp.Value ? "RTP On" : "RTP Off") : "RTP ?";
        DefModeBadgeText.Text = $"{mode} • {rtpText}";

        (Color bg, Color fg) = mode switch
        {
            DefenderRunningMode.Active => (Color.FromRgb(220, 252, 231), Color.FromRgb(22, 101, 52)),
            DefenderRunningMode.Passive => (Color.FromRgb(224, 242, 254), Color.FromRgb(7, 89, 133)),
            DefenderRunningMode.Disabled => (Color.FromRgb(254, 243, 199), Color.FromRgb(146, 64, 14)),
            _ => (Color.FromRgb(226, 232, 240), Color.FromRgb(71, 85, 105))
        };
        DefModeBadge.Background = new SolidColorBrush(bg);
        DefModeBadgeText.Foreground = new SolidColorBrush(fg);
    }

    private void InitializePerCoreGrid(int coreCount)
    {
        PerCoreGrid.Children.Clear();
        _coreBars.Clear();

        PerCoreGrid.Columns = Math.Clamp(coreCount, 1, coreCount > 16 ? 5 : 4);

        for (int i = 0; i < coreCount; i++)
        {
            var panel = new StackPanel { Margin = new Thickness(0, 0, 6, 4) };
            var row = new DockPanel { LastChildFill = false };
            var lbl = new TextBlock
            {
                Text = $"C{i}",
                FontSize = 11
            };
            lbl.SetResourceReference(TextBlock.ForegroundProperty, "FlySubText");

            var pct = new TextBlock
            {
                Text = "0%",
                FontSize = 11,
                FontWeight = FontWeights.SemiBold
            };
            pct.SetResourceReference(TextBlock.ForegroundProperty, "FlyText");
            DockPanel.SetDock(pct, Dock.Right);

            row.Children.Add(lbl);
            row.Children.Add(pct);

            var track = new Border
            {
                Height = 4,
                CornerRadius = new CornerRadius(2),
                Margin = new Thickness(0, 2, 0, 0),
                HorizontalAlignment = HorizontalAlignment.Stretch
            };
            track.SetResourceReference(Border.BackgroundProperty, "FlyTrack");

            var fill = new Border
            {
                Height = 4,
                Width = 2,
                CornerRadius = new CornerRadius(2),
                HorizontalAlignment = HorizontalAlignment.Left,
                Background = new SolidColorBrush(Color.FromRgb(16, 185, 129))
            };
            track.Child = fill;

            panel.Children.Add(row);
            panel.Children.Add(track);
            PerCoreGrid.Children.Add(panel);
            _coreBars.Add((pct, fill, track));
        }
    }

    private void OnRangeClick(object sender, RoutedEventArgs e)
    {
        if (sender is Button btn && btn.Tag is string tag && Enum.TryParse<HistoryTimeRange>(tag, out var range))
        {
            _selectedRange = range;
            UpdateSegmentButtonVisuals();
            if (_monitorService.LatestSnapshot is not null)
            {
                UpdateSnapshot(_monitorService.LatestSnapshot);
            }
        }
    }

    private void OnProcTabClick(object sender, RoutedEventArgs e)
    {
        if (sender is Button btn && btn.Tag is string tag)
        {
            _selectedProcTab = tag;
            UpdateSegmentButtonVisuals();
            if (_monitorService.LatestSnapshot is not null)
            {
                UpdateSnapshot(_monitorService.LatestSnapshot);
            }
        }
    }

    private void OnPinToggleClick(object sender, RoutedEventArgs e)
    {
        _isPinned = !_isPinned;
        PinBtn.Background = _isPinned
            ? new SolidColorBrush(Color.FromRgb(15, 98, 254))
            : (Brush)Resources["FlyPillBg"];
        PinBtn.Foreground = _isPinned
            ? Brushes.White
            : (Brush)Resources["FlyText"];
    }

    private void OnOpenTaskManagerClick(object sender, RoutedEventArgs e)
    {
        try
        {
            Process.Start(new ProcessStartInfo("taskmgr.exe") { UseShellExecute = true });
        }
        catch { }
    }

    private void OnOpenSettingsClick(object sender, RoutedEventArgs e)
    {
        HideFlyout();
        OpenSettingsRequested?.Invoke();
    }

    private void UpdateSegmentButtonVisuals()
    {
        var activeBg = new SolidColorBrush(Color.FromRgb(15, 98, 254));
        var activeFg = Brushes.White;
        var idleBg = Brushes.Transparent;
        var idleFg = (Brush)Resources["FlySubText"];

        SetSeg(Range60sBtn, _selectedRange == HistoryTimeRange.Seconds60, activeBg, activeFg, idleBg, idleFg);
        SetSeg(Range5mBtn, _selectedRange == HistoryTimeRange.Minutes5, activeBg, activeFg, idleBg, idleFg);
        SetSeg(Range30mBtn, _selectedRange == HistoryTimeRange.Minutes30, activeBg, activeFg, idleBg, idleFg);
        SetSeg(Range24hBtn, _selectedRange == HistoryTimeRange.Hours24, activeBg, activeFg, idleBg, idleFg);

        SetSeg(ProcCpuTabBtn, _selectedProcTab == "Cpu", activeBg, activeFg, idleBg, idleFg);
        SetSeg(ProcRamTabBtn, _selectedProcTab == "Ram", activeBg, activeFg, idleBg, idleFg);
        SetSeg(ProcDiskTabBtn, _selectedProcTab == "Disk", activeBg, activeFg, idleBg, idleFg);
    }

    private static void SetSeg(Button btn, bool active, Brush aBg, Brush aFg, Brush iBg, Brush iFg)
    {
        btn.Background = active ? aBg : iBg;
        btn.Foreground = active ? aFg : iFg;
    }

    private static Color ParseColor(string hex)
    {
        try
        {
            return (Color)ColorConverter.ConvertFromString(hex);
        }
        catch
        {
            return Color.FromRgb(16, 185, 129);
        }
    }

    private static SolidColorBrush BrushFromHex(string hex) => new(ParseColor(hex));

    private sealed record ProcessRowVm(string DisplayName, string CpuText, string RamText, string DiskText, Brush CpuBrush);

    private sealed class ChartVisual
    {
        private readonly Canvas _canvas;
        private readonly Polygon _area;
        private readonly Polyline _line;

        public ChartVisual(Canvas canvas)
        {
            _canvas = canvas;
            _area = new Polygon { StrokeThickness = 0 };
            _line = new Polyline { StrokeLineJoin = PenLineJoin.Round };
            _canvas.Children.Add(_area);
            _canvas.Children.Add(_line);
        }

        public void Render(PerfHistoryPoint[] points, Func<PerfHistoryPoint, float> selector, float maxScale, Color color)
        {
            double w = _canvas.ActualWidth > 10 ? _canvas.ActualWidth : 180;
            double h = _canvas.ActualHeight > 10 ? _canvas.ActualHeight : _canvas.Height;
            if (points.Length < 2)
            {
                _line.Points.Clear();
                _area.Points.Clear();
                return;
            }

            // A whole-pixel stroke needs a half-pixel center when its width is odd.
            double scale = VisualTreeHelper.GetDpi(_canvas).DpiScaleY;
            int strokePixels = (int)Math.Round(1.6 * scale);
            double offset = (strokePixels % 2) * 0.5;
            _line.StrokeThickness = strokePixels / scale;
            var linePts = new PointCollection(points.Length);
            var areaPts = new PointCollection(points.Length + 2) { new Point(0, h) };

            for (int i = 0; i < points.Length; i++)
            {
                float v = selector(points[i]);
                double norm = Math.Clamp(v / maxScale, 0.0, 1.0);
                double x = (w * i) / (points.Length - 1);
                double y = h - 2 - (norm * (h - 5));
                var pt = new Point(x, (Math.Round(y * scale - offset) + offset) / scale);
                linePts.Add(pt);
                areaPts.Add(pt);
            }

            areaPts.Add(new Point(w, h));

            _line.Stroke = new SolidColorBrush(color);
            _area.Fill = new SolidColorBrush(Color.FromArgb(46, color.R, color.G, color.B));
            _line.Points = linePts;
            _area.Points = areaPts;
        }
    }
}
