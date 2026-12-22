using System.Collections.Concurrent;
using System.Text.Json;

namespace MinimalAD.Core.Caching;

public sealed record CachedScanEntry(
    string FilePath,
    long FileSize,
    long LastWriteUtcTicks,
    string DatabaseVersion,
    bool IsClean,
    string? ThreatName,
    DateTimeOffset ScannedUtc);

/// <summary>
/// Thread-safe, bounded persistent scan cache that skips rescanning unchanged files
/// unless the file size, last-write timestamp, or virus signature database version changes.
/// </summary>
public sealed class FileScanCache
{
    private readonly ConcurrentDictionary<string, CachedScanEntry> _entries = new(StringComparer.OrdinalIgnoreCase);
    private readonly string? _persistencePath;
    private readonly int _maxEntries;
    private readonly object _saveLock = new();
    private long _hits;
    private long _misses;

    public FileScanCache(string? persistencePath = null, int maxEntries = 50_000)
    {
        _persistencePath = persistencePath;
        _maxEntries = Math.Max(100, maxEntries);
        Load();
    }

    public int Count => _entries.Count;
    public long CacheHits => Interlocked.Read(ref _hits);
    public long CacheMisses => Interlocked.Read(ref _misses);

    public bool TryGetValidEntry(string filePath, long fileSize, long lastWriteUtcTicks, string databaseVersion, out CachedScanEntry? entry)
    {
        var key = NormalizePath(filePath);
        if (_entries.TryGetValue(key, out var cached) &&
            cached.FileSize == fileSize &&
            cached.LastWriteUtcTicks == lastWriteUtcTicks &&
            string.Equals(cached.DatabaseVersion, databaseVersion, StringComparison.Ordinal))
        {
            Interlocked.Increment(ref _hits);
            entry = cached;
            return true;
        }

        Interlocked.Increment(ref _misses);
        entry = null;
        return false;
    }

    public void Put(string filePath, long fileSize, long lastWriteUtcTicks, string databaseVersion, bool isClean, string? threatName)
    {
        var key = NormalizePath(filePath);
        var record = new CachedScanEntry(
            key,
            fileSize,
            lastWriteUtcTicks,
            databaseVersion,
            isClean,
            threatName,
            DateTimeOffset.UtcNow);

        _entries[key] = record;

        if (_entries.Count > _maxEntries)
        {
            TrimOldestEntries();
        }
    }

    public void Invalidate(string filePath)
    {
        _entries.TryRemove(NormalizePath(filePath), out _);
    }

    public void Clear()
    {
        _entries.Clear();
        Interlocked.Exchange(ref _hits, 0);
        Interlocked.Exchange(ref _misses, 0);
    }

    public void Save()
    {
        if (string.IsNullOrWhiteSpace(_persistencePath))
        {
            return;
        }

        lock (_saveLock)
        {
            try
            {
                var dir = Path.GetDirectoryName(_persistencePath);
                if (!string.IsNullOrWhiteSpace(dir))
                {
                    Directory.CreateDirectory(dir);
                }

                var snapshot = _entries.Values.ToArray();
                var tmpPath = _persistencePath + ".tmp";
                var json = JsonSerializer.Serialize(snapshot);
                File.WriteAllText(tmpPath, json);
                File.Move(tmpPath, _persistencePath, overwrite: true);
            }
            catch
            {
                // Ignore transient I/O errors during cache persistence
            }
        }
    }

    private void Load()
    {
        if (string.IsNullOrWhiteSpace(_persistencePath) || !File.Exists(_persistencePath))
        {
            return;
        }

        try
        {
            var json = File.ReadAllText(_persistencePath);
            var list = JsonSerializer.Deserialize<List<CachedScanEntry>>(json);
            if (list is null)
            {
                return;
            }

            foreach (var item in list.Take(_maxEntries))
            {
                if (!string.IsNullOrWhiteSpace(item.FilePath))
                {
                    _entries[NormalizePath(item.FilePath)] = item;
                }
            }
        }
        catch
        {
            // Ignore malformed cache file and start fresh
        }
    }

    private void TrimOldestEntries()
    {
        int toRemove = Math.Max(1, _entries.Count - (int)(_maxEntries * 0.9));
        var oldestKeys = _entries
            .OrderBy(kv => kv.Value.ScannedUtc)
            .Take(toRemove)
            .Select(kv => kv.Key)
            .ToList();

        foreach (var key in oldestKeys)
        {
            _entries.TryRemove(key, out _);
        }
    }

    private static string NormalizePath(string path)
    {
        try
        {
            return Path.GetFullPath(path);
        }
        catch
        {
            return path;
        }
    }
}
