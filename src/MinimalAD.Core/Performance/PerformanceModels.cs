using MinimalAD.Core.Configuration;

namespace MinimalAD.Core.Performance;

public enum HistoryTimeRange
{
    Seconds60 = 0,
    Minutes5 = 1,
    Minutes30 = 2,
    Hours24 = 3
}

public enum DefenderRunningMode
{
    Unknown = 0,
    Active = 1,
    Passive = 2,
    Disabled = 3
}

/// <summary>
/// Compact value-type sample stored in fixed-size ring buffers (48 bytes, zero GC overhead).
/// </summary>
public readonly struct PerfHistoryPoint
{
    public long TimestampUtcTicks { get; init; }
    public float CpuPercent { get; init; }
    public float RamPercent { get; init; }
    public float GpuPercent { get; init; } // -1f when N/A
    public float DefenderCpuPercent { get; init; }
    public float MinimalAdCpuPercent { get; init; }
    public float DiskReadMBps { get; init; }
    public float DiskWriteMBps { get; init; }
    public float NetDownKBps { get; init; }
    public float NetUpKBps { get; init; }
}

public sealed record ProcessMetricEntry(
    int Pid,
    string Name,
    double CpuPercent,
    double MemoryMb,
    double DiskReadBytesPerSec,
    double DiskWriteBytesPerSec,
    bool IsDevTool)
{
    public double TotalDiskBytesPerSec => DiskReadBytesPerSec + DiskWriteBytesPerSec;
}

public sealed record DefenderSpikeIncident(
    DateTimeOffset StartedUtc,
    DateTimeOffset EndedUtc,
    double DurationSeconds,
    double PeakCpuPercent,
    double AvgCpuPercent,
    IReadOnlyList<string> TopProcesses,
    IReadOnlyList<string> CorrelatedDevProcesses);

public sealed class PerformanceSnapshot
{
    public DateTimeOffset CapturedUtc { get; init; }

    // CPU
    public double CpuPercent { get; init; }
    public double? CpuFrequencyMhz { get; init; }
    public double? CpuTemperatureC { get; init; }
    public float[] PerCoreCpuPercent { get; init; } = Array.Empty<float>();

    // RAM
    public double RamPercent { get; init; }
    public double RamUsedGb { get; init; }
    public double RamTotalGb { get; init; }

    // GPU (null => N/A)
    public string GpuName { get; init; } = "N/A";
    public double? GpuPercent { get; init; }
    public double? GpuTemperatureC { get; init; }
    public double? GpuVramPercent { get; init; }
    public double? GpuVramUsedMb { get; init; }
    public double? GpuVramTotalMb { get; init; }

    // SSD / Disk
    public double DiskReadBytesPerSec { get; init; }
    public double DiskWriteBytesPerSec { get; init; }
    public double? SsdTemperatureC { get; init; }

    // Network
    public double NetDownloadBytesPerSec { get; init; }
    public double NetUploadBytesPerSec { get; init; }

    // Microsoft Defender (MsMpEng.exe)
    public bool DefenderProcessFound { get; init; }
    public double DefenderCpuPercent { get; init; }
    public double DefenderMemoryMb { get; init; }
    public double DefenderDiskReadBytesPerSec { get; init; }
    public double DefenderDiskWriteBytesPerSec { get; init; }
    public double Defender24hAvgCpu { get; init; }
    public double Defender24hPeakCpu { get; init; }
    public DefenderRunningMode DefenderMode { get; init; } = DefenderRunningMode.Unknown;
    public bool? DefenderRealTimeProtectionEnabled { get; init; }

    // MinimalAD self (UI + Service)
    public double MinimalAdCpuPercent { get; init; }
    public double MinimalAdMemoryMb { get; init; }
    public double MinimalAdUiCpuPercent { get; init; }
    public double MinimalAdUiMemoryMb { get; init; }
    public double MinimalAdServiceCpuPercent { get; init; }
    public double MinimalAdServiceMemoryMb { get; init; }

    // Process Rankings (populated when Detail Panel is open or during Defender spike)
    public IReadOnlyList<ProcessMetricEntry> TopCpuProcesses { get; init; } = Array.Empty<ProcessMetricEntry>();
    public IReadOnlyList<ProcessMetricEntry> TopMemoryProcesses { get; init; } = Array.Empty<ProcessMetricEntry>();
    public IReadOnlyList<ProcessMetricEntry> TopDiskProcesses { get; init; } = Array.Empty<ProcessMetricEntry>();

    public PerfHistoryPoint ToHistoryPoint() => new()
    {
        TimestampUtcTicks = CapturedUtc.UtcTicks,
        CpuPercent = (float)CpuPercent,
        RamPercent = (float)RamPercent,
        GpuPercent = GpuPercent.HasValue ? (float)GpuPercent.Value : -1f,
        DefenderCpuPercent = (float)DefenderCpuPercent,
        MinimalAdCpuPercent = (float)MinimalAdCpuPercent,
        DiskReadMBps = (float)(DiskReadBytesPerSec / (1024.0 * 1024.0)),
        DiskWriteMBps = (float)(DiskWriteBytesPerSec / (1024.0 * 1024.0)),
        NetDownKBps = (float)(NetDownloadBytesPerSec / 1024.0),
        NetUpKBps = (float)(NetUploadBytesPerSec / 1024.0)
    };
}

public static class MetricColorRules
{
    /// <summary>
    /// General resource thresholds:
    /// Green: 0-49%, Yellow: 50-69%, Orange: 70-89%, Red: 90-100%.
    /// </summary>
    public static string GetGeneralColorHex(double percent, PerformanceMonitorConfig config)
    {
        if (percent >= 90.0) return config.ColorCritical;
        if (percent >= 70.0) return config.ColorHigh;
        if (percent >= 50.0) return config.ColorMedium;
        return config.ColorLow;
    }

    /// <summary>
    /// Independent Microsoft Defender CPU thresholds:
    /// Green: &lt;5%, Yellow: 5-15%, Orange: 15-30%, Red: &gt;=30%.
    /// </summary>
    public static string GetDefenderColorHex(double cpuPercent, PerformanceMonitorConfig config)
    {
        if (cpuPercent >= 30.0) return config.ColorCritical;
        if (cpuPercent >= 15.0) return config.ColorHigh;
        if (cpuPercent >= 5.0) return config.ColorMedium;
        return config.ColorLow;
    }

    public static string FormatBytesPerSec(double bytesPerSec)
    {
        if (bytesPerSec < 0) return "N/A";
        if (bytesPerSec >= 1024.0 * 1024.0 * 1024.0)
            return $"{bytesPerSec / (1024.0 * 1024.0 * 1024.0):0.0}GB/s";
        if (bytesPerSec >= 1024.0 * 1024.0)
            return $"{bytesPerSec / (1024.0 * 1024.0):0.0}MB/s";
        if (bytesPerSec >= 1024.0)
            return $"{bytesPerSec / 1024.0:0}KB/s";
        return $"{bytesPerSec:0}B/s";
    }

    public static string FormatCompactSpeed(double bytesPerSec)
    {
        if (bytesPerSec < 0) return "N/A";
        if (bytesPerSec >= 1024.0 * 1024.0 * 1024.0)
            return $"{bytesPerSec / (1024.0 * 1024.0 * 1024.0):0.0}G";
        if (bytesPerSec >= 1024.0 * 1024.0)
            return $"{bytesPerSec / (1024.0 * 1024.0):0.0}M";
        if (bytesPerSec >= 1024.0)
            return $"{bytesPerSec / 1024.0:0}K";
        return $"{bytesPerSec:0}B";
    }
}
