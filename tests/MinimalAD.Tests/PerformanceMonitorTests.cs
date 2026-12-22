using MinimalAD.Core.Configuration;
using MinimalAD.Core.Performance;
using Xunit;

namespace MinimalAD.Tests;

public sealed class PerformanceMonitorTests : IDisposable
{
    private readonly string _tempDir;

    public PerformanceMonitorTests()
    {
        _tempDir = Path.Combine(Path.GetTempPath(), $"MinimalAD.PerfTests.{Guid.NewGuid():N}");
        Directory.CreateDirectory(_tempDir);
    }

    [Fact]
    public void DefaultConfig_ShowsOnlyCpuRamDef_AndNormalizesInvalidValues()
    {
        var cfg = PerformanceMonitorConfig.CreateDefault();
        Assert.True(cfg.Enabled);
        Assert.Equal(1000, cfg.RefreshIntervalMs);
        Assert.Equal(30.0, cfg.DefenderAlertCpuThreshold);
        Assert.Equal(10, cfg.DefenderAlertDurationSeconds);
        Assert.Equal(new[] { PerfMetricKind.Cpu, PerfMetricKind.Ram, PerfMetricKind.Def }, cfg.GetOrderedEnabledMetrics());

        // Normalization of out-of-range settings
        cfg.RefreshIntervalMs = 250;
        cfg.HistoryRetentionHours = 99;
        cfg.ColorLow = "invalid";
        cfg.Normalize();
        Assert.Equal(500, cfg.RefreshIntervalMs);
        Assert.Equal(24, cfg.HistoryRetentionHours);
        Assert.Equal("#10B981", cfg.ColorLow);
    }

    [Fact]
    public void MetricColorRules_ApplySeparateThresholds_ForGeneralAndDefender()
    {
        var cfg = PerformanceMonitorConfig.CreateDefault();

        // General metrics: 0-49 Green, 50-69 Yellow, 70-89 Orange, 90-100 Red
        Assert.Equal(cfg.ColorLow, MetricColorRules.GetGeneralColorHex(0, cfg));
        Assert.Equal(cfg.ColorLow, MetricColorRules.GetGeneralColorHex(49.9, cfg));
        Assert.Equal(cfg.ColorMedium, MetricColorRules.GetGeneralColorHex(50, cfg));
        Assert.Equal(cfg.ColorMedium, MetricColorRules.GetGeneralColorHex(69.9, cfg));
        Assert.Equal(cfg.ColorHigh, MetricColorRules.GetGeneralColorHex(70, cfg));
        Assert.Equal(cfg.ColorHigh, MetricColorRules.GetGeneralColorHex(89.9, cfg));
        Assert.Equal(cfg.ColorCritical, MetricColorRules.GetGeneralColorHex(90, cfg));
        Assert.Equal(cfg.ColorCritical, MetricColorRules.GetGeneralColorHex(100, cfg));

        // Defender CPU: <5 Green, 5-15 Yellow, 15-30 Orange, >=30 Red
        Assert.Equal(cfg.ColorLow, MetricColorRules.GetDefenderColorHex(0, cfg));
        Assert.Equal(cfg.ColorLow, MetricColorRules.GetDefenderColorHex(4.9, cfg));
        Assert.Equal(cfg.ColorMedium, MetricColorRules.GetDefenderColorHex(5.0, cfg));
        Assert.Equal(cfg.ColorMedium, MetricColorRules.GetDefenderColorHex(14.9, cfg));
        Assert.Equal(cfg.ColorHigh, MetricColorRules.GetDefenderColorHex(15.0, cfg));
        Assert.Equal(cfg.ColorHigh, MetricColorRules.GetDefenderColorHex(29.9, cfg));
        Assert.Equal(cfg.ColorCritical, MetricColorRules.GetDefenderColorHex(30.0, cfg));
        Assert.Equal(cfg.ColorCritical, MetricColorRules.GetDefenderColorHex(85.0, cfg));
    }

    [Fact]
    public void RingBuffer_OverwritesOldestAndCopiesInChronologicalOrder()
    {
        var rb = new RingBuffer<int>(4);
        for (int i = 1; i <= 6; i++)
        {
            rb.Push(i);
        }

        Assert.Equal(4, rb.Count);
        var arr = rb.ToArray();
        Assert.Equal(new[] { 3, 4, 5, 6 }, arr);

        Span<int> last2 = stackalloc int[2];
        int copied = rb.CopyRecentTo(last2);
        Assert.Equal(2, copied);
        Assert.Equal(5, last2[0]);
        Assert.Equal(6, last2[1]);
    }

    [Fact]
    public void MultiTierHistoryStore_Tracks24hDefenderStats_AndExportsCsv()
    {
        var store = new MultiTierHistoryStore { RetentionHours = 24 };
        var baseTime = DateTimeOffset.UtcNow.AddMinutes(-2);

        for (int i = 0; i < 75; i++)
        {
            var pt = new PerfHistoryPoint
            {
                TimestampUtcTicks = baseTime.AddSeconds(i).UtcTicks,
                CpuPercent = 20 + (i % 10),
                RamPercent = 55,
                GpuPercent = -1f, // N/A
                DefenderCpuPercent = i == 30 ? 42.5f : 2.0f,
                MinimalAdCpuPercent = 0.05f,
                DiskReadMBps = 1.2f,
                DiskWriteMBps = 0.5f,
                NetDownKBps = 120f,
                NetUpKBps = 15f
            };
            store.AddSample(in pt);
        }

        var (avg24h, peak24h) = store.GetDefender24hStats();
        Assert.True(avg24h > 0 && avg24h < 42.5);
        Assert.Equal(42.5, peak24h, precision: 1);

        string csvPath = Path.Combine(_tempDir, "history.csv");
        store.ExportCsv(csvPath, HistoryTimeRange.Minutes5);
        Assert.True(File.Exists(csvPath));

        var lines = File.ReadAllLines(csvPath);
        Assert.True(lines.Length > 10);
        Assert.StartsWith("TimestampUtc,CpuPercent,RamPercent,GpuPercent,DefenderCpuPercent", lines[0]);
        Assert.Contains(",N/A,", lines[1]); // GPU N/A rendered honestly
    }

    [Fact]
    public void DefenderSpikeTracker_TriggersAfterSustainedDuration_AndCorrelatesDevProcesses()
    {
        string logPath = Path.Combine(_tempDir, "spikes.jsonl");
        var tracker = new DefenderSpikeTracker(logPath);
        var cfg = PerformanceMonitorConfig.CreateDefault();
        cfg.DefenderAlertCpuThreshold = 30.0;
        cfg.DefenderAlertDurationSeconds = 10;
        cfg.DefenderAlertCooldownSeconds = 60;

        var topProcs = new List<ProcessMetricEntry>
        {
            new(100, "MsMpEng.exe", 45.2, 320, 1024 * 1024, 0, false),
            new(200, "MSBuild.exe", 28.4, 210, 0, 512 * 1024, true),
            new(300, "devenv.exe", 12.1, 1450, 0, 0, true),
            new(400, "dotnet.exe", 8.5, 180, 0, 0, true)
        };

        var start = DateTimeOffset.UtcNow;
        DefenderSpikeIncident? fired = null;
        for (int sec = 0; sec <= 11; sec++)
        {
            var res = tracker.Evaluate(start.AddSeconds(sec), 38.0 + (sec == 5 ? 7.2 : 0), topProcs, cfg);
            if (res is not null)
            {
                fired = res;
            }
        }

        Assert.NotNull(fired);
        Assert.True(fired!.DurationSeconds >= 10.0);
        Assert.Equal(45.2, fired.PeakCpuPercent, precision: 1);
        Assert.Contains("MSBuild.exe", fired.CorrelatedDevProcesses);
        Assert.Contains("devenv.exe", fired.CorrelatedDevProcesses);
        Assert.Contains("dotnet.exe", fired.CorrelatedDevProcesses);
        Assert.True(File.Exists(logPath));

        // Reload from disk to verify persistence
        var reloaded = new DefenderSpikeTracker(logPath);
        Assert.Single(reloaded.GetRecentIncidents());
    }

    [Fact]
    public async Task SystemMetricsCollector_ReadsRealSystemMetrics_WithoutAdminOrService()
    {
        using var service = new PerformanceMonitorService(
            PerformanceMonitorConfig.CreateDefault(),
            Path.Combine(_tempDir, "live-spikes.jsonl"));

        service.DetailPanelOpen = true;
        await Task.Delay(350);
        var snap = service.SampleOnce();

        Assert.InRange(snap.CpuPercent, 0.0, 100.0);
        Assert.True(snap.RamTotalGb > 1.0, $"Expected >1 GB RAM, got {snap.RamTotalGb}");
        Assert.InRange(snap.RamPercent, 1.0, 100.0);
        Assert.Equal(Environment.ProcessorCount, snap.PerCoreCpuPercent.Length);
        Assert.NotEmpty(snap.TopCpuProcesses);
        Assert.NotEmpty(snap.TopMemoryProcesses);
        Assert.True(snap.MinimalAdMemoryMb >= 0);
        // Never returns negative speeds
        Assert.True(snap.DiskReadBytesPerSec >= 0);
        Assert.True(snap.DiskWriteBytesPerSec >= 0);
        Assert.True(snap.NetDownloadBytesPerSec >= 0);
        Assert.True(snap.NetUploadBytesPerSec >= 0);
    }

    public void Dispose()
    {
        try
        {
            if (Directory.Exists(_tempDir))
            {
                Directory.Delete(_tempDir, recursive: true);
            }
        }
        catch { }
    }
}
