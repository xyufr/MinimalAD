using System.Diagnostics;
using System.IO;
using System.IO.Pipes;
using System.Text;
using System.Text.Json;
using MinimalAD.Core.Caching;
using MinimalAD.Core.Configuration;
using MinimalAD.Core.Engine;
using MinimalAD.Core.Ipc;
using MinimalAD.Core.Optimization;
using MinimalAD.Core.Protection;
using MinimalAD.Core.SecurityCenter;

namespace MinimalAD.UI.Services;

/// <summary>
/// Communicates with MinimalAD.Service over Named Pipes, with a seamless local in-process fallback
/// when launched directly from Visual Studio before installing the Windows Service.
/// </summary>
public sealed class MinimalAdClient : IDisposable
{
    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        PropertyNameCaseInsensitive = true
    };

    private readonly string _dataRoot;
    private readonly Lazy<LocalFallback> _local;
    private readonly List<ScanResult> _localEvents = new();
    private readonly object _localEventsLock = new();

    private sealed class LocalFallback
    {
        public required ConfigStore ConfigStore { get; init; }
        public required FileScanCache Cache { get; init; }
        public required CompositeAntivirusEngine Engine { get; init; }
        public required QuarantineManager Quarantine { get; init; }
        public required SignatureUpdater Updater { get; init; }
    }

    public MinimalAdClient()
    {
        _dataRoot = MinimalAdPaths.GetDefaultDataRoot();
        // Defer loading local scan cache & signature DB until standalone fallback is actually needed.
        // When MinimalADService is running, the UI process avoids duplicating signature/cache memory on startup.
        _local = new Lazy<LocalFallback>(CreateLocalFallback, LazyThreadSafetyMode.ExecutionAndPublication);
    }

    private LocalFallback CreateLocalFallback()
    {
        var sigDir = MinimalAdPaths.GetSignaturesDir(_dataRoot);
        EnsureLocalSeedSignatures(sigDir);

        var configStore = new ConfigStore(MinimalAdPaths.GetConfigPath(_dataRoot));
        var cfg = configStore.Load();
        var cache = new FileScanCache(MinimalAdPaths.GetScanCachePath(_dataRoot), cfg.MaxScanCacheEntries);
        var engine = new CompositeAntivirusEngine(configStore, cache, sigDir);
        var quarantine = new QuarantineManager(MinimalAdPaths.GetQuarantineDir(_dataRoot));
        var updater = new SignatureUpdater(sigDir, configStore, engine);

        return new LocalFallback
        {
            ConfigStore = configStore,
            Cache = cache,
            Engine = engine,
            Quarantine = quarantine,
            Updater = updater
        };
    }

    public bool IsConnectedToService { get; private set; }

    public async Task<ServiceTelemetrySnapshot> GetTelemetryAsync(CancellationToken ct = default)
    {
        var remote = await TryCallServiceAsync<ServiceTelemetrySnapshot>(new IpcRequest("GetTelemetry"), ct);
        if (remote is not null)
        {
            IsConnectedToService = true;
            return remote;
        }

        IsConnectedToService = false;
        var local = _local.Value;
        using var proc = Process.GetCurrentProcess();
        var cfg = local.ConfigStore.Load();
        ScanResult[] recent;
        lock (_localEventsLock)
        {
            recent = _localEvents.AsEnumerable().Reverse().Take(50).ToArray();
        }
        return new ServiceTelemetrySnapshot(
            ServiceConnected: false,
            RealTimeProtectionRunning: false,
            ActiveEngine: local.Engine.ActiveEngineDescription,
            ExternalClamAvAvailable: local.Engine.IsExternalClamAvAvailable,
            DatabaseInfo: local.Engine.GetDatabaseInfo(),
            TotalFilesScanned: local.Engine.TotalFilesScanned,
            TotalThreatsDetected: local.Engine.TotalThreatsDetected,
            TotalDevOptimizationSkipped: local.Engine.TotalDevOptimizationSkipped,
            ScanCacheCount: local.Cache.Count,
            ScanCacheHits: local.Cache.CacheHits,
            ScanCacheMisses: local.Cache.CacheMisses,
            QuarantineCount: local.Quarantine.ListItems().Count,
            ServiceCpuPercent: 0,
            ServiceWorkingSetMb: Math.Round(proc.WorkingSet64 / (1024.0 * 1024.0), 2),
            ServicePrivateMemoryMb: Math.Round(proc.PrivateMemorySize64 / (1024.0 * 1024.0), 2),
            ActiveWatchedDirectories: cfg.MonitoredDirectories,
            RecentEvents: recent);
    }

    public async Task<MinimalAdConfig> GetConfigAsync(CancellationToken ct = default)
    {
        var remote = await TryCallServiceAsync<MinimalAdConfig>(new IpcRequest("GetConfig"), ct);
        return remote ?? _local.Value.ConfigStore.Load();
    }

    public async Task<MinimalAdConfig> SaveConfigAsync(MinimalAdConfig config, CancellationToken ct = default)
    {
        var payload = JsonSerializer.Serialize(config, JsonOptions);
        var remote = await TryCallServiceAsync<MinimalAdConfig>(new IpcRequest("SaveConfig", PayloadJson: payload), ct);
        if (remote is not null)
        {
            return remote;
        }

        var local = _local.Value;
        local.ConfigStore.Save(config);
        local.Engine.ReloadSignatures();
        return config;
    }

    public async Task<ServiceTelemetrySnapshot> ToggleRealTimeAsync(CancellationToken ct = default)
    {
        var remote = await TryCallServiceAsync<ServiceTelemetrySnapshot>(new IpcRequest("ToggleRealTime"), ct);
        if (remote is not null)
        {
            return remote;
        }

        var local = _local.Value;
        var cfg = local.ConfigStore.Load();
        cfg.RealTimeProtectionEnabled = !cfg.RealTimeProtectionEnabled;
        local.ConfigStore.Save(cfg);
        return await GetTelemetryAsync(ct);
    }

    public async Task<ScanResult> ScanFileAsync(string filePath, CancellationToken ct = default)
    {
        var remote = await TryCallServiceAsync<ScanResult>(new IpcRequest("ScanFile", TargetPath: filePath), ct, timeoutMs: 30_000);
        if (remote is not null)
        {
            return remote;
        }

        var local = _local.Value;
        var result = await local.Engine.ScanFileAsync(filePath, isRealTimeScan: false, bypassCache: false, ct);
        lock (_localEventsLock) _localEvents.Add(result);
        if (result.Verdict == ScanVerdict.MalwareDetected && local.ConfigStore.Load().AutoQuarantineThreats && !string.IsNullOrEmpty(result.ThreatName))
        {
            try
            {
                local.Quarantine.QuarantineFile(result.FilePath, result.ThreatName);
                local.Cache.Invalidate(result.FilePath);
            }
            catch { }
        }
        local.Cache.Save();
        return result;
    }

    public async Task<DirectoryScanSummary> ScanDirectoryAsync(string directoryPath, CancellationToken ct = default)
    {
        var remote = await TryCallServiceAsync<DirectoryScanSummary>(new IpcRequest("ScanDirectory", TargetPath: directoryPath), ct, timeoutMs: 120_000);
        if (remote is not null)
        {
            return remote;
        }

        var local = _local.Value;
        var sw = Stopwatch.StartNew();
        var results = await local.Engine.ScanDirectoryAsync(directoryPath, null, ct);
        var threats = results.Where(r => r.Verdict == ScanVerdict.MalwareDetected).ToList();
        var cfg = local.ConfigStore.Load();

        foreach (var threat in threats)
        {
            lock (_localEventsLock) _localEvents.Add(threat);
            if (cfg.AutoQuarantineThreats && !string.IsNullOrEmpty(threat.ThreatName))
            {
                try
                {
                    local.Quarantine.QuarantineFile(threat.FilePath, threat.ThreatName);
                    local.Cache.Invalidate(threat.FilePath);
                }
                catch { }
            }
        }

        return new DirectoryScanSummary(
            directoryPath,
            results.Count,
            results.Count(r => r.Verdict == ScanVerdict.Clean),
            threats.Count,
            results.Count(r => r.Verdict == ScanVerdict.Skipped),
            results.Count(r => r.FromCache),
            Math.Round(sw.Elapsed.TotalMilliseconds, 2),
            threats,
            results.Take(100).ToList());
    }

    public async Task<SignatureUpdateResult> UpdateSignaturesAsync(CancellationToken ct = default)
    {
        var remote = await TryCallServiceAsync<SignatureUpdateResult>(new IpcRequest("UpdateSignatures"), ct, timeoutMs: 60_000);
        if (remote is not null)
        {
            return remote;
        }

        return await _local.Value.Updater.UpdateAsync(ct);
    }

    public async Task<SignatureUpdateResult> ImportSignatureFileAsync(string path, CancellationToken ct = default)
    {
        var remote = await TryCallServiceAsync<SignatureUpdateResult>(new IpcRequest("ImportSignatureFile", TargetPath: path), ct);
        if (remote is not null)
        {
            return remote;
        }

        return _local.Value.Updater.ImportLocalSignatureFile(path);
    }

    public async Task ClearScanCacheAsync(CancellationToken ct = default)
    {
        var remote = await TryCallServiceAsync<bool>(new IpcRequest("ClearScanCache"), ct);
        if (remote)
        {
            return;
        }
        var local = _local.Value;
        local.Cache.Clear();
        local.Cache.Save();
    }

    public async Task<IReadOnlyList<QuarantineItem>> ListQuarantineAsync(CancellationToken ct = default)
    {
        var remote = await TryCallServiceAsync<List<QuarantineItem>>(new IpcRequest("ListQuarantine"), ct);
        return remote ?? _local.Value.Quarantine.ListItems();
    }

    public async Task<bool> RestoreQuarantineAsync(string id, CancellationToken ct = default)
    {
        var remote = await TryCallServiceAsync<bool?>(new IpcRequest("RestoreQuarantine", TargetPath: id), ct);
        return remote ?? _local.Value.Quarantine.Restore(id);
    }

    public async Task<bool> DeleteQuarantineAsync(string id, CancellationToken ct = default)
    {
        var remote = await TryCallServiceAsync<bool?>(new IpcRequest("DeleteQuarantine", TargetPath: id), ct);
        return remote ?? _local.Value.Quarantine.Delete(id);
    }

    public async Task<WscComplianceReport> InspectWscAsync(CancellationToken ct = default)
    {
        var remote = await TryCallServiceAsync<WscComplianceReport>(new IpcRequest("InspectWsc"), ct, timeoutMs: 10_000);
        return remote ?? await Task.Run(WscComplianceInspector.Inspect, ct);
    }

    public async Task<DefenderOptimizationState> GetDefenderOptimizationStateAsync(CancellationToken ct = default)
    {
        // MinimalADService runs as LocalSystem so it can read real unredacted Defender exclusions on Windows 11
        var remote = await TryCallServiceAsync<DefenderOptimizationState>(new IpcRequest("GetDefenderOptimizationState"), ct, timeoutMs: 5_000);
        if (remote is not null && remote.QuerySucceeded && !remote.ExclusionsRequireAdmin)
        {
            return remote;
        }
        return await Task.Run(DefenderOptimizer.QueryCurrentState, ct);
    }

    private static async Task<T?> TryCallServiceAsync<T>(IpcRequest request, CancellationToken ct, int timeoutMs = 3000)
    {
        try
        {
            // Local named pipe connects in <1ms when the service is listening; cap connect wait so standalone mode stays instant.
            int connectTimeoutMs = Math.Min(timeoutMs, 500);
            await using var pipe = new NamedPipeClientStream(".", PipeConstants.PipeName, PipeDirection.InOut, PipeOptions.Asynchronous);
            await pipe.ConnectAsync(connectTimeoutMs, ct).ConfigureAwait(false);

            using var opCts = CancellationTokenSource.CreateLinkedTokenSource(ct);
            opCts.CancelAfter(timeoutMs);

            await using var writer = new StreamWriter(pipe, new UTF8Encoding(false), leaveOpen: true) { AutoFlush = true };
            using var reader = new StreamReader(pipe, Encoding.UTF8, leaveOpen: true);

            var reqJson = JsonSerializer.Serialize(request, JsonOptions);
            await writer.WriteLineAsync(reqJson.AsMemory(), opCts.Token).ConfigureAwait(false);

            var respLine = await reader.ReadLineAsync(opCts.Token).ConfigureAwait(false);
            if (string.IsNullOrWhiteSpace(respLine))
            {
                return default;
            }

            var response = JsonSerializer.Deserialize<IpcResponse>(respLine, JsonOptions);
            if (response is null || !response.Success || string.IsNullOrWhiteSpace(response.PayloadJson))
            {
                return default;
            }

            return JsonSerializer.Deserialize<T>(response.PayloadJson, JsonOptions);
        }
        catch
        {
            return default;
        }
    }

    private static void EnsureLocalSeedSignatures(string signaturesDir)
    {
        try
        {
            Directory.CreateDirectory(signaturesDir);
            if (Directory.EnumerateFiles(signaturesDir, "*.hsb").Any())
            {
                return;
            }

            var bundled = Path.Combine(AppContext.BaseDirectory, "signatures");
            if (!Directory.Exists(bundled))
            {
                return;
            }

            foreach (var file in Directory.EnumerateFiles(bundled))
            {
                var dest = Path.Combine(signaturesDir, Path.GetFileName(file));
                if (!File.Exists(dest))
                {
                    File.Copy(file, dest, overwrite: false);
                }
            }
        }
        catch { }
    }

    public void Dispose()
    {
        if (_local.IsValueCreated)
        {
            _local.Value.Cache.Save();
        }
    }
}
