using System.Collections.Concurrent;
using System.Threading.Channels;
using MinimalAD.Core.Configuration;
using MinimalAD.Core.Engine;

namespace MinimalAD.Core.Protection;

public sealed record ThreatEventArgs(ScanResult Result, QuarantineItem? QuarantinedItem);

/// <summary>
/// Event-driven, low-CPU real-time file monitor using FileSystemWatcher + bounded Channel + write debounce.
/// Consumes ~0.00% CPU while idle because it performs zero background polling.
/// </summary>
public sealed class RealTimeMonitor : IDisposable
{
    private readonly ConfigStore _configStore;
    private readonly CompositeAntivirusEngine _engine;
    private readonly QuarantineManager _quarantineManager;
    private readonly List<FileSystemWatcher> _watchers = new();
    private readonly ConcurrentDictionary<string, long> _pendingEvents = new(StringComparer.OrdinalIgnoreCase);
    private readonly Channel<string> _scanQueue = Channel.CreateBounded<string>(new BoundedChannelOptions(1024)
    {
        FullMode = BoundedChannelFullMode.DropOldest,
        SingleReader = true,
        SingleWriter = false
    });

    private CancellationTokenSource? _cts;
    private Task? _workerTask;
    private readonly object _sync = new();

    public RealTimeMonitor(
        ConfigStore configStore,
        CompositeAntivirusEngine engine,
        QuarantineManager quarantineManager)
    {
        _configStore = configStore;
        _engine = engine;
        _quarantineManager = quarantineManager;
    }

    public bool IsRunning { get; private set; }
    public IReadOnlyList<string> ActiveWatchedDirectories
    {
        get
        {
            lock (_sync)
            {
                return _watchers.Select(w => w.Path).ToArray();
            }
        }
    }

    public event Action<ScanResult>? FileScanned;
    public event Action<ThreatEventArgs>? ThreatDetected;

    public void Start()
    {
        lock (_sync)
        {
            StopInternal();

            var config = _configStore.Load();
            if (!config.RealTimeProtectionEnabled)
            {
                IsRunning = false;
                return;
            }

            _cts = new CancellationTokenSource();
            foreach (var dir in config.MonitoredDirectories.Distinct(StringComparer.OrdinalIgnoreCase))
            {
                if (string.IsNullOrWhiteSpace(dir) || !Directory.Exists(dir))
                {
                    continue;
                }

                try
                {
                    var watcher = new FileSystemWatcher(dir)
                    {
                        IncludeSubdirectories = true,
                        NotifyFilter = NotifyFilters.FileName | NotifyFilters.LastWrite | NotifyFilters.Size,
                        InternalBufferSize = 32 * 1024
                    };

                    watcher.Created += OnFileChanged;
                    watcher.Changed += OnFileChanged;
                    watcher.Renamed += OnFileRenamed;
                    watcher.EnableRaisingEvents = true;
                    _watchers.Add(watcher);
                }
                catch
                {
                    // Skip inaccessible directory without failing service startup
                }
            }

            _workerTask = Task.Run(() => ProcessQueueAsync(_cts.Token));
            IsRunning = true;
        }
    }

    public void Stop()
    {
        lock (_sync)
        {
            StopInternal();
        }
    }

    private void StopInternal()
    {
        IsRunning = false;
        foreach (var w in _watchers)
        {
            try
            {
                w.EnableRaisingEvents = false;
                w.Created -= OnFileChanged;
                w.Changed -= OnFileChanged;
                w.Renamed -= OnFileRenamed;
                w.Dispose();
            }
            catch { }
        }
        _watchers.Clear();
        _pendingEvents.Clear();

        if (_cts is not null)
        {
            try { _cts.Cancel(); } catch { }
            _cts.Dispose();
            _cts = null;
        }
    }

    private void OnFileChanged(object sender, FileSystemEventArgs e)
    {
        EnqueuePath(e.FullPath);
    }

    private void OnFileRenamed(object sender, RenamedEventArgs e)
    {
        EnqueuePath(e.FullPath);
    }

    private void EnqueuePath(string path)
    {
        if (string.IsNullOrWhiteSpace(path))
        {
            return;
        }

        long nowTicks = Environment.TickCount64;
        _pendingEvents[path] = nowTicks;
        _scanQueue.Writer.TryWrite(path);
    }

    private async Task ProcessQueueAsync(CancellationToken ct)
    {
        try
        {
            await foreach (var path in _scanQueue.Reader.ReadAllAsync(ct).ConfigureAwait(false))
            {
                var config = _configStore.Load();
                if (!config.RealTimeProtectionEnabled)
                {
                    continue;
                }

                if (!_pendingEvents.TryGetValue(path, out var queuedTicks))
                {
                    continue;
                }

                // Debounce rapid burst writes (e.g., browser download finishing)
                int debounceMs = Math.Clamp(config.RealTimeDebounceMs, 50, 5000);
                long elapsed = Environment.TickCount64 - queuedTicks;
                if (elapsed < debounceMs)
                {
                    await Task.Delay((int)(debounceMs - elapsed), ct).ConfigureAwait(false);
                }

                // If another newer event arrived while debouncing, let the newer queue entry handle it
                if (_pendingEvents.TryGetValue(path, out var latestTicks) && latestTicks != queuedTicks)
                {
                    continue;
                }

                _pendingEvents.TryRemove(path, out _);

                if (!File.Exists(path))
                {
                    continue;
                }

                var result = await _engine.ScanFileAsync(path, isRealTimeScan: true, bypassCache: false, ct).ConfigureAwait(false);
                FileScanned?.Invoke(result);

                if (result.Verdict == ScanVerdict.MalwareDetected)
                {
                    QuarantineItem? quarantined = null;
                    if (config.AutoQuarantineThreats && !string.IsNullOrEmpty(result.ThreatName))
                    {
                        try
                        {
                            quarantined = _quarantineManager.QuarantineFile(path, result.ThreatName);
                            _engine.ScanCache.Invalidate(path);
                        }
                        catch
                        {
                            // File may already be deleted or locked
                        }
                    }

                    ThreatDetected?.Invoke(new ThreatEventArgs(result, quarantined));
                }
            }
        }
        catch (OperationCanceledException)
        {
            // Normal shutdown
        }
    }

    public void Dispose()
    {
        Stop();
    }
}
