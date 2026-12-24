using System.Collections.ObjectModel;
using System.ComponentModel;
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
using MinimalAD.UI.Services;
using MinimalAD.UI.Themes;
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
    private ResourceDictionary? _palette;
    private HistoryTimeRange _selectedRange = HistoryTimeRange.Seconds60;
    private string _selectedProcTab = "Cpu";
    private bool _isPinned;
    private DateTime _lastClosedUtc = DateTime.MinValue;

    // Reusable per-core UI bars (avoid recreating controls every second!)
    private readonly List<(TextBlock PctText, Border FillBar, Border Track)> _coreBars = new();
    private readonly ObservableCollection<ProcessRowVm> _topProcessRows = new();
    private static readonly Dictionary<string, SolidColorBrush> BrushCache = new(StringComparer.OrdinalIgnoreCase);

    // Reusable chart polylines/polygons (zero visual tree churn!)
    private readonly ChartVisual _cpuChart;
    private readonly ChartVisual _ramChart;
    private readonly ChartVisual _gpuChart;
    private readonly ChartVisual _defChart;

    public PerformanceFlyoutWindow(PerformanceMonitorService monitorService)
    {
        InitializeComponent();
        _monitorService = monitorService;
        TopProcessesList.ItemsSource = _topProcessRows;

        _cpuChart = new ChartVisual(CpuChartCanvas);
        _ramChart = new ChartVisual(RamChartCanvas);
        _gpuChart = new ChartVisual(GpuChartCanvas);
        _defChart = new ChartVisual(DefChartCanvas);

        InitializePerCoreGrid(_monitorService.LogicalCoreCount);
        ApplyTheme();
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

        ThemeManager.ThemeChanged += _ => ApplyTheme();
        MemorySaver.Attach(this);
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

        ApplyWindowCorners();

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

    /// <summary>
    /// Follows the application theme unless the performance monitor explicitly overrides it with Light or Dark.
    /// </summary>
    private AppTheme ResolveTheme() => _monitorService.GetConfigSnapshot().ThemeMode switch
    {
        PerfThemeMode.Light => AppTheme.Light,
        PerfThemeMode.Dark => AppTheme.Dark,
        _ => ThemeManager.CurrentTheme
    };

    public void ApplyTheme()
    {
        var palette = ThemeManager.LoadPalette(ResolveTheme());
        Resources.MergedDictionaries.Add(palette);
        if (_palette is not null)
        {
            Resources.MergedDictionaries.Remove(_palette);
        }
        _palette = palette;
        ApplyWindowCorners();
    }

    private void ApplyWindowCorners()
    {
        TaskbarWin32.ApplyFluentRoundedCorners(new WindowInteropHelper(this).Handle, ResolveTheme() == AppTheme.Dark);
    }

    public void UpdateSnapshot(PerformanceSnapshot snap)
    {
        if (!IsVisible) return;

        var cfg = _monitorService.GetConfigSnapshot();
        HeaderSubText.Text = $"{snap.CapturedUtc.ToLocalTime():HH:mm:ss} • {cfg.RefreshIntervalMs}ms";

        // 1. CPU Header & Per-Core Grid
        string freqText = snap.CpuFrequencyMhz.HasValue ? $"{snap.CpuFrequencyMhz.Value / 1000.0:0.00} GHz" : "N/A";
        string cpuTempText = snap.CpuTemperatureC.HasValue ? $"{snap.CpuTemperatureC.Value:0.#}°C" : "N/A";
        CpuDetailText.Text = $"{freqText}  •  {cpuTempText}";
        CpuPctText.Text = $"{snap.CpuPercent:0.0}%";
        CpuPctText.Foreground = BrushFromHex(MetricColorRules.GetGeneralColorHex(snap.CpuPercent, cfg));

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
            : (Brush)FindResource("FlySubText");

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

        // 8. Top 10 Processes (update existing row VMs in-place so WPF reuses visual containers)
        var list = _selectedProcTab switch
        {
            "Ram" => snap.TopMemoryProcesses,
            "Disk" => snap.TopDiskProcesses,
            _ => snap.TopCpuProcesses
        };

        while (_topProcessRows.Count > list.Count)
        {
            _topProcessRows.RemoveAt(_topProcessRows.Count - 1);
        }
        for (int i = 0; i < list.Count; i++)
        {
            var p = list[i];
            string displayName = p.IsDevTool ? $"{p.Name} [DEV]" : p.Name;
            string cpuText = $"{p.CpuPercent:0.0}%";
            string ramText = $"{p.MemoryMb:0.0} MB";
            string diskText = p.TotalDiskBytesPerSec > 0 ? MetricColorRules.FormatCompactSpeed(p.TotalDiskBytesPerSec) + "/s" : "0";
            Brush cpuBrush = BrushFromHex(p.Name.Equals("MsMpEng.exe", StringComparison.OrdinalIgnoreCase)
                ? MetricColorRules.GetDefenderColorHex(p.CpuPercent, cfg)
                : MetricColorRules.GetGeneralColorHex(p.CpuPercent, cfg));

            if (i < _topProcessRows.Count)
            {
                _topProcessRows[i].Update(displayName, cpuText, ramText, diskText, cpuBrush);
            }
            else
            {
                _topProcessRows.Add(new ProcessRowVm(displayName, cpuText, ramText, diskText, cpuBrush));
            }
        }
    }

    private void ApplyDefenderBadge(DefenderRunningMode mode, bool? rtp)
    {
        string rtpText = rtp.HasValue ? (rtp.Value ? "RTP On" : "RTP Off") : "RTP ?";
        DefModeBadgeText.Text = $"{mode} • {rtpText}";

        string kind = mode switch
        {
            DefenderRunningMode.Active => "Ok",
            DefenderRunningMode.Passive => "Info",
            DefenderRunningMode.Disabled => "Warn",
            _ => "Neutral"
        };
        DefModeBadge.SetResourceReference(Border.BackgroundProperty, $"Badge{kind}Bg");
        DefModeBadgeText.SetResourceReference(TextBlock.ForegroundProperty, $"Badge{kind}Fg");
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
                FontSize = 11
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
        PinBtn.SetResourceReference(BackgroundProperty, _isPinned ? "AccentPrimary" : "FlyPillBg");
        PinBtn.SetResourceReference(ForegroundProperty, _isPinned ? "OnAccent" : "FlyText");
        PinRotation.Angle = _isPinned ? -90 : 0;
    }

    private void OnCloseClick(object sender, RoutedEventArgs e) => HideFlyout();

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
        SetSeg(Range60sBtn, _selectedRange == HistoryTimeRange.Seconds60);
        SetSeg(Range5mBtn, _selectedRange == HistoryTimeRange.Minutes5);
        SetSeg(Range30mBtn, _selectedRange == HistoryTimeRange.Minutes30);
        SetSeg(Range24hBtn, _selectedRange == HistoryTimeRange.Hours24);

        SetSeg(ProcCpuTabBtn, _selectedProcTab == "Cpu");
        SetSeg(ProcRamTabBtn, _selectedProcTab == "Ram");
        SetSeg(ProcDiskTabBtn, _selectedProcTab == "Disk");
    }

    private static void SetSeg(Button btn, bool active)
    {
        if (active)
        {
            btn.SetResourceReference(BackgroundProperty, "AccentPrimary");
            btn.SetResourceReference(ForegroundProperty, "OnAccent");
        }
        else
        {
            // Fall back to the SegBtn style's idle brushes
            btn.ClearValue(BackgroundProperty);
            btn.ClearValue(ForegroundProperty);
        }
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

    private static SolidColorBrush BrushFromHex(string hex)
    {
        if (BrushCache.TryGetValue(hex, out var cached))
        {
            return cached;
        }
        if (BrushCache.Count > 64)
        {
            BrushCache.Clear();
        }
        var brush = new SolidColorBrush(ParseColor(hex));
        brush.Freeze();
        BrushCache[hex] = brush;
        return brush;
    }

    private sealed class ProcessRowVm : INotifyPropertyChanged
    {
        private static readonly PropertyChangedEventArgs DisplayNameArgs = new(nameof(DisplayName));
        private static readonly PropertyChangedEventArgs CpuTextArgs = new(nameof(CpuText));
        private static readonly PropertyChangedEventArgs RamTextArgs = new(nameof(RamText));
        private static readonly PropertyChangedEventArgs DiskTextArgs = new(nameof(DiskText));
        private static readonly PropertyChangedEventArgs CpuBrushArgs = new(nameof(CpuBrush));

        public event PropertyChangedEventHandler? PropertyChanged;

        public string DisplayName { get; private set; }
        public string CpuText { get; private set; }
        public string RamText { get; private set; }
        public string DiskText { get; private set; }
        public Brush CpuBrush { get; private set; }

        public ProcessRowVm(string displayName, string cpuText, string ramText, string diskText, Brush cpuBrush)
        {
            DisplayName = displayName;
            CpuText = cpuText;
            RamText = ramText;
            DiskText = diskText;
            CpuBrush = cpuBrush;
        }

        public void Update(string displayName, string cpuText, string ramText, string diskText, Brush cpuBrush)
        {
            if (!string.Equals(DisplayName, displayName, StringComparison.Ordinal))
            {
                DisplayName = displayName;
                PropertyChanged?.Invoke(this, DisplayNameArgs);
            }
            if (!string.Equals(CpuText, cpuText, StringComparison.Ordinal))
            {
                CpuText = cpuText;
                PropertyChanged?.Invoke(this, CpuTextArgs);
            }
            if (!string.Equals(RamText, ramText, StringComparison.Ordinal))
            {
                RamText = ramText;
                PropertyChanged?.Invoke(this, RamTextArgs);
            }
            if (!string.Equals(DiskText, diskText, StringComparison.Ordinal))
            {
                DiskText = diskText;
                PropertyChanged?.Invoke(this, DiskTextArgs);
            }
            if (!ReferenceEquals(CpuBrush, cpuBrush))
            {
                CpuBrush = cpuBrush;
                PropertyChanged?.Invoke(this, CpuBrushArgs);
            }
        }
    }

    private sealed class ChartVisual
    {
        private readonly Canvas _canvas;
        private readonly Polygon _area;
        private readonly Polyline _line;
        private Color _lastColor;
        private bool _hasColor;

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
                _line.Points = new PointCollection();
                _area.Points = new PointCollection();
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
            linePts.Freeze();
            areaPts.Freeze();

            if (!_hasColor || _lastColor != color)
            {
                var strokeBrush = new SolidColorBrush(color);
                strokeBrush.Freeze();
                var fillBrush = new LinearGradientBrush(
                    Color.FromArgb(72, color.R, color.G, color.B),
                    Color.FromArgb(8, color.R, color.G, color.B), 90);
                fillBrush.Freeze();
                _line.Stroke = strokeBrush;
                _area.Fill = fillBrush;
                _lastColor = color;
                _hasColor = true;
            }
            _line.Points = linePts;
            _area.Points = areaPts;
        }
    }
}
