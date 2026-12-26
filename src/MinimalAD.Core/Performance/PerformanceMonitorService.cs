using Microsoft.Win32;
using MinimalAD.Core.Configuration;

namespace MinimalAD.Core.Performance;

/// <summary>
/// Standalone background controller for Taskbar Performance Monitor.
/// Completely independent of MinimalAD.Service and antivirus scanning; runs cleanly
/// with standard user privileges, pauses during display-off/sleep, and keeps average CPU &lt; 0.1%.
/// </summary>
public sealed class PerformanceMonitorService : IDisposable
{
    private const string UserRunRegPath = @"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
    private const string UserRunValueName = "MinimalADMonitor";

    private readonly object _configLock = new();
    private readonly object _sampleLock = new();
    private readonly SystemMetricsCollector _collector;
    private readonly MultiTierHistoryStore _history;
    private readonly DefenderSpikeTracker _spikeTracker;

    private PerformanceMonitorConfig _config;
    private CancellationTokenSource? _cts;
    private Task? _loopTask;
    private volatile bool _detailPanelOpen;
    private volatile bool _overviewOpen;
    private volatile bool _isPausedForPower;
    private volatile bool _isRunning;
    private long _sampleCount;
    private PerformanceSnapshot? _latestSnapshot;
    private bool _disposed;

    public PerformanceMonitorService(PerformanceMonitorConfig? initialConfig = null, string? spikeLogPath = null)
    {
        _config = (initialConfig ?? PerformanceMonitorConfig.CreateDefault()).Clone();
        _config.Normalize();

        _collector = new SystemMetricsCollector();
        _history = new MultiTierHistoryStore { RetentionHours = _config.HistoryRetentionHours };
        _spikeTracker = new DefenderSpikeTracker(spikeLogPath);
    }

    public event Action<PerformanceSnapshot>? SnapshotUpdated;
    public event Action<DefenderSpikeIncident>? DefenderAlertRaised;
    public event Action<PerformanceMonitorConfig>? ConfigUpdated;

    public bool IsRunning => _isRunning;
    public bool IsPausedForPower => _isPausedForPower;
    public int LogicalCoreCount => _collector.LogicalCoreCount;
    public PerformanceSnapshot? LatestSnapshot => _latestSnapshot;
    public MultiTierHistoryStore History => _history;
    public DefenderSpikeTracker SpikeTracker => _spikeTracker;

    public bool DetailPanelOpen
    {
        get => _detailPanelOpen;
        set
        {
            bool changed = _detailPanelOpen != value;
            _detailPanelOpen = value;
            if (changed && value)
            {
                // Immediately refresh a rich snapshot when the user opens the detail panel
                _ = Task.Run(SampleOnceSafe);
            }
        }
    }

    /// <summary>While the overview is on screen, GPU, disk, network, CPU frequency and temperatures are sampled as well.</summary>
    public bool OverviewOpen
    {
        get => _overviewOpen;
        set
        {
            bool opened = value && !_overviewOpen;
            _overviewOpen = value;
            if (opened && _isRunning)
            {
                _ = Task.Run(SampleOnceSafe);
            }
        }
    }

    public PerformanceMonitorConfig GetConfigSnapshot()
    {
        lock (_configLock)
        {
            return _config.Clone();
        }
    }

    public void UpdateConfig(PerformanceMonitorConfig newConfig)
    {
        ArgumentNullException.ThrowIfNull(newConfig);
        PerformanceMonitorConfig cloned;
        bool intervalChanged;
        lock (_configLock)
        {
            int oldInterval = _config.RefreshIntervalMs;
            cloned = newConfig.Clone();
            cloned.Normalize();
            _config = cloned;
            _history.RetentionHours = cloned.HistoryRetentionHours;
            intervalChanged = oldInterval != cloned.RefreshIntervalMs;
        }

        ConfigUpdated?.Invoke(cloned.Clone());

        if (_isRunning && intervalChanged)
        {
            RestartLoop();
        }
    }

    public void SetPausedForPower(bool paused)
    {
        _isPausedForPower = paused;
    }

    public void Start()
    {
        if (_disposed || _isRunning) return;
        _isRunning = true;
        StartLoop();
    }

    public void Stop()
    {
        _isRunning = false;
        StopLoop();
    }

    private void RestartLoop()
    {
        StopLoop();
        if (_isRunning && !_disposed)
        {
            StartLoop();
        }
    }

    private void StartLoop()
    {
        _cts = new CancellationTokenSource();
        var token = _cts.Token;
        _loopTask = Task.Run(() => RunLoopAsync(token), token);
    }

    private void StopLoop()
    {
        try
        {
            _cts?.Cancel();
            _loopTask?.Wait(1500);
        }
        catch { }
        finally
        {
            _cts?.Dispose();
            _cts = null;
            _loopTask = null;
        }
    }

    private async Task RunLoopAsync(CancellationToken ct)
    {
        // Initial quick sample so UI displays real values immediately
        SampleOnceSafe();

        int intervalMs;
        lock (_configLock) intervalMs = _config.RefreshIntervalMs;
        using var timer = new PeriodicTimer(TimeSpan.FromMilliseconds(intervalMs));

        try
        {
            while (await timer.WaitForNextTickAsync(ct).ConfigureAwait(false))
            {
                if (_isPausedForPower)
                {
                    continue;
                }
                SampleOnceSafe();
            }
        }
        catch (OperationCanceledException)
        {
            // Normal shutdown
        }
    }

    /// <summary>
    /// Executes one sampling pass synchronously (used by the timer loop and unit/benchmark tests).
    /// </summary>
    public PerformanceSnapshot SampleOnce()
    {
        PerformanceSnapshot snap;
        DefenderSpikeIncident? alert;
        // Opening the flyout requests a sample independently of the timer.
        lock (_sampleLock)
        {
            ObjectDisposedException.ThrowIf(_disposed, this);
            snap = CollectSnapshot(out alert);
        }

        SnapshotUpdated?.Invoke(snap);
        if (alert is not null)
            DefenderAlertRaised?.Invoke(alert);
        return snap;
    }

    private PerformanceSnapshot CollectSnapshot(out DefenderSpikeIncident? alert)
    {
        PerformanceMonitorConfig cfg;
        lock (_configLock)
        {
            cfg = _config;
        }

        long tickIndex = Interlocked.Increment(ref _sampleCount);
        bool detailOpen = _detailPanelOpen;
        bool showsAll = detailOpen || _overviewOpen;
        bool needGpu = showsAll || cfg.EnabledMetrics.Contains(PerfMetricKind.Gpu);
        bool needDisk = showsAll || cfg.EnabledMetrics.Contains(PerfMetricKind.Ssd);
        bool needNet = showsAll || cfg.EnabledMetrics.Contains(PerfMetricKind.Net);
        bool needPerCore = showsAll;
        // During Defender spikes, sample process context every 5 ticks (avoid sorting 250 procs every single second)
        bool needTopProcs = detailOpen || (_spikeTracker.IsCurrentlyAboveThreshold && (tickIndex % 5 == 0));

        var (avg24h, peak24h) = _history.GetDefender24hStats();

        var snap = _collector.Sample(
            includePerCore: needPerCore,
            includeGpu: needGpu,
            includeDisk: needDisk,
            includeNetwork: needNet,
            includeTopProcesses: needTopProcs,
            defender24hAvg: avg24h,
            defender24hPeak: peak24h);

        // If Defender just crossed the alert threshold and we didn't capture processes yet, grab them on next tick
        var pt = snap.ToHistoryPoint();
        _history.AddSample(in pt);
        _latestSnapshot = snap;

        alert = _spikeTracker.Evaluate(snap.CapturedUtc, snap.DefenderCpuPercent, snap.TopCpuProcesses, cfg);
        return snap;
    }

    private void SampleOnceSafe()
    {
        try
        {
            if (!_disposed)
            {
                SampleOnce();
            }
        }
        catch
        {
            // Never crash background telemetry loop
        }
    }

    public static bool IsWindowsAutoStartEnabled()
    {
        try
        {
            using var key = Registry.CurrentUser.OpenSubKey(UserRunRegPath, writable: false);
            var val = key?.GetValue(UserRunValueName) as string;
            return !string.IsNullOrWhiteSpace(val);
        }
        catch
        {
            return false;
        }
    }

    public static bool SetWindowsAutoStart(bool enabled, string? executablePath = null)
    {
        try
        {
            using var key = Registry.CurrentUser.OpenSubKey(UserRunRegPath, writable: true)
                         ?? Registry.CurrentUser.CreateSubKey(UserRunRegPath);
            if (key is null) return false;

            if (enabled)
            {
                string exe = executablePath ?? Environment.ProcessPath ?? string.Empty;
                if (string.IsNullOrWhiteSpace(exe)) return false;
                key.SetValue(UserRunValueName, $"\"{exe}\" --minimized --no-auto-install", RegistryValueKind.String);
            }
            else
            {
                key.DeleteValue(UserRunValueName, throwOnMissingValue: false);
            }
            return true;
        }
        catch
        {
            return false;
        }
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        Stop();
        lock (_sampleLock) _collector.Dispose();
    }
}
