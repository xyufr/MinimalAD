using System.Text.Json;

namespace MinimalAD.Core.Configuration;

public static class MinimalAdPaths
{
    public static string GetDefaultDataRoot()
    {
        var programData = Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData);
        if (string.IsNullOrWhiteSpace(programData))
        {
            programData = AppContext.BaseDirectory;
        }
        return Path.Combine(programData, "MinimalAD");
    }

    public static string GetConfigPath(string? dataRoot = null) =>
        Path.Combine(dataRoot ?? GetDefaultDataRoot(), "config.json");

    public static string GetSignaturesDir(string? dataRoot = null) =>
        Path.Combine(dataRoot ?? GetDefaultDataRoot(), "signatures");

    public static string GetQuarantineDir(string? dataRoot = null) =>
        Path.Combine(dataRoot ?? GetDefaultDataRoot(), "quarantine");

    public static string GetScanCachePath(string? dataRoot = null) =>
        Path.Combine(dataRoot ?? GetDefaultDataRoot(), "scan-cache.json");

    public static string GetLogsDir(string? dataRoot = null) =>
        Path.Combine(dataRoot ?? GetDefaultDataRoot(), "logs");
}

public sealed class ConfigStore
{
    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        WriteIndented = true,
        PropertyNameCaseInsensitive = true
    };

    private readonly string _configPath;
    private readonly object _sync = new();
    private MinimalAdConfig? _cachedConfig;
    private long _cachedLastCheckTicks;
    private long _cachedFileWriteTicks;

    public ConfigStore(string? configPath = null)
    {
        _configPath = configPath ?? MinimalAdPaths.GetConfigPath();
    }

    public string ConfigPath => _configPath;

    public MinimalAdConfig Load()
    {
        lock (_sync)
        {
            long now = Environment.TickCount64;
            if (_cachedConfig is not null && (now - _cachedLastCheckTicks) < 1000)
            {
                return _cachedConfig;
            }

            try
            {
                if (File.Exists(_configPath))
                {
                    long writeTicks = File.GetLastWriteTimeUtc(_configPath).Ticks;
                    if (_cachedConfig is not null && writeTicks == _cachedFileWriteTicks)
                    {
                        _cachedLastCheckTicks = now;
                        return _cachedConfig;
                    }

                    var json = File.ReadAllText(_configPath);
                    var loaded = JsonSerializer.Deserialize<MinimalAdConfig>(json, JsonOptions);
                    if (loaded is not null)
                    {
                        loaded.PerformanceMonitor ??= PerformanceMonitorConfig.CreateDefault();
                        loaded.PerformanceMonitor.Normalize();
                        _cachedConfig = loaded;
                        _cachedFileWriteTicks = writeTicks;
                        _cachedLastCheckTicks = now;
                        return loaded;
                    }
                }
            }
            catch
            {
                if (_cachedConfig is not null)
                {
                    return _cachedConfig;
                }
            }

            var defaults = MinimalAdConfig.CreateDefault();
            TrySaveInternal(defaults);
            _cachedConfig = defaults;
            _cachedLastCheckTicks = now;
            return defaults;
        }
    }

    public void Save(MinimalAdConfig config)
    {
        ArgumentNullException.ThrowIfNull(config);
        lock (_sync)
        {
            SaveInternal(config);
            _cachedConfig = config;
            _cachedLastCheckTicks = Environment.TickCount64;
            _cachedFileWriteTicks = File.Exists(_configPath) ? File.GetLastWriteTimeUtc(_configPath).Ticks : 0;
        }
    }

    private void TrySaveInternal(MinimalAdConfig config)
    {
        try
        {
            SaveInternal(config);
        }
        catch
        {
            // Non-fatal on read-only environments
        }
    }

    private void SaveInternal(MinimalAdConfig config)
    {
        var dir = Path.GetDirectoryName(_configPath);
        if (!string.IsNullOrWhiteSpace(dir))
        {
            Directory.CreateDirectory(dir);
        }

        var tmpPath = _configPath + ".tmp";
        var json = JsonSerializer.Serialize(config, JsonOptions);
        File.WriteAllText(tmpPath, json);
        File.Move(tmpPath, _configPath, overwrite: true);
    }
}
