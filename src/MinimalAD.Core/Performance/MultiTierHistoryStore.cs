using System.Globalization;
using System.Text;

namespace MinimalAD.Core.Performance;

/// <summary>
/// Multi-resolution ring buffer store supporting 60s, 5m, 30m, and 24h views
/// in less than ~120 KB of fixed pre-allocated memory with zero steady-state GC churn.
/// Also tracks rolling 24h Defender average and peak CPU.
/// </summary>
public sealed class MultiTierHistoryStore
{
    private readonly object _sync = new();

    // Tier 1: ~1s resolution, 360 slots (covers 60s & 5m even at 500ms-1s cadence)
    private readonly RingBuffer<PerfHistoryPoint> _tier1 = new(360);

    // Tier 2: 10s aggregated buckets, 180 slots (covers 30m)
    private readonly RingBuffer<PerfHistoryPoint> _tier2 = new(180);

    // Tier 3: 60s aggregated buckets, 1440 slots (covers 24h)
    private readonly RingBuffer<PerfHistoryPoint> _tier3 = new(1440);

    private readonly RingBuffer<float> _tier3DefPeaks = new(1440);
    private readonly RingBuffer<float> _tier3DefAvgs = new(1440);
    private readonly float[] _defScratch = new float[1440];

    private int _retentionHours = 24;

    // Accumulators for 10s bucket
    private long _t2StartTicks;
    private BucketAccumulator _t2Acc;

    // Accumulators for 60s bucket
    private long _t3StartTicks;
    private BucketAccumulator _t3Acc;

    // Live 24h Defender running stats + cached tier-3 aggregate (only recomputed once per minute)
    private double _cachedTier3DefSum;
    private int _cachedTier3DefCount;
    private double _cachedTier3DefPeak;
    private double _def24hAvg;
    private double _def24hPeak;

    public int RetentionHours
    {
        get { lock (_sync) return _retentionHours; }
        set
        {
            lock (_sync)
            {
                int clamped = Math.Clamp(value, 1, 24);
                if (_retentionHours != clamped)
                {
                    _retentionHours = clamped;
                    RecomputeTier3DefenderCacheLocked();
                    UpdateDefender24hStatsLocked();
                }
            }
        }
    }

    public (double AvgCpu24h, double PeakCpu24h) GetDefender24hStats()
    {
        lock (_sync)
        {
            return (_def24hAvg, _def24hPeak);
        }
    }

    public void AddSample(in PerfHistoryPoint point)
    {
        lock (_sync)
        {
            _tier1.Push(in point);

            if (_t2StartTicks == 0)
            {
                _t2StartTicks = point.TimestampUtcTicks;
                _t3StartTicks = point.TimestampUtcTicks;
            }

            _t2Acc.Add(in point);
            if (point.TimestampUtcTicks - _t2StartTicks >= TimeSpan.TicksPerSecond * 10)
            {
                var agg = _t2Acc.Flush(point.TimestampUtcTicks);
                _tier2.Push(in agg);
                _t2StartTicks = point.TimestampUtcTicks;
            }

            _t3Acc.Add(in point);
            if (point.TimestampUtcTicks - _t3StartTicks >= TimeSpan.TicksPerMinute)
            {
                float peakDef = _t3Acc.MaxDefenderCpu;
                var agg = _t3Acc.Flush(point.TimestampUtcTicks);
                _tier3.Push(in agg);
                _tier3DefPeaks.Push(in peakDef);
                float avgDef = agg.DefenderCpuPercent;
                _tier3DefAvgs.Push(in avgDef);
                _t3StartTicks = point.TimestampUtcTicks;
                RecomputeTier3DefenderCacheLocked();
            }

            UpdateDefender24hStatsLocked();
        }
    }

    public PerfHistoryPoint[] GetHistory(HistoryTimeRange range)
    {
        lock (_sync)
        {
            long nowTicks = DateTimeOffset.UtcNow.UtcTicks;
            long retentionCutoff = nowTicks - TimeSpan.TicksPerHour * _retentionHours;

            PerfHistoryPoint[] raw;
            long rangeCutoff;

            switch (range)
            {
                case HistoryTimeRange.Seconds60:
                    rangeCutoff = nowTicks - TimeSpan.TicksPerSecond * 60;
                    raw = _tier1.ToArray(120);
                    break;
                case HistoryTimeRange.Minutes5:
                    rangeCutoff = nowTicks - TimeSpan.TicksPerMinute * 5;
                    raw = _tier1.ToArray(360);
                    break;
                case HistoryTimeRange.Minutes30:
                    rangeCutoff = nowTicks - TimeSpan.TicksPerMinute * 30;
                    raw = _tier2.Count >= 2 ? _tier2.ToArray(180) : _tier1.ToArray(360);
                    break;
                case HistoryTimeRange.Hours24:
                default:
                    rangeCutoff = nowTicks - TimeSpan.TicksPerHour * Math.Min(24, _retentionHours);
                    raw = _tier3.Count >= 2
                        ? _tier3.ToArray(_retentionHours * 60)
                        : (_tier2.Count >= 2 ? _tier2.ToArray(180) : _tier1.ToArray(360));
                    break;
            }

            long cutoff = Math.Max(rangeCutoff, retentionCutoff);
            int firstValid = 0;
            while (firstValid < raw.Length && raw[firstValid].TimestampUtcTicks < cutoff)
            {
                firstValid++;
            }

            if (firstValid == 0)
            {
                return raw;
            }
            if (firstValid >= raw.Length)
            {
                return Array.Empty<PerfHistoryPoint>();
            }
            return raw[firstValid..];
        }
    }

    /// <summary>
    /// Fast zero-allocation copy of recent N tier-1 samples for taskbar sparklines.
    /// </summary>
    public int CopyRecentSparkline(Span<PerfHistoryPoint> destination)
    {
        lock (_sync)
        {
            return _tier1.CopyRecentTo(destination);
        }
    }

    public void ExportCsv(string filePath, HistoryTimeRange range)
    {
        var points = GetHistory(range);
        var dir = Path.GetDirectoryName(filePath);
        if (!string.IsNullOrWhiteSpace(dir))
        {
            Directory.CreateDirectory(dir);
        }

        var sb = new StringBuilder(points.Length * 96 + 160);
        sb.AppendLine("TimestampUtc,CpuPercent,RamPercent,GpuPercent,DefenderCpuPercent,MinimalAdCpuPercent,DiskReadMBps,DiskWriteMBps,NetDownKBps,NetUpKBps");

        foreach (ref readonly var p in points.AsSpan())
        {
            var ts = new DateTimeOffset(p.TimestampUtcTicks, TimeSpan.Zero).ToString("O", CultureInfo.InvariantCulture);
            string gpuStr = p.GpuPercent >= 0 ? p.GpuPercent.ToString("0.00", CultureInfo.InvariantCulture) : "N/A";
            sb.Append(ts).Append(',')
              .Append(p.CpuPercent.ToString("0.00", CultureInfo.InvariantCulture)).Append(',')
              .Append(p.RamPercent.ToString("0.00", CultureInfo.InvariantCulture)).Append(',')
              .Append(gpuStr).Append(',')
              .Append(p.DefenderCpuPercent.ToString("0.00", CultureInfo.InvariantCulture)).Append(',')
              .Append(p.MinimalAdCpuPercent.ToString("0.00", CultureInfo.InvariantCulture)).Append(',')
              .Append(p.DiskReadMBps.ToString("0.00", CultureInfo.InvariantCulture)).Append(',')
              .Append(p.DiskWriteMBps.ToString("0.00", CultureInfo.InvariantCulture)).Append(',')
              .Append(p.NetDownKBps.ToString("0.00", CultureInfo.InvariantCulture)).Append(',')
              .AppendLine(p.NetUpKBps.ToString("0.00", CultureInfo.InvariantCulture));
        }

        File.WriteAllText(filePath, sb.ToString(), new UTF8Encoding(encoderShouldEmitUTF8Identifier: true));
    }

    public void Clear()
    {
        lock (_sync)
        {
            _tier1.Clear();
            _tier2.Clear();
            _tier3.Clear();
            _tier3DefPeaks.Clear();
            _tier3DefAvgs.Clear();
            _t2StartTicks = 0;
            _t3StartTicks = 0;
            _t2Acc = default;
            _t3Acc = default;
            _cachedTier3DefSum = 0;
            _cachedTier3DefCount = 0;
            _cachedTier3DefPeak = 0;
            _def24hAvg = 0;
            _def24hPeak = 0;
        }
    }

    private void RecomputeTier3DefenderCacheLocked()
    {
        int maxBuckets = Math.Min(1440, _retentionHours * 60);
        double sum = 0;
        int count = 0;
        double peak = 0;

        if (_tier3DefAvgs.Count > 0)
        {
            int n = _tier3DefAvgs.CopyRecentTo(_defScratch.AsSpan(0, maxBuckets));
            for (int i = 0; i < n; i++)
            {
                sum += _defScratch[i];
                count++;
            }

            int np = _tier3DefPeaks.CopyRecentTo(_defScratch.AsSpan(0, maxBuckets));
            for (int i = 0; i < np; i++)
            {
                if (_defScratch[i] > peak) peak = _defScratch[i];
            }
        }

        _cachedTier3DefSum = sum;
        _cachedTier3DefCount = count;
        _cachedTier3DefPeak = peak;
    }

    private void UpdateDefender24hStatsLocked()
    {
        double sum = _cachedTier3DefSum;
        int count = _cachedTier3DefCount;
        double peak = _cachedTier3DefPeak;

        // Include current in-progress minute accumulator so stats are immediately accurate in the first minute
        if (_t3Acc.Count > 0)
        {
            double curAvg = _t3Acc.DefenderSum / _t3Acc.Count;
            sum += curAvg;
            count++;
            if (_t3Acc.MaxDefenderCpu > peak)
            {
                peak = _t3Acc.MaxDefenderCpu;
            }
        }

        _def24hAvg = count > 0 ? sum / count : 0.0;
        _def24hPeak = peak;
    }

    private struct BucketAccumulator
    {
        public int Count;
        public double CpuSum;
        public double RamSum;
        public double GpuSum;
        public int GpuCount;
        public double DefenderSum;
        public float MaxDefenderCpu;
        public double MinimalAdSum;
        public double DiskReadSum;
        public double DiskWriteSum;
        public double NetDownSum;
        public double NetUpSum;

        public void Add(in PerfHistoryPoint p)
        {
            Count++;
            CpuSum += p.CpuPercent;
            RamSum += p.RamPercent;
            if (p.GpuPercent >= 0)
            {
                GpuSum += p.GpuPercent;
                GpuCount++;
            }
            DefenderSum += p.DefenderCpuPercent;
            if (p.DefenderCpuPercent > MaxDefenderCpu)
            {
                MaxDefenderCpu = p.DefenderCpuPercent;
            }
            MinimalAdSum += p.MinimalAdCpuPercent;
            DiskReadSum += p.DiskReadMBps;
            DiskWriteSum += p.DiskWriteMBps;
            NetDownSum += p.NetDownKBps;
            NetUpSum += p.NetUpKBps;
        }

        public PerfHistoryPoint Flush(long timestampTicks)
        {
            int c = Math.Max(1, Count);
            var result = new PerfHistoryPoint
            {
                TimestampUtcTicks = timestampTicks,
                CpuPercent = (float)(CpuSum / c),
                RamPercent = (float)(RamSum / c),
                GpuPercent = GpuCount > 0 ? (float)(GpuSum / GpuCount) : -1f,
                DefenderCpuPercent = (float)(DefenderSum / c),
                MinimalAdCpuPercent = (float)(MinimalAdSum / c),
                DiskReadMBps = (float)(DiskReadSum / c),
                DiskWriteMBps = (float)(DiskWriteSum / c),
                NetDownKBps = (float)(NetDownSum / c),
                NetUpKBps = (float)(NetUpSum / c)
            };
            this = default;
            return result;
        }
    }
}
