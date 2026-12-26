using System.Windows;
using System.Windows.Media;
using MinimalAD.Core.Configuration;
using MinimalAD.Core.Performance;
using MinimalAD.UI.Localization;
using MinimalAD.UI.Performance;

namespace MinimalAD.UI;

/// <summary>The live part of the overview: gauges and chart. It only works while the overview can be seen.</summary>
public partial class MainWindow
{
    private const string NoValue = "--";
    private bool _overviewLive;

    private void InitializeOverview()
    {
        // Also covers a hidden window and another selected tab.
        OverviewContent.IsVisibleChanged += (_, _) => SetOverviewLive(OverviewContent.IsVisible);
        Closed += (_, _) => SetOverviewLive(false);
    }

    private void SetOverviewLive(bool live)
    {
        if (_overviewLive == live)
        {
            return;
        }
        _overviewLive = live;
        if (live)
        {
            _perfService.SnapshotUpdated += OnOverviewSnapshot;
            ShowOverviewPerformance();
        }
        else
        {
            _perfService.SnapshotUpdated -= OnOverviewSnapshot;
        }
        _perfService.OverviewOpen = live;
    }

    // Raised on the sampling thread.
    private void OnOverviewSnapshot(PerformanceSnapshot snap) => Dispatcher.BeginInvoke(ShowOverviewPerformance);

    private void ShowOverviewPerformance()
    {
        if (!_overviewLive)
        {
            return;
        }
        // Without the monitor the last values would stay on screen as if they were current.
        var snap = _perfService.IsRunning ? _perfService.LatestSnapshot : null;
        MonitorOffText.Visibility = _perfService.IsRunning ? Visibility.Collapsed : Visibility.Visible;
        var config = _perfService.GetConfigSnapshot();

        ShowGauge(CpuGauge, CpuGaugeText, snap?.CpuPercent, config);
        CpuValueText.Text = snap?.CpuFrequencyMhz is { } mhz ? $"{mhz / 1000:0.00} GHz" : NoValue;
        CpuDetailText.Text = Temperature(snap?.CpuTemperatureC) ?? LocalizationManager.Get("OverviewNoTemperature");

        ShowGauge(RamGauge, RamGaugeText, snap?.RamPercent, config);
        RamValueText.Text = snap is null ? NoValue : $"{snap.RamUsedGb:0.0} GB";
        RamDetailText.Text = snap is null ? NoValue : LocalizationManager.Format("OverviewRamTotalFmt", snap.RamTotalGb);

        ShowGauge(GpuGauge, GpuGaugeText, snap?.GpuPercent, config);
        GpuValueText.Text = Temperature(snap?.GpuTemperatureC) ?? NoValue;
        GpuDetailText.Text = snap is { GpuVramUsedMb: { } used, GpuVramTotalMb: { } total } ? $"{used:0} / {total:0} MB" : NoValue;

        CpuLegendText.Text = snap is null ? "CPU" : $"CPU {snap.CpuPercent:0}%";
        DefenderLegendText.Text = snap is null ? "Defender" : $"Defender {snap.DefenderCpuPercent:0.0}%";
        IoText.Text = snap is null
            ? ""
            : $"SSD R {Rate(snap.DiskReadBytesPerSec)} / W {Rate(snap.DiskWriteBytesPerSec)}   •   " +
              $"NET ↓ {Rate(snap.NetDownloadBytesPerSec)} / ↑ {Rate(snap.NetUploadBytesPerSec)}";
        DefenderLiveText.Text = snap is null || !snap.DefenderProcessFound
            ? ""
            : LocalizationManager.Format("OverviewDefenderLiveFmt", snap.DefenderCpuPercent, snap.DefenderMemoryMb);
        DefenderLiveText.Visibility = DefenderLiveText.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        SelfMemoryText.Text = snap is null ? "" : $"{snap.MinimalAdUiMemoryMb:0.0} MB RAM";

        OverviewChart.SetPoints(snap is null
            ? Array.Empty<PerfHistoryPoint>()
            : _perfService.History.GetHistory(HistoryTimeRange.Seconds60));
    }

    private static string Rate(double bytesPerSec) => MetricColorRules.FormatBytesPerSec(bytesPerSec);

    private static string? Temperature(double? celsius) => celsius is { } value ? $"{value:0}°C" : null;

    private static void ShowGauge(RingGauge gauge, System.Windows.Controls.TextBlock text, double? percent, PerformanceMonitorConfig config)
    {
        text.Text = percent is { } value ? $"{value:0}%" : NoValue;
        gauge.Value = percent ?? 0;
        gauge.Fill = (System.Windows.Media.Brush?)new BrushConverter().ConvertFromInvariantString(
            MetricColorRules.GetGeneralColorHex(percent ?? 0, config));
    }

    private void OnAnalyzeDiskClick(object sender, RoutedEventArgs e) => MainTabControl.SelectedItem = DiskUsageTab;
}
