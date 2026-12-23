using System.Runtime.InteropServices;

namespace MinimalAD.Core.Performance;

/// <summary>
/// Direct P/Invoke bindings for lightweight native Windows telemetry APIs:
/// GetSystemTimes, GlobalMemoryStatusEx, NtQuerySystemInformation, CallNtPowerInformation,
/// GetIfTable2, PDH (English counters), DXGI (VRAM capacity), Storage IOCTL, and optional NVML.
/// Requires zero administrator privileges for standard monitoring.
/// </summary>
internal static class NativePerformanceApi
{
    // ── kernel32: CPU & Memory ──────────────────────────────────────────────────

    [StructLayout(LayoutKind.Sequential)]
    internal struct FILETIME
    {
        public uint Low;
        public uint High;
        public ulong ToUInt64() => ((ulong)High << 32) | Low;
    }

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static extern bool GetSystemTimes(out FILETIME idleTime, out FILETIME kernelTime, out FILETIME userTime);

    [StructLayout(LayoutKind.Sequential)]
    internal struct MEMORYSTATUSEX
    {
        public uint dwLength;
        public uint dwMemoryLoad;
        public ulong ullTotalPhys;
        public ulong ullAvailPhys;
        public ulong ullTotalPageFile;
        public ulong ullAvailPageFile;
        public ulong ullTotalVirtual;
        public ulong ullAvailVirtual;
        public ulong ullAvailExtendedVirtual;
    }

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static extern bool GlobalMemoryStatusEx(ref MEMORYSTATUSEX lpBuffer);

    // ── ntdll: Per-Core CPU & System Process Table (works for AM-PPL MsMpEng!) ─

    internal const int SystemProcessInformation = 5;
    internal const int SystemProcessorPerformanceInformation = 8;
    internal const uint STATUS_INFO_LENGTH_MISMATCH = 0xC0000004;

    [StructLayout(LayoutKind.Sequential)]
    internal struct SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION
    {
        public long IdleTime;
        public long KernelTime; // Includes IdleTime
        public long UserTime;
        public long DpcTime;
        public long InterruptTime;
        public uint InterruptCount;
        public uint Reserved;
    }

    [StructLayout(LayoutKind.Explicit, Size = 256)]
    internal struct SYSTEM_PROCESS_INFORMATION_X64
    {
        [FieldOffset(0)] public uint NextEntryOffset;
        [FieldOffset(4)] public uint NumberOfThreads;
        [FieldOffset(8)] public ulong WorkingSetPrivateSize;
        [FieldOffset(40)] public long UserTime;
        [FieldOffset(48)] public long KernelTime;
        [FieldOffset(56)] public ushort ImageNameLength;        // bytes
        [FieldOffset(58)] public ushort ImageNameMaxLength;
        [FieldOffset(64)] public IntPtr ImageNameBuffer;
        [FieldOffset(80)] public IntPtr UniqueProcessId;
        [FieldOffset(144)] public ulong WorkingSetSize;
        [FieldOffset(200)] public ulong PrivatePageCount;
        [FieldOffset(232)] public long ReadTransferCount;
        [FieldOffset(240)] public long WriteTransferCount;
    }

    [DllImport("ntdll.dll")]
    internal static extern uint NtQuerySystemInformation(
        int systemInformationClass,
        IntPtr systemInformation,
        uint systemInformationLength,
        out uint returnLength);

    // ── powrprof: CPU Frequency (no admin, no WMI) ─────────────────────────────

    internal const int ProcessorInformation = 11;

    [StructLayout(LayoutKind.Sequential)]
    internal struct PROCESSOR_POWER_INFORMATION
    {
        public uint Number;
        public uint MaxMhz;
        public uint CurrentMhz;
        public uint MhzLimit;
        public uint MaxIdleState;
        public uint CurrentIdleState;
    }

    [DllImport("powrprof.dll")]
    internal static extern uint CallNtPowerInformation(
        int informationLevel,
        IntPtr inputBuffer,
        uint inputBufferLength,
        [Out] PROCESSOR_POWER_INFORMATION[] outputBuffer,
        uint outputBufferLength);

    // ── iphlpapi: 64-bit Network Interface Counters (GetIfTable2) ──────────────

    internal const int MIB_IF_ROW2_SIZE = 1352;
    internal const int MIB_IF_ROW2_OFFSET_TYPE = 1128;
    internal const int MIB_IF_ROW2_OFFSET_FLAGS = 1152;
    internal const int MIB_IF_ROW2_OFFSET_OPERSTATUS = 1156;
    internal const int MIB_IF_ROW2_OFFSET_INOCTETS = 1208;
    internal const int MIB_IF_ROW2_OFFSET_OUTOCTETS = 1280;

    internal const uint IF_TYPE_ETHERNET_CSMACD = 6;
    internal const uint IF_TYPE_IEEE80211 = 71;
    internal const uint IF_TYPE_SOFTWARE_LOOPBACK = 24;
    internal const uint IF_TYPE_TUNNEL = 131;
    internal const uint IF_OPER_STATUS_UP = 1;

    [DllImport("iphlpapi.dll")]
    internal static extern uint GetIfTable2(out IntPtr table);

    [DllImport("iphlpapi.dll")]
    internal static extern void FreeMibTable(IntPtr memory);

    // ── pdh.dll: Windows Performance Data Helper (English Counters) ────────────

    internal const uint PDH_FMT_DOUBLE = 0x00000200;
    internal const uint PDH_FMT_NOCAP100 = 0x00008000;
    internal const uint PDH_MORE_DATA = 0x800007D2;

    [StructLayout(LayoutKind.Explicit)]
    internal struct PDH_FMT_COUNTERVALUE
    {
        [FieldOffset(0)] public uint CStatus;
        [FieldOffset(8)] public double DoubleValue;
        [FieldOffset(8)] public long LargeValue;
    }

    [StructLayout(LayoutKind.Sequential)]
    internal struct PDH_FMT_COUNTERVALUE_ITEM
    {
        public IntPtr SzName;
        public PDH_FMT_COUNTERVALUE FmtValue;
    }

    [DllImport("pdh.dll", CharSet = CharSet.Unicode)]
    internal static extern uint PdhOpenQueryW(string? dataSource, IntPtr userData, out IntPtr query);

    [DllImport("pdh.dll", CharSet = CharSet.Unicode)]
    internal static extern uint PdhAddEnglishCounterW(IntPtr query, string fullCounterPath, IntPtr userData, out IntPtr counter);

    [DllImport("pdh.dll")]
    internal static extern uint PdhCollectQueryData(IntPtr query);

    [DllImport("pdh.dll")]
    internal static extern uint PdhGetFormattedCounterValue(
        IntPtr counter,
        uint format,
        out uint type,
        out PDH_FMT_COUNTERVALUE value);

    [DllImport("pdh.dll", CharSet = CharSet.Unicode)]
    internal static extern uint PdhGetFormattedCounterArrayW(
        IntPtr counter,
        uint format,
        ref uint bufferSize,
        out uint itemCount,
        IntPtr itemBuffer);

    [DllImport("pdh.dll")]
    internal static extern uint PdhCloseQuery(IntPtr query);

    // ── Storage Temperature IOCTL (Standard Windows 10/11 NVMe/SATA) ───────────

    internal const uint IOCTL_STORAGE_QUERY_PROPERTY = 0x002D1400;
    internal const uint GENERIC_READ = 0x80000000;
    internal const uint FILE_SHARE_READ = 0x00000001;
    internal const uint FILE_SHARE_WRITE = 0x00000002;
    internal const uint OPEN_EXISTING = 3;

    [StructLayout(LayoutKind.Sequential)]
    internal struct STORAGE_PROPERTY_QUERY
    {
        public int PropertyId;  // 49 = StorageDeviceTemperatureProperty
        public int QueryType;   // 0 = PropertyStandardQuery
        public byte AdditionalParameters;
    }

    [StructLayout(LayoutKind.Sequential)]
    internal struct STORAGE_TEMPERATURE_INFO
    {
        public ushort Index;
        public short Temperature; // Celsius
        public short OverThreshold;
        public short UnderThreshold;
        public byte OverThresholdChangable;
        public byte UnderThresholdChangable;
        public byte EventGenerated;
        public byte Reserved0;
        public uint Reserved1;
    }

    [StructLayout(LayoutKind.Sequential)]
    internal struct STORAGE_TEMPERATURE_DATA_DESCRIPTOR
    {
        public uint Version;
        public uint Size;
        public short CriticalTemperature;
        public short WarningTemperature;
        public ushort InfoCount;
        public ushort Reserved0;
        public uint Reserved1;
        public uint Reserved2;
        public STORAGE_TEMPERATURE_INFO TemperatureInfo0;
    }

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    internal static extern IntPtr CreateFileW(
        string fileName,
        uint desiredAccess,
        uint shareMode,
        IntPtr securityAttributes,
        uint creationDisposition,
        uint flagsAndAttributes,
        IntPtr templateFile);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static extern bool DeviceIoControl(
        IntPtr device,
        uint ioControlCode,
        ref STORAGE_PROPERTY_QUERY inBuffer,
        int inBufferSize,
        out STORAGE_TEMPERATURE_DATA_DESCRIPTOR outBuffer,
        int outBufferSize,
        out uint bytesReturned,
        IntPtr overlapped);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    internal static extern bool CloseHandle(IntPtr handle);

    // ── DXGI Minimal COM Interop (Adapter Name & Total Dedicated VRAM) ─────────

    private static readonly Guid IID_IDXGIFactory1 = new("770aae78-f26f-4dba-a829-253c83d1b387");

    [DllImport("dxgi.dll")]
    private static extern int CreateDXGIFactory1(ref Guid riid, out IntPtr factory);

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct DXGI_ADAPTER_DESC1
    {
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)]
        public string Description;
        public uint VendorId;
        public uint DeviceId;
        public uint SubSysId;
        public uint Revision;
        public UIntPtr DedicatedVideoMemory;
        public UIntPtr DedicatedSystemMemory;
        public UIntPtr SharedSystemMemory;
        public long AdapterLuid;
        public uint Flags;
    }

    private delegate int EnumAdapters1Delegate(IntPtr factory, uint adapterIndex, out IntPtr adapter);
    private delegate int GetDesc1Delegate(IntPtr adapter, out DXGI_ADAPTER_DESC1 desc);
    private delegate uint ReleaseDelegate(IntPtr unk);

    internal static (string Name, double? TotalVramMb, uint VendorId) QueryPrimaryGpuAdapter()
    {
        IntPtr factory = IntPtr.Zero;
        try
        {
            Guid iid = IID_IDXGIFactory1;
            int hr = CreateDXGIFactory1(ref iid, out factory);
            if (hr != 0 || factory == IntPtr.Zero)
            {
                return ("N/A", null, 0);
            }

            // IDXGIFactory1 vtable: IUnknown (0,1,2), IDXGIObject (3..6), IDXGIFactory (7..11), IDXGIFactory1::EnumAdapters1 = 12
            IntPtr vtable = Marshal.ReadIntPtr(factory);
            var enumAdapters1 = Marshal.GetDelegateForFunctionPointer<EnumAdapters1Delegate>(
                Marshal.ReadIntPtr(vtable, 12 * IntPtr.Size));

            string bestName = "N/A";
            ulong bestVram = 0;
            uint bestVendor = 0;

            for (uint i = 0; i < 16; i++)
            {
                if (enumAdapters1(factory, i, out IntPtr adapter) != 0 || adapter == IntPtr.Zero)
                {
                    break;
                }

                try
                {
                    // IDXGIAdapter1 vtable: IUnknown (0..2), IDXGIObject (3..6), IDXGIAdapter (7..9), IDXGIAdapter1::GetDesc1 = 10
                    IntPtr adapterVt = Marshal.ReadIntPtr(adapter);
                    var getDesc1 = Marshal.GetDelegateForFunctionPointer<GetDesc1Delegate>(
                        Marshal.ReadIntPtr(adapterVt, 10 * IntPtr.Size));

                    if (getDesc1(adapter, out var desc) == 0)
                    {
                        // Skip Microsoft Basic Render Driver (DXGI_ADAPTER_FLAG_SOFTWARE = 2)
                        if ((desc.Flags & 2) != 0)
                        {
                            continue;
                        }

                        ulong vram = desc.DedicatedVideoMemory.ToUInt64();
                        if (bestName == "N/A" || vram > bestVram)
                        {
                            bestName = desc.Description?.Trim() ?? "GPU";
                            bestVram = vram;
                            bestVendor = desc.VendorId;
                        }
                    }
                }
                finally
                {
                    ReleaseComObject(adapter);
                }
            }

            return (bestName, bestVram > 0 ? bestVram / (1024.0 * 1024.0) : null, bestVendor);
        }
        catch
        {
            return ("N/A", null, 0);
        }
        finally
        {
            if (factory != IntPtr.Zero)
            {
                ReleaseComObject(factory);
            }
        }
    }

    private static void ReleaseComObject(IntPtr ptr)
    {
        if (ptr == IntPtr.Zero) return;
        try
        {
            IntPtr vt = Marshal.ReadIntPtr(ptr);
            var release = Marshal.GetDelegateForFunctionPointer<ReleaseDelegate>(
                Marshal.ReadIntPtr(vt, 2 * IntPtr.Size));
            release(ptr);
        }
        catch { }
    }
}

/// <summary>
/// Optional zero-dependency dynamic loader for NVIDIA NVML (nvml.dll) to read GPU temperature,
/// utilization, and VRAM without requiring administrator privileges or external NuGet packages.
/// </summary>
internal sealed class OptionalNvmlReader : IDisposable
{
    [StructLayout(LayoutKind.Sequential)]
    private struct NvmlUtilization
    {
        public uint Gpu;
        public uint Memory;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct NvmlMemory
    {
        public ulong Total;
        public ulong Free;
        public ulong Used;
    }

    private delegate int NvmlInitDelegate();
    private delegate int NvmlShutdownDelegate();
    private delegate int NvmlDeviceGetCountDelegate(out uint count);
    private delegate int NvmlDeviceGetHandleByIndexDelegate(uint index, out IntPtr device);
    private delegate int NvmlDeviceGetTemperatureDelegate(IntPtr device, uint sensorType, out uint temp);
    private delegate int NvmlDeviceGetUtilizationRatesDelegate(IntPtr device, out NvmlUtilization util);
    private delegate int NvmlDeviceGetMemoryInfoDelegate(IntPtr device, out NvmlMemory mem);

    private IntPtr _libHandle;
    private IntPtr _deviceHandle;
    private bool _initialized;

    private NvmlShutdownDelegate? _shutdown;
    private NvmlDeviceGetTemperatureDelegate? _getTemp;
    private NvmlDeviceGetUtilizationRatesDelegate? _getUtil;
    private NvmlDeviceGetMemoryInfoDelegate? _getMem;

    public bool IsAvailable => _initialized && _deviceHandle != IntPtr.Zero;

    public OptionalNvmlReader()
    {
        TryInitialize();
    }

    private void TryInitialize()
    {
        try
        {
            if (!NativeLibrary.TryLoad("nvml.dll", out _libHandle))
            {
                string sysPath = Path.Combine(
                    Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),
                    "NVIDIA Corporation", "NVSMI", "nvml.dll");
                if (!File.Exists(sysPath) || !NativeLibrary.TryLoad(sysPath, out _libHandle))
                {
                    return;
                }
            }

            if (!TryGetExport<NvmlInitDelegate>("nvmlInit_v2", out var init) &&
                !TryGetExport<NvmlInitDelegate>("nvmlInit", out init))
            {
                return;
            }

            if (init!() != 0)
            {
                return;
            }
            _initialized = true;

            TryGetExport("nvmlShutdown", out _shutdown);
            TryGetExport("nvmlDeviceGetTemperature", out _getTemp);
            TryGetExport("nvmlDeviceGetUtilizationRates", out _getUtil);
            TryGetExport("nvmlDeviceGetMemoryInfo", out _getMem);

            if ((TryGetExport<NvmlDeviceGetCountDelegate>("nvmlDeviceGetCount_v2", out var getCount) ||
                 TryGetExport<NvmlDeviceGetCountDelegate>("nvmlDeviceGetCount", out getCount)) &&
                getCount!(out uint count) == 0 && count > 0)
            {
                if ((TryGetExport<NvmlDeviceGetHandleByIndexDelegate>("nvmlDeviceGetHandleByIndex_v2", out var getHandle) ||
                     TryGetExport<NvmlDeviceGetHandleByIndexDelegate>("nvmlDeviceGetHandleByIndex", out getHandle)) &&
                    getHandle!(0, out _deviceHandle) == 0)
                {
                    return;
                }
            }

            Dispose();
        }
        catch
        {
            Dispose();
        }
    }

    public double? ReadTemperatureC()
    {
        if (!IsAvailable || _getTemp is null) return null;
        try
        {
            // NVML_TEMPERATURE_GPU = 0
            return _getTemp(_deviceHandle, 0, out uint temp) == 0 && temp > 0 && temp < 150
                ? temp
                : null;
        }
        catch
        {
            return null;
        }
    }

    public (double? GpuPercent, double? VramUsedMb, double? VramTotalMb) ReadUtilizationAndMemory()
    {
        if (!IsAvailable) return (null, null, null);
        double? gpu = null;
        double? usedMb = null;
        double? totalMb = null;
        try
        {
            if (_getUtil is not null && _getUtil(_deviceHandle, out var util) == 0)
            {
                gpu = Math.Clamp(util.Gpu, 0, 100);
            }
            if (_getMem is not null && _getMem(_deviceHandle, out var mem) == 0 && mem.Total > 0)
            {
                usedMb = mem.Used / (1024.0 * 1024.0);
                totalMb = mem.Total / (1024.0 * 1024.0);
            }
        }
        catch { }

        return (gpu, usedMb, totalMb);
    }

    private bool TryGetExport<T>(string name, out T? fn) where T : Delegate
    {
        fn = null;
        if (_libHandle == IntPtr.Zero) return false;
        if (NativeLibrary.TryGetExport(_libHandle, name, out IntPtr addr))
        {
            fn = Marshal.GetDelegateForFunctionPointer<T>(addr);
            return true;
        }
        return false;
    }

    public void Dispose()
    {
        try
        {
            if (_initialized)
            {
                _shutdown?.Invoke();
                _initialized = false;
            }
        }
        catch { }

        _deviceHandle = IntPtr.Zero;
        if (_libHandle != IntPtr.Zero)
        {
            try { NativeLibrary.Free(_libHandle); } catch { }
            _libHandle = IntPtr.Zero;
        }
    }
}
