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
    private readonly ConfigStore _localConfigStore;
    private readonly FileScanCache _localCache;
    private readonly CompositeAntivirusEngine _localEngine;
    private readonly QuarantineManager _localQuarantine;
    private readonly SignatureUpdater _localUpdater;
    private readonly List<ScanResult> _localEvents = new();

    public MinimalAdClient()
    {
        _dataRoot = MinimalAdPaths.GetDefaultDataRoot();
        var sigDir = MinimalAdPaths.GetSignaturesDir(_dataRoot);
        EnsureLocalSeedSignatures(sigDir);

        _localConfigStore = new ConfigStore(MinimalAdPaths.GetConfigPath(_dataRoot));
        var cfg = _localConfigStore.Load();
        _localCache = new FileScanCache(MinimalAdPaths.GetScanCachePath(_dataRoot), cfg.MaxScanCacheEntries);
        _localEngine = new CompositeAntivirusEngine(_localConfigStore, _localCache, sigDir);
        _localQuarantine = new QuarantineManager(MinimalAdPaths.GetQuarantineDir(_dataRoot));
        _localUpdater = new SignatureUpdater(sigDir, _localConfigStore, _localEngine);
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
        using var proc = Process.GetCurrentProcess();
        var cfg = _localConfigStore.Load();
        return new ServiceTelemetrySnapshot(
            ServiceConnected: false,
            RealTimeProtectionRunning: false,
            ActiveEngine: _localEngine.ActiveEngineDescription,
            ExternalClamAvAvailable: _localEngine.IsExternalClamAvAvailable,
            DatabaseInfo: _localEngine.GetDatabaseInfo(),
            TotalFilesScanned: _localEngine.TotalFilesScanned,
            TotalThreatsDetected: _localEngine.TotalThreatsDetected,
            TotalDevOptimizationSkipped: _localEngine.TotalDevOptimizationSkipped,
            ScanCacheCount: _localCache.Count,
            ScanCacheHits: _localCache.CacheHits,
            ScanCacheMisses: _localCache.CacheMisses,
            QuarantineCount: _localQuarantine.ListItems().Count,
            ServiceCpuPercent: 0,
            ServiceWorkingSetMb: Math.Round(proc.WorkingSet64 / (1024.0 * 1024.0), 2),
            ServicePrivateMemoryMb: Math.Round(proc.PrivateMemorySize64 / (1024.0 * 1024.0), 2),
            ActiveWatchedDirectories: cfg.MonitoredDirectories,
            RecentEvents: _localEvents.AsEnumerable().Reverse().Take(50).ToArray());
    }

    public async Task<MinimalAdConfig> GetConfigAsync(CancellationToken ct = default)
    {
        var remote = await TryCallServiceAsync<MinimalAdConfig>(new IpcRequest("GetConfig"), ct);
        return remote ?? _localConfigStore.Load();
    }

    public async Task<MinimalAdConfig> SaveConfigAsync(MinimalAdConfig config, CancellationToken ct = default)
    {
        var payload = JsonSerializer.Serialize(config, JsonOptions);
        var remote = await TryCallServiceAsync<MinimalAdConfig>(new IpcRequest("SaveConfig", PayloadJson: payload), ct);
        if (remote is not null)
        {
            return remote;
        }

        _localConfigStore.Save(config);
        _localEngine.ReloadSignatures();
        return config;
    }

    public async Task<ServiceTelemetrySnapshot> ToggleRealTimeAsync(CancellationToken ct = default)
    {
        var remote = await TryCallServiceAsync<ServiceTelemetrySnapshot>(new IpcRequest("ToggleRealTime"), ct);
        if (remote is not null)
        {
            return remote;
        }

        var cfg = _localConfigStore.Load();
        cfg.RealTimeProtectionEnabled = !cfg.RealTimeProtectionEnabled;
        _localConfigStore.Save(cfg);
        return await GetTelemetryAsync(ct);
    }

    public async Task<ScanResult> ScanFileAsync(string filePath, CancellationToken ct = default)
    {
        var remote = await TryCallServiceAsync<ScanResult>(new IpcRequest("ScanFile", TargetPath: filePath), ct, timeoutMs: 30_000);
        if (remote is not null)
        {
            return remote;
        }

        var result = await _localEngine.ScanFileAsync(filePath, isRealTimeScan: false, bypassCache: false, ct);
        _localEvents.Add(result);
        if (result.Verdict == ScanVerdict.MalwareDetected && _localConfigStore.Load().AutoQuarantineThreats && !string.IsNullOrEmpty(result.ThreatName))
        {
            try
            {
                _localQuarantine.QuarantineFile(result.FilePath, result.ThreatName);
                _localCache.Invalidate(result.FilePath);
            }
            catch { }
        }
        _localCache.Save();
        return result;
    }

    public async Task<DirectoryScanSummary> ScanDirectoryAsync(string directoryPath, CancellationToken ct = default)
    {
        var remote = await TryCallServiceAsync<DirectoryScanSummary>(new IpcRequest("ScanDirectory", TargetPath: directoryPath), ct, timeoutMs: 120_000);
        if (remote is not null)
        {
            return remote;
        }

        var sw = Stopwatch.StartNew();
        var results = await _localEngine.ScanDirectoryAsync(directoryPath, null, ct);
        var threats = results.Where(r => r.Verdict == ScanVerdict.MalwareDetected).ToList();
        var cfg = _localConfigStore.Load();

        foreach (var threat in threats)
        {
            _localEvents.Add(threat);
            if (cfg.AutoQuarantineThreats && !string.IsNullOrEmpty(threat.ThreatName))
            {
                try
                {
                    _localQuarantine.QuarantineFile(threat.FilePath, threat.ThreatName);
                    _localCache.Invalidate(threat.FilePath);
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

        return await _localUpdater.UpdateAsync(ct);
    }

    public async Task<SignatureUpdateResult> ImportSignatureFileAsync(string path, CancellationToken ct = default)
    {
        var remote = await TryCallServiceAsync<SignatureUpdateResult>(new IpcRequest("ImportSignatureFile", TargetPath: path), ct);
        if (remote is not null)
        {
            return remote;
        }

        return _localUpdater.ImportLocalSignatureFile(path);
    }

    public async Task ClearScanCacheAsync(CancellationToken ct = default)
    {
        var remote = await TryCallServiceAsync<bool>(new IpcRequest("ClearScanCache"), ct);
        if (remote)
        {
            return;
        }
        _localCache.Clear();
        _localCache.Save();
    }

    public async Task<IReadOnlyList<QuarantineItem>> ListQuarantineAsync(CancellationToken ct = default)
    {
        var remote = await TryCallServiceAsync<List<QuarantineItem>>(new IpcRequest("ListQuarantine"), ct);
        return remote ?? _localQuarantine.ListItems();
    }

    public async Task<bool> RestoreQuarantineAsync(string id, CancellationToken ct = default)
    {
        var remote = await TryCallServiceAsync<bool?>(new IpcRequest("RestoreQuarantine", TargetPath: id), ct);
        return remote ?? _localQuarantine.Restore(id);
    }

    public async Task<bool> DeleteQuarantineAsync(string id, CancellationToken ct = default)
    {
        var remote = await TryCallServiceAsync<bool?>(new IpcRequest("DeleteQuarantine", TargetPath: id), ct);
        return remote ?? _localQuarantine.Delete(id);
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
            await using var pipe = new NamedPipeClientStream(".", PipeConstants.PipeName, PipeDirection.InOut, PipeOptions.Asynchronous);
            await pipe.ConnectAsync(timeoutMs, ct).ConfigureAwait(false);

            await using var writer = new StreamWriter(pipe, new UTF8Encoding(false), leaveOpen: true) { AutoFlush = true };
            using var reader = new StreamReader(pipe, Encoding.UTF8, leaveOpen: true);

            var reqJson = JsonSerializer.Serialize(request, JsonOptions);
            await writer.WriteLineAsync(reqJson.AsMemory(), ct).ConfigureAwait(false);

            var respLine = await reader.ReadLineAsync(ct).ConfigureAwait(false);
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
        _localCache.Save();
    }
}
