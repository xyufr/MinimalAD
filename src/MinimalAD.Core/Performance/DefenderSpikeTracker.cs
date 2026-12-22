using System.Text;
using System.Text.Json;
using MinimalAD.Core.Configuration;

namespace MinimalAD.Core.Performance;

/// <summary>
/// Tracks sustained high CPU usage by Microsoft Defender (MsMpEng.exe), fires Windows alert events
/// when the configured threshold and duration are exceeded, and records incident history along with
/// top running processes and correlated dev tools (Visual Studio, MSBuild, dotnet, NuGet, etc.).
/// </summary>
public sealed class DefenderSpikeTracker
{
    private const int MaxInMemoryIncidents = 200;
    private readonly object _sync = new();
    private readonly string _logFilePath;
    private readonly List<DefenderSpikeIncident> _incidents = new();

    private bool _inSpike;
    private bool _alertFiredForCurrentSpike;
    private DateTimeOffset _spikeStartUtc;
    private DateTimeOffset _lastAlertUtc = DateTimeOffset.MinValue;
    private double _spikePeakCpu;
    private double _spikeCpuSum;
    private int _spikeSampleCount;
    private List<string> _capturedTopProcesses = new();
    private List<string> _capturedDevProcesses = new();

    public DefenderSpikeTracker(string? logFilePath = null)
    {
        _logFilePath = logFilePath ?? Path.Combine(MinimalAdPaths.GetLogsDir(), "defender-spikes.jsonl");
        LoadExistingIncidents();
    }

    public string LogFilePath => _logFilePath;

    /// <summary>
    /// True while Defender CPU is currently above the threshold (used to collect process context on the next tick).
    /// </summary>
    public bool IsCurrentlyAboveThreshold
    {
        get { lock (_sync) return _inSpike; }
    }

    public IReadOnlyList<DefenderSpikeIncident> GetRecentIncidents(int maxCount = 50)
    {
        lock (_sync)
        {
            return _incidents
                .AsEnumerable()
                .Reverse()
                .Take(maxCount)
                .ToArray();
        }
    }

    /// <summary>
    /// Evaluates a new Defender CPU sample. Returns an incident to notify the user if the sustained
    /// threshold duration has just been reached (and cooldown permits).
    /// </summary>
    public DefenderSpikeIncident? Evaluate(
        DateTimeOffset timestampUtc,
        double defenderCpuPercent,
        IReadOnlyList<ProcessMetricEntry> topCpuProcesses,
        PerformanceMonitorConfig config)
    {
        lock (_sync)
        {
            double threshold = Math.Clamp(config.DefenderAlertCpuThreshold, 1.0, 100.0);
            int requiredSeconds = Math.Clamp(config.DefenderAlertDurationSeconds, 1, 600);
            int cooldownSeconds = Math.Clamp(config.DefenderAlertCooldownSeconds, 10, 3600);

            if (defenderCpuPercent >= threshold)
            {
                if (!_inSpike)
                {
                    _inSpike = true;
                    _alertFiredForCurrentSpike = false;
                    _spikeStartUtc = timestampUtc;
                    _spikePeakCpu = defenderCpuPercent;
                    _spikeCpuSum = defenderCpuPercent;
                    _spikeSampleCount = 1;
                    _capturedTopProcesses = new List<string>();
                    _capturedDevProcesses = new List<string>();
                }
                else
                {
                    _spikeCpuSum += defenderCpuPercent;
                    _spikeSampleCount++;
                    if (defenderCpuPercent > _spikePeakCpu)
                    {
                        _spikePeakCpu = defenderCpuPercent;
                    }
                }

                // Capture process correlation at peak or if not yet captured
                if (topCpuProcesses.Count > 0 && (_capturedTopProcesses.Count == 0 || defenderCpuPercent >= _spikePeakCpu))
                {
                    CaptureProcessContext(topCpuProcesses);
                }

                double durationSec = (timestampUtc - _spikeStartUtc).TotalSeconds;
                if (!_alertFiredForCurrentSpike && durationSec >= requiredSeconds)
                {
                    _alertFiredForCurrentSpike = true;
                    var incident = BuildIncident(timestampUtc);
                    RecordIncidentLocked(incident);

                    if (config.DefenderAlertEnabled &&
                        (timestampUtc - _lastAlertUtc).TotalSeconds >= cooldownSeconds)
                    {
                        _lastAlertUtc = timestampUtc;
                        return incident;
                    }
                }
            }
            else if (_inSpike)
            {
                // Spike ended — if we already alerted, update the final incident duration/peak in memory and log
                if (_alertFiredForCurrentSpike && _incidents.Count > 0)
                {
                    var finalized = BuildIncident(timestampUtc);
                    _incidents[^1] = finalized;
                    AppendIncidentToDisk(finalized);
                }
                ResetSpikeStateLocked();
            }

            return null;
        }
    }

    public void ClearHistory()
    {
        lock (_sync)
        {
            _incidents.Clear();
            try
            {
                if (File.Exists(_logFilePath))
                {
                    File.Delete(_logFilePath);
                }
            }
            catch { }
        }
    }

    private void CaptureProcessContext(IReadOnlyList<ProcessMetricEntry> topProcesses)
    {
        _capturedTopProcesses = topProcesses
            .Where(p => !p.Name.Equals("MsMpEng.exe", StringComparison.OrdinalIgnoreCase))
            .Take(6)
            .Select(p => $"{p.Name} ({p.CpuPercent:0.0}%)")
            .ToList();

        _capturedDevProcesses = topProcesses
            .Where(p => p.IsDevTool)
            .Select(p => p.Name)
            .Distinct(StringComparer.OrdinalIgnoreCase)
            .ToList();
    }

    private DefenderSpikeIncident BuildIncident(DateTimeOffset endUtc)
    {
        double duration = Math.Max(0, (endUtc - _spikeStartUtc).TotalSeconds);
        double avg = _spikeSampleCount > 0 ? _spikeCpuSum / _spikeSampleCount : _spikePeakCpu;
        return new DefenderSpikeIncident(
            StartedUtc: _spikeStartUtc,
            EndedUtc: endUtc,
            DurationSeconds: Math.Round(duration, 1),
            PeakCpuPercent: Math.Round(_spikePeakCpu, 1),
            AvgCpuPercent: Math.Round(avg, 1),
            TopProcesses: _capturedTopProcesses.ToArray(),
            CorrelatedDevProcesses: _capturedDevProcesses.ToArray());
    }

    private void RecordIncidentLocked(DefenderSpikeIncident incident)
    {
        _incidents.Add(incident);
        if (_incidents.Count > MaxInMemoryIncidents)
        {
            _incidents.RemoveRange(0, _incidents.Count - MaxInMemoryIncidents);
        }
        AppendIncidentToDisk(incident);
    }

    private void ResetSpikeStateLocked()
    {
        _inSpike = false;
        _alertFiredForCurrentSpike = false;
        _spikePeakCpu = 0;
        _spikeCpuSum = 0;
        _spikeSampleCount = 0;
        _capturedTopProcesses.Clear();
        _capturedDevProcesses.Clear();
    }

    private void LoadExistingIncidents()
    {
        try
        {
            if (!File.Exists(_logFilePath)) return;
            foreach (var line in File.ReadLines(_logFilePath))
            {
                if (string.IsNullOrWhiteSpace(line)) continue;
                try
                {
                    var item = JsonSerializer.Deserialize<DefenderSpikeIncident>(line);
                    if (item is not null)
                    {
                        _incidents.Add(item);
                    }
                }
                catch { }
            }
            if (_incidents.Count > MaxInMemoryIncidents)
            {
                _incidents.RemoveRange(0, _incidents.Count - MaxInMemoryIncidents);
            }
        }
        catch { }
    }

    private void AppendIncidentToDisk(DefenderSpikeIncident incident)
    {
        try
        {
            var dir = Path.GetDirectoryName(_logFilePath);
            if (!string.IsNullOrWhiteSpace(dir))
            {
                Directory.CreateDirectory(dir);
            }
            string json = JsonSerializer.Serialize(incident);
            File.AppendAllText(_logFilePath, json + Environment.NewLine, Encoding.UTF8);
        }
        catch { }
    }
}
