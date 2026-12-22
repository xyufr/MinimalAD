using System.Diagnostics;
using MinimalAD.Core.Caching;
using MinimalAD.Core.Configuration;
using MinimalAD.Core.Optimization;

namespace MinimalAD.Core.Engine;

/// <summary>
/// Orchestrates developer directory optimizations, persistent unchanged-file scan caching,
/// the built-in lightweight ClamAV-format engine, and optional official ClamAV external scanning.
/// </summary>
public sealed class CompositeAntivirusEngine
{
    private readonly ConfigStore _configStore;
    private readonly DevEnvironmentFilter _devFilter;
    private readonly FileScanCache _scanCache;
    private readonly BuiltinClamFormatEngine _builtinEngine;
    private readonly ClamAvExternalEngine _clamAvEngine;
    private readonly string _signaturesDir;
    private long _totalScanned;
    private long _totalThreats;
    private long _totalDevSkipped;

    public CompositeAntivirusEngine(
        ConfigStore configStore,
        FileScanCache scanCache,
        string signaturesDir)
    {
        _configStore = configStore;
        _scanCache = scanCache;
        _signaturesDir = signaturesDir;
        _devFilter = new DevEnvironmentFilter();

        var db = SignatureDatabase.LoadFromDirectory(signaturesDir);
        _builtinEngine = new BuiltinClamFormatEngine(db);

        var config = _configStore.Load();
        _clamAvEngine = new ClamAvExternalEngine(signaturesDir, config.ClamAvDirectory);
        _clamAvEngine.UpdateDatabaseVersionLabel(db.DatabaseVersion);
    }

    public SignatureDatabaseInfo GetDatabaseInfo() => _builtinEngine.Database.GetInfo();
    public bool IsExternalClamAvAvailable => _clamAvEngine.IsAvailable;
    public string? FreshClamPath => _clamAvEngine.FreshClamPath;
    public FileScanCache ScanCache => _scanCache;
    public long TotalFilesScanned => Interlocked.Read(ref _totalScanned);
    public long TotalThreatsDetected => Interlocked.Read(ref _totalThreats);
    public long TotalDevOptimizationSkipped => Interlocked.Read(ref _totalDevSkipped);

    public string ActiveEngineDescription
    {
        get
        {
            var cfg = _configStore.Load();
            if (cfg.EngineMode == EngineBackendMode.ClamAvExternal && _clamAvEngine.IsAvailable)
            {
                return _clamAvEngine.EngineName;
            }
            if (cfg.EngineMode == EngineBackendMode.Auto && _clamAvEngine.IsAvailable)
            {
                return $"{_builtinEngine.EngineName} + {_clamAvEngine.EngineName}";
            }
            return _builtinEngine.EngineName;
        }
    }

    public SignatureDatabaseInfo ReloadSignatures()
    {
        var db = SignatureDatabase.LoadFromDirectory(_signaturesDir);
        _builtinEngine.ReloadDatabase(db);
        var cfg = _configStore.Load();
        _clamAvEngine.DetectBinaries(cfg.ClamAvDirectory);
        _clamAvEngine.UpdateDatabaseVersionLabel(db.DatabaseVersion);
        return db.GetInfo();
    }

    public async Task<ScanResult> ScanFileAsync(
        string filePath,
        bool isRealTimeScan = false,
        bool bypassCache = false,
        CancellationToken cancellationToken = default)
    {
        var sw = Stopwatch.StartNew();
        var config = _configStore.Load();

        // 1. Developer directory / Visual Studio / MSBuild optimization
        var devDecision = _devFilter.Evaluate(filePath, config, isRealTimeScan);
        if (devDecision.ShouldSkip)
        {
            Interlocked.Increment(ref _totalDevSkipped);
            return new ScanResult(filePath, ScanVerdict.Skipped, null, "DevOptimizationFilter", sw.Elapsed, Detail: devDecision.Reason);
        }

        FileInfo fileInfo;
        try
        {
            fileInfo = new FileInfo(filePath);
            if (!fileInfo.Exists)
            {
                return new ScanResult(filePath, ScanVerdict.Skipped, null, "MinimalAD", sw.Elapsed, Detail: "File does not exist");
            }

            if (isRealTimeScan && fileInfo.Length > config.MaxRealTimeScanFileSizeBytes)
            {
                return new ScanResult(filePath, ScanVerdict.Skipped, null, "MinimalAD", sw.Elapsed, Detail: $"Exceeds real-time size limit ({config.MaxRealTimeScanFileSizeBytes / (1024 * 1024)} MB)");
            }

            if (isRealTimeScan && config.PriorityRealTimeExtensions.Count > 0)
            {
                var ext = fileInfo.Extension;
                if (!string.IsNullOrEmpty(ext) &&
                    !config.PriorityRealTimeExtensions.Contains(ext, StringComparer.OrdinalIgnoreCase))
                {
                    return new ScanResult(filePath, ScanVerdict.Skipped, null, "MinimalAD", sw.Elapsed, Detail: $"Non-priority real-time extension '{ext}'");
                }
            }
        }
        catch (Exception ex)
        {
            return new ScanResult(filePath, ScanVerdict.Skipped, null, "MinimalAD", sw.Elapsed, Detail: ex.Message);
        }

        string dbVer = _builtinEngine.DatabaseVersion;

        // 2. Unchanged file scan cache (zero disk read on hit)
        if (!bypassCache && _scanCache.TryGetValidEntry(
                fileInfo.FullName,
                fileInfo.Length,
                fileInfo.LastWriteTimeUtc.Ticks,
                dbVer,
                out var cached) && cached is not null)
        {
            Interlocked.Increment(ref _totalScanned);
            return new ScanResult(
                fileInfo.FullName,
                cached.IsClean ? ScanVerdict.Clean : ScanVerdict.MalwareDetected,
                cached.ThreatName,
                "MinimalAD ScanCache",
                sw.Elapsed,
                FromCache: true,
                Detail: "Unchanged file served from cache");
        }

        // 3. Engine execution
        ScanResult result;
        if (config.EngineMode == EngineBackendMode.ClamAvExternal && _clamAvEngine.IsAvailable)
        {
            result = await _clamAvEngine.ScanFileAsync(fileInfo.FullName, cancellationToken).ConfigureAwait(false);
        }
        else
        {
            result = await _builtinEngine.ScanFileAsync(fileInfo.FullName, cancellationToken).ConfigureAwait(false);

            // In Auto mode, if built-in engine marks clean and official ClamAV binaries + CVD files exist,
            // escalate deep archive/PE scanning to official clamscan on manual scans or executable real-time files.
            if (result.Verdict == ScanVerdict.Clean &&
                config.EngineMode == EngineBackendMode.Auto &&
                _clamAvEngine.IsAvailable &&
                (!isRealTimeScan || IsExecutableExtension(fileInfo.Extension)))
            {
                var clamResult = await _clamAvEngine.ScanFileAsync(fileInfo.FullName, cancellationToken).ConfigureAwait(false);
                if (clamResult.Verdict == ScanVerdict.MalwareDetected)
                {
                    result = clamResult;
                }
            }
        }

        Interlocked.Increment(ref _totalScanned);
        if (result.Verdict == ScanVerdict.MalwareDetected)
        {
            Interlocked.Increment(ref _totalThreats);
        }

        if (result.Verdict is ScanVerdict.Clean or ScanVerdict.MalwareDetected)
        {
            _scanCache.Put(
                fileInfo.FullName,
                fileInfo.Length,
                fileInfo.LastWriteTimeUtc.Ticks,
                dbVer,
                result.Verdict == ScanVerdict.Clean,
                result.ThreatName);
        }

        return result;
    }

    public Task<ScanResult> ScanStreamAsync(Stream stream, string virtualName, CancellationToken cancellationToken = default)
        => _builtinEngine.ScanStreamAsync(stream, virtualName, cancellationToken);

    public async Task<IReadOnlyList<ScanResult>> ScanDirectoryAsync(
        string directoryPath,
        IProgress<ScanResult>? progress = null,
        CancellationToken cancellationToken = default)
    {
        var results = new List<ScanResult>();
        if (!Directory.Exists(directoryPath))
        {
            return results;
        }

        var options = new EnumerationOptions
        {
            RecurseSubdirectories = true,
            IgnoreInaccessible = true,
            AttributesToSkip = FileAttributes.ReparsePoint
        };

        foreach (var file in Directory.EnumerateFiles(directoryPath, "*", options))
        {
            cancellationToken.ThrowIfCancellationRequested();
            var res = await ScanFileAsync(file, isRealTimeScan: false, bypassCache: false, cancellationToken).ConfigureAwait(false);
            results.Add(res);
            progress?.Report(res);
        }

        _scanCache.Save();
        return results;
    }

    private static bool IsExecutableExtension(string ext) =>
        ext.Equals(".exe", StringComparison.OrdinalIgnoreCase) ||
        ext.Equals(".dll", StringComparison.OrdinalIgnoreCase) ||
        ext.Equals(".sys", StringComparison.OrdinalIgnoreCase) ||
        ext.Equals(".msi", StringComparison.OrdinalIgnoreCase) ||
        ext.Equals(".scr", StringComparison.OrdinalIgnoreCase) ||
        ext.Equals(".com", StringComparison.OrdinalIgnoreCase);
}
