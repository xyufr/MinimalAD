using System.Diagnostics;
using System.Management;
using System.Runtime.InteropServices;
using Microsoft.Win32;
using static MinimalAD.Core.Performance.NativePerformanceApi;

namespace MinimalAD.Core.Performance;

/// <summary>
/// High-efficiency native Windows metrics collector.
/// Hot path uses only Win32/NT/PDH/IPHelper APIs (zero WMI, zero PowerShell).
/// Low-frequency paths (temperatures &amp; Defender WMI status) run on slow cached intervals
/// with circuit breakers when hardware sensors or admin rights are unavailable.
/// </summary>
public sealed class SystemMetricsCollector : IDisposable
{
    private static readonly string[] DevToolProcessPrefixes =
    {
        "devenv", "msbuild", "dotnet", "nuget", "vbcscompiler",
        "servicehub", "vstest", "testhost", "cl.exe", "link.exe", "csc.exe", "vbc.exe",
        "cargo", "rustc", "node.exe", "esbuild", "tsc", "webpack", "vite", "rider", "code.exe"
    };

    private static readonly int SizeOfCorePerfInfo = Marshal.SizeOf<SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION>();
    private static readonly int SizeOfPowerInfo = Marshal.SizeOf<PROCESSOR_POWER_INFORMATION>();
    private static readonly uint SizeOfMemoryStatusEx = (uint)Marshal.SizeOf<MEMORYSTATUSEX>();
    private static readonly int SizeOfPdhCounterValueItem = Marshal.SizeOf<PDH_FMT_COUNTERVALUE_ITEM>();

    private readonly int _logicalCoreCount = Math.Max(1, Environment.ProcessorCount);
    private readonly int _currentPid = Environment.ProcessId;

    // CPU total (GetSystemTimes)
    private bool _hasPrevSysTimes;
    private ulong _prevIdle;
    private ulong _prevKernel;
    private ulong _prevUser;

    // CPU per-core (NtQuerySystemInformation class 8)
    private readonly IntPtr _coreInfoBuffer;
    private readonly uint _coreInfoBufferSize;
    private readonly long[] _prevCoreIdle;
    private readonly long[] _prevCoreKernel;
    private readonly long[] _prevCoreUser;
    private readonly float[] _perCoreCpu;
    private bool _hasPrevCoreTimes;

    // CPU Frequency (CallNtPowerInformation class 11)
    private readonly PROCESSOR_POWER_INFORMATION[] _powerInfo;

    // Process table (NtQuerySystemInformation class 5) — reused unmanaged buffer
    private IntPtr _procBuffer;
    private uint _procBufferSize = 512 * 1024;
    private readonly Dictionary<int, ProcPrevSample> _prevProcSamples = new(256);
    private readonly List<int> _stalePidScratch = new(64);
    private readonly List<ProcessMetricEntry> _procScratch = new(256);
    private int _sampleGeneration;
    private long _lastProcSampleTimestamp;

    // Cached process-table metrics for adaptive 2s cadence when idle & detail panel closed (halves kernel walk overhead)
    private bool _cachedDefFound;
    private double _cachedDefCpu;
    private double _cachedDefMemMb;
    private double _cachedDefReadBps;
    private double _cachedDefWriteBps;
    private double _cachedAvTotalCpu;
    private double _cachedAvTotalMemMb;
    private double _cachedAvUiCpu;
    private double _cachedAvUiMemMb;
    private double _cachedAvSvcCpu;
    private double _cachedAvSvcMemMb;

    // Network (GetIfTable2)
    private bool _hasPrevNet;
    private ulong _prevNetInBytes;
    private ulong _prevNetOutBytes;
    private long _prevNetTimestamp;

    // PDH Disk + CPU Performance (lazy-initialized only when Disk or Detail Panel is active)
    private IntPtr _basePdhQuery;
    private IntPtr _diskReadCounter;
    private IntPtr _diskWriteCounter;
    private IntPtr _cpuPerfCounter;
    private bool _basePdhInitialized;
    private bool _basePdhPrimed;

    // PDH GPU (separate query — lazy-initialized only when GPU is enabled or Detail Panel is open)
    private IntPtr _gpuPdhQuery;
    private IntPtr _gpuEngineCounter;
    private IntPtr _gpuDedicatedMemCounter;
    private IntPtr _gpuPdhBuffer;
    private uint _gpuPdhBufferSize;
    private bool _gpuPdhPrimed;
    private bool _gpuPdhInitialized;

    // GPU Adapter metadata (lazy DXGI + optional NVML — avoids loading GPU driver DLLs unless GPU/Detail is used)
    private bool _gpuMetaInitialized;
    private string _gpuName = "N/A";
    private double? _gpuTotalVramMb;
    private OptionalNvmlReader? _nvml;

    // Low-frequency cached sensors & Defender status
    private readonly object _slowCacheLock = new();
    private double? _cachedCpuTempC;
    private double? _cachedGpuTempC;
    private double? _cachedSsdTempC;
    private DefenderRunningMode _cachedDefenderMode = DefenderRunningMode.Unknown;
    private bool? _cachedDefenderRtp;

    private bool _cpuTempSupported = true;
    private bool _ssdTempIoctlSupported = true;
    private bool _ssdTempWmiSupported = true;
    private long _lastTempRefreshTicks;
    private long _lastDefenderStatusRefreshTicks;
    private int _slowTempRefreshInFlight;
    private int _slowDefenderRefreshInFlight;

    private bool _disposed;

    public SystemMetricsCollector()
    {
        _coreInfoBufferSize = (uint)(SizeOfCorePerfInfo * _logicalCoreCount);
        _coreInfoBuffer = Marshal.AllocHGlobal((int)_coreInfoBufferSize);
        _prevCoreIdle = new long[_logicalCoreCount];
        _prevCoreKernel = new long[_logicalCoreCount];
        _prevCoreUser = new long[_logicalCoreCount];
        _perCoreCpu = new float[_logicalCoreCount];
        _powerInfo = new PROCESSOR_POWER_INFORMATION[_logicalCoreCount];
        _procBuffer = Marshal.AllocHGlobal((int)_procBufferSize);

        // Prime lightweight native baselines (GetSystemTimes + NtQuerySystemInformation)
        // Heavy DLLs (DXGI, NVML, PDH, WMI) are lazy-loaded only when needed to keep idle RAM < 15 MB & CPU < 0.1%.
        PrimeBaselines();
        RefreshDefenderStatusFromRegistry();
    }

    public int LogicalCoreCount => _logicalCoreCount;

    private void EnsureBasePdhInitialized()
    {
        if (_basePdhInitialized) return;
        _basePdhInitialized = true;
        try
        {
            if (PdhOpenQueryW(null, IntPtr.Zero, out _basePdhQuery) == 0 && _basePdhQuery != IntPtr.Zero)
            {
                PdhAddEnglishCounterW(_basePdhQuery, @"\PhysicalDisk(_Total)\Disk Read Bytes/sec", IntPtr.Zero, out _diskReadCounter);
                PdhAddEnglishCounterW(_basePdhQuery, @"\PhysicalDisk(_Total)\Disk Write Bytes/sec", IntPtr.Zero, out _diskWriteCounter);
                PdhAddEnglishCounterW(_basePdhQuery, @"\Processor Information(_Total)\% Processor Performance", IntPtr.Zero, out _cpuPerfCounter);
                if (PdhCollectQueryData(_basePdhQuery) == 0)
                {
                    _basePdhPrimed = true;
                }
            }
        }
        catch
        {
            CloseBasePdh();
        }
    }

    private void EnsureGpuMetadataInitialized()
    {
        if (_gpuMetaInitialized) return;
        _gpuMetaInitialized = true;

        var (gpuName, vramMb, _) = QueryPrimaryGpuAdapter();
        _gpuName = gpuName;
        _gpuTotalVramMb = vramMb;
        _nvml = new OptionalNvmlReader();
    }

    private void EnsureGpuPdhInitialized()
    {
        if (_gpuPdhInitialized) return;
        _gpuPdhInitialized = true;

        try
        {
            if (PdhOpenQueryW(null, IntPtr.Zero, out _gpuPdhQuery) == 0 && _gpuPdhQuery != IntPtr.Zero)
            {
                PdhAddEnglishCounterW(_gpuPdhQuery, @"\GPU Engine(*)\Utilization Percentage", IntPtr.Zero, out _gpuEngineCounter);
                PdhAddEnglishCounterW(_gpuPdhQuery, @"\GPU Adapter Memory(*)\Dedicated Usage", IntPtr.Zero, out _gpuDedicatedMemCounter);
                if (PdhCollectQueryData(_gpuPdhQuery) == 0)
                {
                    _gpuPdhPrimed = true;
                }
            }
        }
        catch
        {
            CloseGpuPdh();
        }
    }

    private void PrimeBaselines()
    {
        SampleTotalCpu();
        SampleProcesses(
            collectTopProcesses: false,
            out _, out _, out _, out _, out _,
            out _, out _, out _, out _, out _, out _,
            out _, out _, out _);
    }

    /// <summary>
    /// Captures a complete real-time system snapshot.
    /// Heavy sections (per-core CPU, GPU counters, top-10 process rankings) are skipped
    /// unless requested by active taskbar metrics or an open Detail Panel.
    /// </summary>
    public PerformanceSnapshot Sample(
        bool includePerCore,
        bool includeGpu,
        bool includeDisk,
        bool includeNetwork,
        bool includeTopProcesses,
        double defender24hAvg,
        double defender24hPeak)
    {
        var nowUtc = DateTimeOffset.UtcNow;
        long nowTicks = Environment.TickCount64;

        // 1. CPU Total + optional per-core
        double cpuPct = SampleTotalCpu();
        float[] perCore = Array.Empty<float>();
        if (includePerCore)
        {
            SamplePerCoreCpu();
            perCore = new float[_logicalCoreCount];
            Array.Copy(_perCoreCpu, perCore, _logicalCoreCount);
        }

        // 2. RAM (GlobalMemoryStatusEx — < 0.01ms)
        SampleMemory(out double ramPct, out double ramUsedGb, out double ramTotalGb);

        // 3. Base PDH (Disk + CPU Turbo performance) — only collect if needed
        double diskRead = 0;
        double diskWrite = 0;
        double? cpuPerfFactor = null;
        if (includeDisk || includePerCore)
        {
            SampleBasePdh(includeDisk, out diskRead, out diskWrite, out cpuPerfFactor);
        }

        double? cpuFreqMhz = includePerCore ? SampleCpuFrequencyMhz(cpuPerfFactor) : null;

        // 4. Network (GetIfTable2 — only if enabled or detail open)
        double netDown = 0;
        double netUp = 0;
        if (includeNetwork)
        {
            SampleNetwork(out netDown, out netUp);
        }

        // 5. GPU (only if enabled or detail open)
        double? gpuPct = null;
        double? gpuVramPct = null;
        double? gpuVramUsedMb = null;
        double? gpuVramTotalMb = _gpuTotalVramMb;
        if (includeGpu)
        {
            SampleGpu(out gpuPct, out gpuVramUsedMb, ref gpuVramTotalMb, out gpuVramPct);
        }

        // 6. Processes: MsMpEng.exe (Defender), MinimalAD UI/Service, and optional Top 10 lists
        // When Detail Panel is closed and Defender is calm (<15%), sample kernel process table at ~2s cadence
        // to keep average CPU strictly < 0.1% even on 4-core CPUs while keeping CPU/RAM at full 1s cadence.
        bool defFound;
        double defCpu, defMemMb, defReadBps, defWriteBps;
        double avTotalCpu, avTotalMemMb, avUiCpu, avUiMemMb, avSvcCpu, avSvcMemMb;
        IReadOnlyList<ProcessMetricEntry> topCpu, topMem, topDisk;

        double sinceLastProcSec = _lastProcSampleTimestamp > 0
            ? (Stopwatch.GetTimestamp() - _lastProcSampleTimestamp) / (double)Stopwatch.Frequency
            : 99.0;

        bool runProcWalk = includeTopProcesses || _cachedDefCpu >= 15.0 || sinceLastProcSec >= 1.9;
        if (runProcWalk)
        {
            SampleProcesses(
                includeTopProcesses,
                out defFound,
                out defCpu,
                out defMemMb,
                out defReadBps,
                out defWriteBps,
                out avTotalCpu,
                out avTotalMemMb,
                out avUiCpu,
                out avUiMemMb,
                out avSvcCpu,
                out avSvcMemMb,
                out topCpu,
                out topMem,
                out topDisk);

            _cachedDefFound = defFound;
            _cachedDefCpu = defCpu;
            _cachedDefMemMb = defMemMb;
            _cachedDefReadBps = defReadBps;
            _cachedDefWriteBps = defWriteBps;
            _cachedAvTotalCpu = avTotalCpu;
            _cachedAvTotalMemMb = avTotalMemMb;
            _cachedAvUiCpu = avUiCpu;
            _cachedAvUiMemMb = avUiMemMb;
            _cachedAvSvcCpu = avSvcCpu;
            _cachedAvSvcMemMb = avSvcMemMb;
        }
        else
        {
            defFound = _cachedDefFound;
            defCpu = _cachedDefCpu;
            defMemMb = _cachedDefMemMb;
            defReadBps = _cachedDefReadBps;
            defWriteBps = _cachedDefWriteBps;
            avTotalCpu = _cachedAvTotalCpu;
            avTotalMemMb = _cachedAvTotalMemMb;
            avUiCpu = _cachedAvUiCpu;
            avUiMemMb = _cachedAvUiMemMb;
            avSvcCpu = _cachedAvSvcCpu;
            avSvcMemMb = _cachedAvSvcMemMb;
            topCpu = Array.Empty<ProcessMetricEntry>();
            topMem = Array.Empty<ProcessMetricEntry>();
            topDisk = Array.Empty<ProcessMetricEntry>();
        }

        // 7. Trigger low-frequency refreshes (zero WMI when Detail Panel is closed!)
        if (includePerCore && (nowTicks - _lastTempRefreshTicks >= 10_000 || _lastTempRefreshTicks == 0))
        {
            TriggerLowFrequencyTempRefreshAsync();
        }
        if (nowTicks - _lastDefenderStatusRefreshTicks >= 60_000)
        {
            if (includePerCore)
            {
                TriggerDefenderStatusRefreshAsync();
            }
            else
            {
                RefreshDefenderStatusFromRegistry();
            }
        }

        double? cpuTemp;
        double? gpuTemp;
        double? ssdTemp;
        DefenderRunningMode defMode;
        bool? defRtp;
        lock (_slowCacheLock)
        {
            cpuTemp = _cachedCpuTempC;
            gpuTemp = _cachedGpuTempC;
            ssdTemp = _cachedSsdTempC;
            defMode = _cachedDefenderMode;
            defRtp = _cachedDefenderRtp;
        }

        return new PerformanceSnapshot
        {
            CapturedUtc = nowUtc,
            CpuPercent = Math.Round(cpuPct, 1),
            CpuFrequencyMhz = cpuFreqMhz.HasValue ? Math.Round(cpuFreqMhz.Value, 0) : null,
            CpuTemperatureC = cpuTemp,
            PerCoreCpuPercent = perCore,

            RamPercent = Math.Round(ramPct, 1),
            RamUsedGb = Math.Round(ramUsedGb, 2),
            RamTotalGb = Math.Round(ramTotalGb, 2),

            GpuName = _gpuName,
            GpuPercent = gpuPct.HasValue ? Math.Round(gpuPct.Value, 1) : null,
            GpuTemperatureC = gpuTemp,
            GpuVramPercent = gpuVramPct.HasValue ? Math.Round(gpuVramPct.Value, 1) : null,
            GpuVramUsedMb = gpuVramUsedMb.HasValue ? Math.Round(gpuVramUsedMb.Value, 0) : null,
            GpuVramTotalMb = gpuVramTotalMb.HasValue ? Math.Round(gpuVramTotalMb.Value, 0) : null,

            DiskReadBytesPerSec = Math.Max(0, diskRead),
            DiskWriteBytesPerSec = Math.Max(0, diskWrite),
            SsdTemperatureC = ssdTemp,

            NetDownloadBytesPerSec = Math.Max(0, netDown),
            NetUploadBytesPerSec = Math.Max(0, netUp),

            DefenderProcessFound = defFound,
            DefenderCpuPercent = Math.Round(defCpu, 2),
            DefenderMemoryMb = Math.Round(defMemMb, 1),
            DefenderDiskReadBytesPerSec = Math.Max(0, defReadBps),
            DefenderDiskWriteBytesPerSec = Math.Max(0, defWriteBps),
            Defender24hAvgCpu = Math.Round(defender24hAvg, 2),
            Defender24hPeakCpu = Math.Round(defender24hPeak, 2),
            DefenderMode = defMode,
            DefenderRealTimeProtectionEnabled = defRtp,

            MinimalAdCpuPercent = Math.Round(avTotalCpu, 2),
            MinimalAdMemoryMb = Math.Round(avTotalMemMb, 1),
            MinimalAdUiCpuPercent = Math.Round(avUiCpu, 2),
            MinimalAdUiMemoryMb = Math.Round(avUiMemMb, 1),
            MinimalAdServiceCpuPercent = Math.Round(avSvcCpu, 2),
            MinimalAdServiceMemoryMb = Math.Round(avSvcMemMb, 1),

            TopCpuProcesses = topCpu,
            TopMemoryProcesses = topMem,
            TopDiskProcesses = topDisk
        };
    }

    private double SampleTotalCpu()
    {
        if (!GetSystemTimes(out var idleFt, out var kernelFt, out var userFt))
        {
            return 0;
        }

        ulong idle = idleFt.ToUInt64();
        ulong kernel = kernelFt.ToUInt64();
        ulong user = userFt.ToUInt64();

        if (!_hasPrevSysTimes)
        {
            _prevIdle = idle;
            _prevKernel = kernel;
            _prevUser = user;
            _hasPrevSysTimes = true;
            return 0;
        }

        ulong dIdle = idle >= _prevIdle ? idle - _prevIdle : 0;
        ulong dKernel = kernel >= _prevKernel ? kernel - _prevKernel : 0;
        ulong dUser = user >= _prevUser ? user - _prevUser : 0;

        _prevIdle = idle;
        _prevKernel = kernel;
        _prevUser = user;

        ulong total = dKernel + dUser;
        if (total == 0)
        {
            return 0;
        }

        double busy = total > dIdle ? (total - dIdle) : 0;
        return Math.Clamp((busy / total) * 100.0, 0.0, 100.0);
    }

    private void SamplePerCoreCpu()
    {
        uint status = NtQuerySystemInformation(
            SystemProcessorPerformanceInformation,
            _coreInfoBuffer,
            _coreInfoBufferSize,
            out _);

        if (status != 0)
        {
            return;
        }

        int stride = SizeOfCorePerfInfo;
        for (int i = 0; i < _logicalCoreCount; i++)
        {
            IntPtr ptr = IntPtr.Add(_coreInfoBuffer, i * stride);
            long idle = Marshal.ReadInt64(ptr, 0);
            long kernel = Marshal.ReadInt64(ptr, 8);
            long user = Marshal.ReadInt64(ptr, 16);

            if (_hasPrevCoreTimes)
            {
                long dIdle = Math.Max(0, idle - _prevCoreIdle[i]);
                long dKernel = Math.Max(0, kernel - _prevCoreKernel[i]);
                long dUser = Math.Max(0, user - _prevCoreUser[i]);
                long total = dKernel + dUser;
                _perCoreCpu[i] = total > 0
                    ? (float)Math.Clamp(((total - dIdle) / (double)total) * 100.0, 0.0, 100.0)
                    : 0f;
            }

            _prevCoreIdle[i] = idle;
            _prevCoreKernel[i] = kernel;
            _prevCoreUser[i] = user;
        }

        _hasPrevCoreTimes = true;
    }

    private double? SampleCpuFrequencyMhz(double? pdhPerfPercent)
    {
        try
        {
            uint size = (uint)(SizeOfPowerInfo * _powerInfo.Length);
            if (CallNtPowerInformation(ProcessorInformation, IntPtr.Zero, 0, _powerInfo, size) != 0)
            {
                return null;
            }

            double sumCur = 0;
            double sumMax = 0;
            for (int i = 0; i < _powerInfo.Length; i++)
            {
                sumCur += _powerInfo[i].CurrentMhz;
                sumMax += _powerInfo[i].MaxMhz;
            }

            double avgCur = sumCur / _powerInfo.Length;
            double avgMax = sumMax / _powerInfo.Length;

            // On modern Intel/AMD CPUs with Turbo Boost, Task Manager computes frequency as BaseMHz * (% Processor Performance / 100)
            if (pdhPerfPercent is > 1.0 and < 300.0 && avgMax > 0)
            {
                return avgMax * (pdhPerfPercent.Value / 100.0);
            }

            return avgCur > 0 ? avgCur : (avgMax > 0 ? avgMax : null);
        }
        catch
        {
            return null;
        }
    }

    private static void SampleMemory(out double percent, out double usedGb, out double totalGb)
    {
        var mem = new MEMORYSTATUSEX { dwLength = SizeOfMemoryStatusEx };
        if (GlobalMemoryStatusEx(ref mem) && mem.ullTotalPhys > 0)
        {
            ulong usedBytes = mem.ullTotalPhys - mem.ullAvailPhys;
            const double gbDiv = 1024.0 * 1024.0 * 1024.0;
            totalGb = mem.ullTotalPhys / gbDiv;
            usedGb = usedBytes / gbDiv;
            percent = Math.Clamp((usedBytes * 100.0) / mem.ullTotalPhys, 0.0, 100.0);
            return;
        }

        percent = 0;
        usedGb = 0;
        totalGb = 0;
    }

    private void SampleBasePdh(bool needDisk, out double diskReadBps, out double diskWriteBps, out double? cpuPerfPct)
    {
        diskReadBps = 0;
        diskWriteBps = 0;
        cpuPerfPct = null;

        EnsureBasePdhInitialized();
        if (_basePdhQuery == IntPtr.Zero) return;

        if (PdhCollectQueryData(_basePdhQuery) != 0)
        {
            return;
        }

        if (!_basePdhPrimed)
        {
            _basePdhPrimed = true;
            return;
        }

        if (needDisk)
        {
            if (_diskReadCounter != IntPtr.Zero &&
                PdhGetFormattedCounterValue(_diskReadCounter, PDH_FMT_DOUBLE, out _, out var rVal) == 0 &&
                rVal.CStatus == 0)
            {
                diskReadBps = Math.Max(0, rVal.DoubleValue);
            }

            if (_diskWriteCounter != IntPtr.Zero &&
                PdhGetFormattedCounterValue(_diskWriteCounter, PDH_FMT_DOUBLE, out _, out var wVal) == 0 &&
                wVal.CStatus == 0)
            {
                diskWriteBps = Math.Max(0, wVal.DoubleValue);
            }
        }

        if (_cpuPerfCounter != IntPtr.Zero &&
            PdhGetFormattedCounterValue(_cpuPerfCounter, PDH_FMT_DOUBLE | PDH_FMT_NOCAP100, out _, out var pVal) == 0 &&
            pVal.CStatus == 0)
        {
            cpuPerfPct = pVal.DoubleValue;
        }
    }

    private void SampleNetwork(out double downloadBps, out double uploadBps)
    {
        downloadBps = 0;
        uploadBps = 0;

        IntPtr tablePtr = IntPtr.Zero;
        try
        {
            if (GetIfTable2(out tablePtr) != 0 || tablePtr == IntPtr.Zero)
            {
                return;
            }

            uint numEntries = (uint)Marshal.ReadInt32(tablePtr, 0);
            // MIB_IF_TABLE2 has 4 bytes NumEntries + 4 bytes alignment padding -> Table starts at offset 8 on x64
            IntPtr rowPtr = IntPtr.Add(tablePtr, 8);
            ulong totalIn = 0;
            ulong totalOut = 0;

            for (uint i = 0; i < numEntries; i++)
            {
                uint ifType = (uint)Marshal.ReadInt32(rowPtr, MIB_IF_ROW2_OFFSET_TYPE);
                byte flags = Marshal.ReadByte(rowPtr, MIB_IF_ROW2_OFFSET_FLAGS);
                uint operStatus = (uint)Marshal.ReadInt32(rowPtr, MIB_IF_ROW2_OFFSET_OPERSTATUS);

                bool isHardware = (flags & 0x01) != 0;
                bool isFilter = (flags & 0x02) != 0;

                if (operStatus == IF_OPER_STATUS_UP &&
                    isHardware &&
                    !isFilter &&
                    ifType != IF_TYPE_SOFTWARE_LOOPBACK &&
                    ifType != IF_TYPE_TUNNEL)
                {
                    totalIn += (ulong)Marshal.ReadInt64(rowPtr, MIB_IF_ROW2_OFFSET_INOCTETS);
                    totalOut += (ulong)Marshal.ReadInt64(rowPtr, MIB_IF_ROW2_OFFSET_OUTOCTETS);
                }

                rowPtr = IntPtr.Add(rowPtr, MIB_IF_ROW2_SIZE);
            }

            long nowTs = Stopwatch.GetTimestamp();
            if (_hasPrevNet && nowTs > _prevNetTimestamp)
            {
                double elapsedSec = (nowTs - _prevNetTimestamp) / (double)Stopwatch.Frequency;
                if (elapsedSec > 0.05)
                {
                    if (totalIn >= _prevNetInBytes)
                        downloadBps = (totalIn - _prevNetInBytes) / elapsedSec;
                    if (totalOut >= _prevNetOutBytes)
                        uploadBps = (totalOut - _prevNetOutBytes) / elapsedSec;
                }
            }

            _prevNetInBytes = totalIn;
            _prevNetOutBytes = totalOut;
            _prevNetTimestamp = nowTs;
            _hasPrevNet = true;
        }
        catch
        {
            // Ignore transient interface table errors
        }
        finally
        {
            if (tablePtr != IntPtr.Zero)
            {
                FreeMibTable(tablePtr);
            }
        }
    }

    private void SampleGpu(
        out double? gpuPercent,
        out double? vramUsedMb,
        ref double? vramTotalMb,
        out double? vramPercent)
    {
        gpuPercent = null;
        vramUsedMb = null;
        vramPercent = null;

        // Primary: Windows GPU Performance Counters via PDH
        EnsureGpuMetadataInitialized();
        vramTotalMb ??= _gpuTotalVramMb;
        EnsureGpuPdhInitialized();
        if (_gpuPdhQuery != IntPtr.Zero && PdhCollectQueryData(_gpuPdhQuery) == 0)
        {
            if (_gpuPdhPrimed)
            {
                if (_gpuEngineCounter != IntPtr.Zero &&
                    TrySumPdhCounterArray(_gpuEngineCounter, out double engineSum, out int validItems) &&
                    validItems > 0)
                {
                    gpuPercent = Math.Clamp(engineSum, 0.0, 100.0);
                }

                if (_gpuDedicatedMemCounter != IntPtr.Zero &&
                    TryMaxPdhCounterArray(_gpuDedicatedMemCounter, out double maxDedicatedBytes) &&
                    maxDedicatedBytes >= 0)
                {
                    vramUsedMb = maxDedicatedBytes / (1024.0 * 1024.0);
                }
            }
            else
            {
                _gpuPdhPrimed = true;
            }
        }

        // Supplement / fallback via optional NVML (for NVIDIA GPUs if PDH returns 0/null or for exact dedicated VRAM)
        if (_nvml is { IsAvailable: true })
        {
            var (nvGpu, nvUsedMb, nvTotalMb) = _nvml.ReadUtilizationAndMemory();
            if (!gpuPercent.HasValue && nvGpu.HasValue)
            {
                gpuPercent = nvGpu;
            }
            if (!vramUsedMb.HasValue && nvUsedMb.HasValue)
            {
                vramUsedMb = nvUsedMb;
            }
            if (!vramTotalMb.HasValue && nvTotalMb.HasValue)
            {
                vramTotalMb = nvTotalMb;
            }
        }

        if (vramUsedMb.HasValue && vramTotalMb is > 0)
        {
            vramPercent = Math.Clamp((vramUsedMb.Value / vramTotalMb.Value) * 100.0, 0.0, 100.0);
        }
    }

    private bool TrySumPdhCounterArray(IntPtr counter, out double sum, out int validCount)
    {
        sum = 0;
        validCount = 0;
        if (!FetchPdhCounterArray(counter, out uint itemCount))
        {
            return false;
        }

        int stride = SizeOfPdhCounterValueItem;
        for (uint i = 0; i < itemCount; i++)
        {
            IntPtr itemPtr = IntPtr.Add(_gpuPdhBuffer, (int)(i * stride));
            // PDH_FMT_COUNTERVALUE starts after IntPtr SzName (offset 8 on x64)
            uint cStatus = (uint)Marshal.ReadInt32(itemPtr, IntPtr.Size);
            if (cStatus == 0)
            {
                double val = BitConverter.Int64BitsToDouble(Marshal.ReadInt64(itemPtr, IntPtr.Size + 8));
                if (!double.IsNaN(val) && !double.IsInfinity(val) && val >= 0)
                {
                    sum += val;
                    validCount++;
                }
            }
        }
        return true;
    }

    private bool TryMaxPdhCounterArray(IntPtr counter, out double maxVal)
    {
        maxVal = -1;
        if (!FetchPdhCounterArray(counter, out uint itemCount))
        {
            return false;
        }

        int stride = SizeOfPdhCounterValueItem;
        for (uint i = 0; i < itemCount; i++)
        {
            IntPtr itemPtr = IntPtr.Add(_gpuPdhBuffer, (int)(i * stride));
            uint cStatus = (uint)Marshal.ReadInt32(itemPtr, IntPtr.Size);
            if (cStatus == 0)
            {
                double val = BitConverter.Int64BitsToDouble(Marshal.ReadInt64(itemPtr, IntPtr.Size + 8));
                if (!double.IsNaN(val) && !double.IsInfinity(val) && val > maxVal)
                {
                    maxVal = val;
                }
            }
        }
        return maxVal >= 0;
    }

    private bool FetchPdhCounterArray(IntPtr counter, out uint itemCount)
    {
        itemCount = 0;
        uint bufSize = _gpuPdhBufferSize;
        uint rc = PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, ref bufSize, out itemCount, _gpuPdhBuffer);
        if (rc == PDH_MORE_DATA)
        {
            uint newSize = Math.Max(bufSize + 4096, 32768);
            if (_gpuPdhBuffer != IntPtr.Zero)
            {
                Marshal.FreeHGlobal(_gpuPdhBuffer);
            }
            _gpuPdhBuffer = Marshal.AllocHGlobal((int)newSize);
            _gpuPdhBufferSize = newSize;
            bufSize = newSize;
            rc = PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, ref bufSize, out itemCount, _gpuPdhBuffer);
        }
        return rc == 0;
    }

    /// <summary>
    /// Single native NtQuerySystemInformation(SystemProcessInformation) call.
    /// Reads MsMpEng.exe (even though it is AM-PPL!), MinimalAD UI/Service, and optional Top-10 rankings
    /// with near-zero managed allocations in fast mode.
    /// </summary>
    private void SampleProcesses(
        bool collectTopProcesses,
        out bool defenderFound,
        out double defenderCpuPct,
        out double defenderMemMb,
        out double defenderReadBps,
        out double defenderWriteBps,
        out double avTotalCpuPct,
        out double avTotalMemMb,
        out double avUiCpuPct,
        out double avUiMemMb,
        out double avSvcCpuPct,
        out double avSvcMemMb,
        out IReadOnlyList<ProcessMetricEntry> topCpu,
        out IReadOnlyList<ProcessMetricEntry> topMem,
        out IReadOnlyList<ProcessMetricEntry> topDisk)
    {
        defenderFound = false;
        defenderCpuPct = 0;
        defenderMemMb = 0;
        defenderReadBps = 0;
        defenderWriteBps = 0;
        avTotalCpuPct = 0;
        avTotalMemMb = 0;
        avUiCpuPct = 0;
        avUiMemMb = 0;
        avSvcCpuPct = 0;
        avSvcMemMb = 0;
        topCpu = Array.Empty<ProcessMetricEntry>();
        topMem = Array.Empty<ProcessMetricEntry>();
        topDisk = Array.Empty<ProcessMetricEntry>();

        // Fetch full process table into reused unmanaged buffer
        uint status = NtQuerySystemInformation(SystemProcessInformation, _procBuffer, _procBufferSize, out uint requiredLen);
        int retries = 0;
        while (status == STATUS_INFO_LENGTH_MISMATCH && retries++ < 4)
        {
            _procBufferSize = Math.Max(requiredLen + 65536, _procBufferSize * 2);
            Marshal.FreeHGlobal(_procBuffer);
            _procBuffer = Marshal.AllocHGlobal((int)_procBufferSize);
            status = NtQuerySystemInformation(SystemProcessInformation, _procBuffer, _procBufferSize, out requiredLen);
        }

        if (status != 0)
        {
            return;
        }

        long nowTs = Stopwatch.GetTimestamp();
        double elapsedSec = _lastProcSampleTimestamp > 0
            ? (nowTs - _lastProcSampleTimestamp) / (double)Stopwatch.Frequency
            : 0;
        _lastProcSampleTimestamp = nowTs;
        _sampleGeneration++;

        // Total 100ns CPU capacity across all logical cores during this interval
        double totalCoreTicks100Ns = elapsedSec * 10_000_000.0 * _logicalCoreCount;
        bool hasValidInterval = elapsedSec > 0.05 && totalCoreTicks100Ns > 0;

        if (collectTopProcesses)
        {
            _procScratch.Clear();
        }

        IntPtr cur = _procBuffer;
        while (true)
        {
            uint nextOffset = (uint)Marshal.ReadInt32(cur, 0);
            int pid = Marshal.ReadIntPtr(cur, 80).ToInt32();

            if (pid > 0) // Skip System Idle Process (PID 0)
            {
                ushort nameByteLen = (ushort)Marshal.ReadInt16(cur, 56);
                IntPtr nameBuf = Marshal.ReadIntPtr(cur, 64);

                if (nameByteLen > 0 && nameBuf != IntPtr.Zero)
                {
                    int charLen = Math.Min(nameByteLen / 2, 128);
                    char firstChar = (char)Marshal.ReadInt16(nameBuf, 0);

                    int targetKind = 0; // 0=other, 1=MsMpEng, 2=MinimalAD UI, 3=MinimalAD Service
                    if (pid == _currentPid)
                    {
                        targetKind = 2;
                    }
                    else if (firstChar is 'M' or 'm')
                    {
                        if (EqualsAsciiIgnoreCase(nameBuf, charLen, "MsMpEng.exe"))
                            targetKind = 1;
                        else if (EqualsAsciiIgnoreCase(nameBuf, charLen, "MinimalAD.exe") || EqualsAsciiIgnoreCase(nameBuf, charLen, "MinimalAD.UI.exe"))
                            targetKind = 2;
                        else if (EqualsAsciiIgnoreCase(nameBuf, charLen, "MinimalAD.Service.exe"))
                            targetKind = 3;
                    }

                    // Fast path: when Detail Panel is closed, skip 98%+ of processes completely (zero dictionary lookups!)
                    if (collectTopProcesses || targetKind != 0)
                    {
                        long userTime = Marshal.ReadInt64(cur, 40);
                        long kernelTime = Marshal.ReadInt64(cur, 48);
                        long totalCpu100Ns = userTime + kernelTime;
                        // Private working set, the figure Task Manager shows; the full one also counts shared DLLs.
                        ulong privateWorkingSet = (ulong)Marshal.ReadInt64(cur, 8);
                        long readBytes = Marshal.ReadInt64(cur, 232);
                        long writeBytes = Marshal.ReadInt64(cur, 240);

                        double cpuPct = 0;
                        double readBps = 0;
                        double writeBps = 0;

                        if (_prevProcSamples.TryGetValue(pid, out var prev) && hasValidInterval)
                        {
                            long dCpu = totalCpu100Ns - prev.Cpu100Ns;
                            if (dCpu > 0)
                            {
                                cpuPct = Math.Clamp((dCpu / totalCoreTicks100Ns) * 100.0, 0.0, 100.0);
                            }
                            long dRead = readBytes - prev.ReadBytes;
                            if (dRead > 0)
                            {
                                readBps = dRead / elapsedSec;
                            }
                            long dWrite = writeBytes - prev.WriteBytes;
                            if (dWrite > 0)
                            {
                                writeBps = dWrite / elapsedSec;
                            }
                        }

                        _prevProcSamples[pid] = new ProcPrevSample(totalCpu100Ns, readBytes, writeBytes, _sampleGeneration);

                        string? managedName = null;
                        if (targetKind == 1)
                        {
                            defenderFound = true;
                            defenderCpuPct += cpuPct;
                            defenderMemMb += privateWorkingSet / (1024.0 * 1024.0);
                            defenderReadBps += readBps;
                            defenderWriteBps += writeBps;
                            if (collectTopProcesses) managedName = "MsMpEng.exe";
                        }
                        else if (targetKind == 2)
                        {
                            double mb = privateWorkingSet / (1024.0 * 1024.0);
                            avUiCpuPct += cpuPct;
                            avUiMemMb += mb;
                            if (collectTopProcesses) managedName = "MinimalAD.exe";
                        }
                        else if (targetKind == 3)
                        {
                            double mb = privateWorkingSet / (1024.0 * 1024.0);
                            avSvcCpuPct += cpuPct;
                            avSvcMemMb += mb;
                            if (collectTopProcesses) managedName = "MinimalAD.Service.exe";
                        }

                        if (collectTopProcesses)
                        {
                            managedName ??= Marshal.PtrToStringUni(nameBuf, charLen) ?? $"PID {pid}";
                            double memMb = privateWorkingSet / (1024.0 * 1024.0);
                            _procScratch.Add(new ProcessMetricEntry(
                                pid,
                                managedName,
                                Math.Round(cpuPct, 2),
                                Math.Round(memMb, 1),
                                Math.Round(readBps, 0),
                                Math.Round(writeBps, 0),
                                IsDevToolProcess(managedName)));
                        }
                    }
                }
            }

            if (nextOffset == 0)
            {
                break;
            }
            cur = IntPtr.Add(cur, (int)nextOffset);
        }

        avTotalCpuPct = avUiCpuPct + avSvcCpuPct;
        avTotalMemMb = avUiMemMb + avSvcMemMb;

        // Periodically prune exited PIDs (every 15 ticks)
        if (_sampleGeneration % 15 == 0)
        {
            _stalePidScratch.Clear();
            foreach (var kv in _prevProcSamples)
            {
                if (kv.Value.Generation != _sampleGeneration)
                {
                    _stalePidScratch.Add(kv.Key);
                }
            }
            for (int i = 0; i < _stalePidScratch.Count; i++)
            {
                _prevProcSamples.Remove(_stalePidScratch[i]);
            }
        }

        if (collectTopProcesses && _procScratch.Count > 0)
        {
            topCpu = SelectTopK(_procScratch, 10, static p => p.CpuPercent);
            topMem = SelectTopK(_procScratch, 10, static p => p.MemoryMb);
            topDisk = SelectTopK(_procScratch, 10, static p => p.TotalDiskBytesPerSec);
        }
    }

    /// <summary>
    /// O(N * K) insertion selection for top-K process entries without full-list sorting buffers or LINQ overhead.
    /// </summary>
    private static ProcessMetricEntry[] SelectTopK(List<ProcessMetricEntry> source, int k, Func<ProcessMetricEntry, double> keySelector)
    {
        int n = source.Count;
        int limit = Math.Min(k, n);
        var result = new ProcessMetricEntry[limit];
        Span<double> keys = stackalloc double[limit];
        int filled = 0;

        for (int i = 0; i < n; i++)
        {
            var entry = source[i];
            double key = keySelector(entry);

            if (filled < limit)
            {
                int pos = filled;
                while (pos > 0 && key > keys[pos - 1])
                {
                    keys[pos] = keys[pos - 1];
                    result[pos] = result[pos - 1];
                    pos--;
                }
                keys[pos] = key;
                result[pos] = entry;
                filled++;
            }
            else if (key > keys[limit - 1])
            {
                int pos = limit - 1;
                while (pos > 0 && key > keys[pos - 1])
                {
                    keys[pos] = keys[pos - 1];
                    result[pos] = result[pos - 1];
                    pos--;
                }
                keys[pos] = key;
                result[pos] = entry;
            }
        }

        return result;
    }

    private static bool EqualsAsciiIgnoreCase(IntPtr unicodePtr, int charLen, string target)
    {
        if (charLen != target.Length) return false;
        for (int i = 0; i < charLen; i++)
        {
            int c = (ushort)Marshal.ReadInt16(unicodePtr, i * 2);
            int t = target[i];
            if (c != t)
            {
                if ((uint)(c - 'A') <= ('Z' - 'A')) c |= 0x20;
                if ((uint)(t - 'A') <= ('Z' - 'A')) t |= 0x20;
                if (c != t) return false;
            }
        }
        return true;
    }

    public static bool IsDevToolProcess(string processName)
    {
        if (string.IsNullOrWhiteSpace(processName)) return false;
        foreach (var prefix in DevToolProcessPrefixes)
        {
            if (processName.StartsWith(prefix, StringComparison.OrdinalIgnoreCase))
            {
                return true;
            }
        }
        return false;
    }

    // ── Low-frequency background samplers (Temperatures & Defender Mode) ───────

    private void TriggerLowFrequencyTempRefreshAsync()
    {
        if (Interlocked.Exchange(ref _slowTempRefreshInFlight, 1) != 0)
        {
            return;
        }

        _lastTempRefreshTicks = Environment.TickCount64;
        _ = Task.Run(() =>
        {
            try
            {
                if (_disposed) return;

                EnsureGpuMetadataInitialized();
                double? gpuTemp = _nvml?.ReadTemperatureC();
                double? cpuTemp = _cpuTempSupported ? TryReadAcpiCpuTempC() : null;
                double? ssdTemp = TryReadSsdTempC();

                lock (_slowCacheLock)
                {
                    _cachedGpuTempC = gpuTemp;
                    _cachedCpuTempC = cpuTemp;
                    _cachedSsdTempC = ssdTemp;
                }
            }
            catch { }
            finally
            {
                Interlocked.Exchange(ref _slowTempRefreshInFlight, 0);
            }
        });
    }

    private double? TryReadAcpiCpuTempC()
    {
        try
        {
            using var searcher = new ManagementObjectSearcher(@"root\WMI", "SELECT CurrentTemperature FROM MSAcpi_ThermalZoneTemperature");
            double? maxTemp = null;
            foreach (ManagementObject obj in searcher.Get())
            {
                if (obj["CurrentTemperature"] is not null)
                {
                    double tenthsKelvin = Convert.ToDouble(obj["CurrentTemperature"]);
                    double celsius = (tenthsKelvin / 10.0) - 273.15;
                    if (celsius > 5.0 && celsius < 125.0)
                    {
                        if (!maxTemp.HasValue || celsius > maxTemp.Value)
                        {
                            maxTemp = Math.Round(celsius, 1);
                        }
                    }
                }
            }
            if (!maxTemp.HasValue)
            {
                _cpuTempSupported = false;
            }
            return maxTemp;
        }
        catch
        {
            // Typically requires admin or unsupported ACPI thermal zone on desktop boards; disable retry churn
            _cpuTempSupported = false;
            return null;
        }
    }

    private double? TryReadSsdTempC()
    {
        if (_ssdTempIoctlSupported)
        {
            IntPtr handle = CreateFileW(
                @"\\.\PhysicalDrive0",
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                IntPtr.Zero,
                OPEN_EXISTING,
                0,
                IntPtr.Zero);

            if (handle != IntPtr.Zero && handle != new IntPtr(-1))
            {
                try
                {
                    var query = new STORAGE_PROPERTY_QUERY
                    {
                        PropertyId = 49, // StorageDeviceTemperatureProperty
                        QueryType = 0
                    };
                    if (DeviceIoControl(
                            handle,
                            IOCTL_STORAGE_QUERY_PROPERTY,
                            ref query,
                            Marshal.SizeOf<STORAGE_PROPERTY_QUERY>(),
                            out var desc,
                            Marshal.SizeOf<STORAGE_TEMPERATURE_DATA_DESCRIPTOR>(),
                            out _,
                            IntPtr.Zero) &&
                        desc.InfoCount > 0 &&
                        desc.TemperatureInfo0.Temperature > 0 &&
                        desc.TemperatureInfo0.Temperature < 120)
                    {
                        return desc.TemperatureInfo0.Temperature;
                    }
                }
                finally
                {
                    CloseHandle(handle);
                }
            }
            else
            {
                // Access denied without admin -> do not keep retrying IOCTL every 10s
                _ssdTempIoctlSupported = false;
            }
        }

        if (_ssdTempWmiSupported)
        {
            try
            {
                using var searcher = new ManagementObjectSearcher(
                    @"root\Microsoft\Windows\Storage",
                    "SELECT Temperature FROM MSFT_StorageReliabilityCounter");
                foreach (ManagementObject obj in searcher.Get())
                {
                    if (obj["Temperature"] is not null)
                    {
                        double t = Convert.ToDouble(obj["Temperature"]);
                        if (t > 0 && t < 120)
                        {
                            return Math.Round(t, 1);
                        }
                    }
                }
                _ssdTempWmiSupported = false;
            }
            catch
            {
                _ssdTempWmiSupported = false;
            }
        }

        return null;
    }

    /// <summary>
    /// Ultra-lightweight read-only registry query for Defender mode &amp; RTP status (zero WMI/COM memory overhead).
    /// </summary>
    private void RefreshDefenderStatusFromRegistry()
    {
        _lastDefenderStatusRefreshTicks = Environment.TickCount64;
        try
        {
            DefenderRunningMode mode = DefenderRunningMode.Unknown;
            bool? rtpEnabled = null;

            using (var defKey = Registry.LocalMachine.OpenSubKey(@"SOFTWARE\Microsoft\Windows Defender", writable: false))
            {
                if (defKey is not null)
                {
                    bool disabledAv = defKey.GetValue("DisableAntiVirus") is int da && da != 0;
                    bool disabledAs = defKey.GetValue("DisableAntiSpyware") is int ds && ds != 0;
                    bool passive = defKey.GetValue("PassiveMode") is int pm && pm != 0;

                    if (disabledAv || disabledAs)
                        mode = DefenderRunningMode.Disabled;
                    else if (passive)
                        mode = DefenderRunningMode.Passive;
                    else
                        mode = DefenderRunningMode.Active;
                }
            }

            using (var rtpKey = Registry.LocalMachine.OpenSubKey(@"SOFTWARE\Microsoft\Windows Defender\Real-Time Protection", writable: false))
            {
                if (rtpKey is not null)
                {
                    bool disabledRtp = rtpKey.GetValue("DisableRealtimeMonitoring") is int dr && dr != 0;
                    rtpEnabled = !disabledRtp;
                }
                else if (mode == DefenderRunningMode.Active)
                {
                    rtpEnabled = true;
                }
            }

            lock (_slowCacheLock)
            {
                if (_cachedDefenderMode == DefenderRunningMode.Unknown)
                {
                    _cachedDefenderMode = mode;
                }
                if (!_cachedDefenderRtp.HasValue)
                {
                    _cachedDefenderRtp = rtpEnabled;
                }
            }
        }
        catch { }
    }

    public void TriggerDefenderStatusRefreshAsync()
    {
        if (Interlocked.Exchange(ref _slowDefenderRefreshInFlight, 1) != 0)
        {
            return;
        }

        _lastDefenderStatusRefreshTicks = Environment.TickCount64;
        _ = Task.Run(() =>
        {
            try
            {
                if (_disposed) return;
                var (mode, rtp) = QueryDefenderStatusCached();
                lock (_slowCacheLock)
                {
                    _cachedDefenderMode = mode;
                    _cachedDefenderRtp = rtp;
                }
            }
            catch { }
            finally
            {
                Interlocked.Exchange(ref _slowDefenderRefreshInFlight, 0);
            }
        });
    }

    private static (DefenderRunningMode Mode, bool? RealTimeEnabled) QueryDefenderStatusCached()
    {
        try
        {
            using var searcher = new ManagementObjectSearcher(
                @"root\Microsoft\Windows\Defender",
                "SELECT AMRunningMode, AntivirusEnabled, RealTimeProtectionEnabled FROM MSFT_MpComputerStatus");

            foreach (ManagementObject obj in searcher.Get())
            {
                string rawMode = obj["AMRunningMode"]?.ToString() ?? string.Empty;
                bool? rtp = obj["RealTimeProtectionEnabled"] is bool b ? b : null;
                bool avOn = obj["AntivirusEnabled"] is bool a && a;

                DefenderRunningMode mode = rawMode.ToLowerInvariant() switch
                {
                    "normal" or "active" => DefenderRunningMode.Active,
                    "passive" or "passive mode" => DefenderRunningMode.Passive,
                    "not running" or "disabled" or "edr block mode" => DefenderRunningMode.Disabled,
                    _ => avOn ? DefenderRunningMode.Active : DefenderRunningMode.Unknown
                };

                return (mode, rtp);
            }
        }
        catch
        {
            // Non-fatal if Defender WMI namespace is restricted
        }

        return (DefenderRunningMode.Unknown, null);
    }

    private void CloseBasePdh()
    {
        if (_basePdhQuery != IntPtr.Zero)
        {
            try { PdhCloseQuery(_basePdhQuery); } catch { }
            _basePdhQuery = IntPtr.Zero;
            _diskReadCounter = IntPtr.Zero;
            _diskWriteCounter = IntPtr.Zero;
            _cpuPerfCounter = IntPtr.Zero;
        }
    }

    private void CloseGpuPdh()
    {
        if (_gpuPdhQuery != IntPtr.Zero)
        {
            try { PdhCloseQuery(_gpuPdhQuery); } catch { }
            _gpuPdhQuery = IntPtr.Zero;
            _gpuEngineCounter = IntPtr.Zero;
            _gpuDedicatedMemCounter = IntPtr.Zero;
        }
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;

        CloseBasePdh();
        CloseGpuPdh();
        _nvml?.Dispose();

        if (_coreInfoBuffer != IntPtr.Zero)
        {
            Marshal.FreeHGlobal(_coreInfoBuffer);
        }
        if (_procBuffer != IntPtr.Zero)
        {
            Marshal.FreeHGlobal(_procBuffer);
            _procBuffer = IntPtr.Zero;
        }
        if (_gpuPdhBuffer != IntPtr.Zero)
        {
            Marshal.FreeHGlobal(_gpuPdhBuffer);
            _gpuPdhBuffer = IntPtr.Zero;
        }
    }

    private readonly struct ProcPrevSample
    {
        public readonly long Cpu100Ns;
        public readonly long ReadBytes;
        public readonly long WriteBytes;
        public readonly int Generation;

        public ProcPrevSample(long cpu100Ns, long readBytes, long writeBytes, int generation)
        {
            Cpu100Ns = cpu100Ns;
            ReadBytes = readBytes;
            WriteBytes = writeBytes;
            Generation = generation;
        }
    }
}
