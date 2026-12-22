using System.Collections.Concurrent;
using System.Diagnostics;
using MinimalAD.Core.Caching;
using MinimalAD.Core.Configuration;
using MinimalAD.Core.Engine;
using MinimalAD.Core.Ipc;
using MinimalAD.Core.Protection;

namespace MinimalAD.Service;

/// <summary>
/// Central runtime coordinator hosted by the MinimalAD Windows Service.
/// Designed for < 0.1% idle CPU: purely event-driven file monitoring, no spin loops,
/// and low-frequency background signature checks.
/// </summary>
public sealed class AntivirusRuntime : IDisposable
{
    private const int MaxRecentEvents = 100;
    private readonly ConcurrentQueue<ScanResult> _recentEvents = new();
    private readonly object _cpuLock = new();
    private TimeSpan _lastCpuTime;
    private DateTimeOffset _lastCpuSampleUtc;
    private double _lastCpuPercent;

    public AntivirusRuntime(string? dataRoot = null)
    {
        DataRoot = dataRoot ?? MinimalAdPaths.GetDefaultDataRoot();
        SignaturesDir = MinimalAdPaths.GetSignaturesDir(DataRoot);
        QuarantineDir = MinimalAdPaths.GetQuarantineDir(DataRoot);
        EnsureSeedSignatures();

        ConfigStore = new ConfigStore(MinimalAdPaths.GetConfigPath(DataRoot));
        var config = ConfigStore.Load();

        ScanCache = new FileScanCache(MinimalAdPaths.GetScanCachePath(DataRoot), config.MaxScanCacheEntries);
        Engine = new CompositeAntivirusEngine(ConfigStore, ScanCache, SignaturesDir);
        QuarantineManager = new QuarantineManager(QuarantineDir);
        SignatureUpdater = new SignatureUpdater(SignaturesDir, ConfigStore, Engine);
        RealTimeMonitor = new RealTimeMonitor(ConfigStore, Engine, QuarantineManager);

        RealTimeMonitor.FileScanned += RecordEvent;
        RealTimeMonitor.ThreatDetected += args => RecordEvent(args.Result);

        using var proc = Process.GetCurrentProcess();
        _lastCpuTime = proc.TotalProcessorTime;
        _lastCpuSampleUtc = DateTimeOffset.UtcNow;
    }

    public string DataRoot { get; }
    public string SignaturesDir { get; }
    public string QuarantineDir { get; }
    public ConfigStore ConfigStore { get; }
    public FileScanCache ScanCache { get; }
    public CompositeAntivirusEngine Engine { get; }
    public QuarantineManager QuarantineManager { get; }
    public SignatureUpdater SignatureUpdater { get; }
    public RealTimeMonitor RealTimeMonitor { get; }

    public void StartProtection()
    {
        RealTimeMonitor.Start();
    }

    public void StopProtection()
    {
        RealTimeMonitor.Stop();
        ScanCache.Save();
    }

    public void RecordEvent(ScanResult result)
    {
        // Only retain meaningful events (avoid flooding UI with skipped dev artifacts)
        if (result.Verdict == ScanVerdict.Skipped && result.EngineName == "DevOptimizationFilter")
        {
            return;
        }

        _recentEvents.Enqueue(result);
        while (_recentEvents.Count > MaxRecentEvents)
        {
            _recentEvents.TryDequeue(out _);
        }
    }

    public ServiceTelemetrySnapshot CaptureTelemetry()
    {
        using var proc = Process.GetCurrentProcess();
        double cpuPercent = SampleCpuPercent(proc);
        double workingSetMb = proc.WorkingSet64 / (1024.0 * 1024.0);
        double privateMemMb = proc.PrivateMemorySize64 / (1024.0 * 1024.0);

        return new ServiceTelemetrySnapshot(
            ServiceConnected: true,
            RealTimeProtectionRunning: RealTimeMonitor.IsRunning,
            ActiveEngine: Engine.ActiveEngineDescription,
            ExternalClamAvAvailable: Engine.IsExternalClamAvAvailable,
            DatabaseInfo: Engine.GetDatabaseInfo(),
            TotalFilesScanned: Engine.TotalFilesScanned,
            TotalThreatsDetected: Engine.TotalThreatsDetected,
            TotalDevOptimizationSkipped: Engine.TotalDevOptimizationSkipped,
            ScanCacheCount: ScanCache.Count,
            ScanCacheHits: ScanCache.CacheHits,
            ScanCacheMisses: ScanCache.CacheMisses,
            QuarantineCount: QuarantineManager.ListItems().Count,
            ServiceCpuPercent: Math.Round(cpuPercent, 3),
            ServiceWorkingSetMb: Math.Round(workingSetMb, 2),
            ServicePrivateMemoryMb: Math.Round(privateMemMb, 2),
            ActiveWatchedDirectories: RealTimeMonitor.ActiveWatchedDirectories,
            RecentEvents: _recentEvents.Reverse().Take(50).ToArray());
    }

    private double SampleCpuPercent(Process proc)
    {
        lock (_cpuLock)
        {
            var now = DateTimeOffset.UtcNow;
            var elapsedMs = (now - _lastCpuSampleUtc).TotalMilliseconds;
            if (elapsedMs < 250)
            {
                return _lastCpuPercent;
            }

            var currentCpu = proc.TotalProcessorTime;
            var cpuDeltaMs = (currentCpu - _lastCpuTime).TotalMilliseconds;
            _lastCpuTime = currentCpu;
            _lastCpuSampleUtc = now;

            double pct = (cpuDeltaMs / (elapsedMs * Environment.ProcessorCount)) * 100.0;
            _lastCpuPercent = Math.Clamp(pct, 0.0, 100.0);
            return _lastCpuPercent;
        }
    }

    private void EnsureSeedSignatures()
    {
        try
        {
            Directory.CreateDirectory(SignaturesDir);
            if (Directory.EnumerateFiles(SignaturesDir, "*.hsb").Any() ||
                Directory.EnumerateFiles(SignaturesDir, "*.cvd").Any())
            {
                return;
            }

            var bundledDir = Path.Combine(AppContext.BaseDirectory, "signatures");
            if (!Directory.Exists(bundledDir))
            {
                return;
            }

            foreach (var file in Directory.EnumerateFiles(bundledDir))
            {
                var dest = Path.Combine(SignaturesDir, Path.GetFileName(file));
                if (!File.Exists(dest))
                {
                    File.Copy(file, dest, overwrite: false);
                }
            }
        }
        catch
        {
            // Non-fatal if seed directory unavailable
        }
    }

    public void Dispose()
    {
        StopProtection();
        RealTimeMonitor.Dispose();
    }
}
