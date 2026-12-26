use crate::models::{DefenderRunningMode, PerfSnapshot, ProcessUsage};
use minimalad_win32::registry::read_dword;
use minimalad_win32::to_wide;
use std::collections::HashMap;
use std::ffi::c_void;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{
    CloseHandle, FILETIME, FreeLibrary, HMODULE, INVALID_HANDLE_VALUE,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1,
};
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::IOCTL_STORAGE_QUERY_PROPERTY;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Performance::{
    PDH_FMT, PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW,
    PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterValue, PdhOpenQueryW,
};
use windows::Win32::System::Power::CallNtPowerInformation;
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{GetCurrentProcessId, GetSystemTimes};
use windows_core::PCWSTR;

const SYSTEM_PROCESS_INFORMATION_CLASS: u32 = 5;
const SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION_CLASS: u32 = 8;
const STATUS_INFO_LENGTH_MISMATCH: i32 = -1073741820; // 0xC0000004
const PROCESSOR_INFORMATION_LEVEL: i32 = 11;

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(
        system_information_class: u32,
        system_information: *mut c_void,
        system_information_length: u32,
        return_length: *mut u32,
    ) -> i32;
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SystemProcessorPerformanceInformation {
    idle_time: i64,
    kernel_time: i64,
    user_time: i64,
    dpc_time: i64,
    interrupt_time: i64,
    interrupt_count: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcessorPowerInformation {
    number: u32,
    max_mhz: u32,
    current_mhz: u32,
    mhz_limit: u32,
    max_idle_state: u32,
    current_idle_state: u32,
}

#[repr(C)]
struct StoragePropertyQuery {
    property_id: u32,
    query_type: u32,
    additional_parameters: [u8; 4],
}

#[repr(C)]
#[derive(Default)]
struct StorageTemperatureInfo {
    index: u16,
    temperature: i16,
    over_threshold: i16,
    under_threshold: i16,
    over_threshold_changeable: u8,
    under_threshold_changeable: u8,
    event_generated: u8,
    reserved0: u8,
    reserved1: u32,
}

#[repr(C)]
#[derive(Default)]
struct StorageTemperatureDataDescriptor {
    version: u32,
    size: u32,
    critical_temperature: i16,
    warning_temperature: i16,
    info_count: u16,
    reserved0: [u8; 2],
    reserved1: [u32; 2],
    temperature_info: [StorageTemperatureInfo; 4],
}

/// Returns `true` if `proc_name` is a known software development tool (exact C# parity).
pub fn is_dev_tool_process(proc_name: &str) -> bool {
    let lower = proc_name.to_ascii_lowercase();
    const PREFIXES: [&str; 21] = [
        "devenv",
        "msbuild",
        "dotnet",
        "nuget",
        "vbcscompiler",
        "servicehub",
        "vstest",
        "testhost",
        "cl.exe",
        "link.exe",
        "csc.exe",
        "vbc.exe",
        "cargo",
        "rustc",
        "node.exe",
        "esbuild",
        "tsc",
        "webpack",
        "vite",
        "rider",
        "code.exe",
    ];
    PREFIXES.iter().any(|p| lower.starts_with(p))
}

#[derive(Clone, Copy, Default)]
struct PrevProcSample {
    cpu_time_100ns: u64,
    read_bytes: u64,
    write_bytes: u64,
}

/// Optional dynamically loaded NVIDIA NVML (`nvml.dll`) reader — zero compile/runtime dependency.
struct OptionalNvml {
    module: HMODULE,
    device: *mut c_void,
    get_temp: unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32,
    get_util: unsafe extern "C" fn(*mut c_void, *mut NvmlUtilization) -> i32,
    get_mem: unsafe extern "C" fn(*mut c_void, *mut NvmlMemory) -> i32,
    shutdown: unsafe extern "C" fn() -> i32,
}

#[repr(C)]
#[derive(Default)]
struct NvmlUtilization {
    gpu: u32,
    memory: u32,
}

#[repr(C)]
#[derive(Default)]
struct NvmlMemory {
    total: u64,
    free: u64,
    used: u64,
}

impl OptionalNvml {
    fn try_load() -> Option<Self> {
        let candidates = [
            "nvml.dll",
            r"C:\Program Files\NVIDIA Corporation\NVSMI\nvml.dll",
        ];
        let mut hmod = HMODULE::default();
        for path in candidates {
            let w = to_wide(path);
            if let Ok(m) = unsafe { LoadLibraryW(PCWSTR(w.as_ptr())) }
                && !m.is_invalid()
            {
                hmod = m;
                break;
            }
        }
        if hmod.is_invalid() {
            return None;
        }
        unsafe {
            let init_ptr = GetProcAddress(hmod, windows_core::s!("nvmlInit_v2"))
                .or_else(|| GetProcAddress(hmod, windows_core::s!("nvmlInit")))?;
            let count_ptr = GetProcAddress(hmod, windows_core::s!("nvmlDeviceGetCount_v2"))?;
            let handle_ptr =
                GetProcAddress(hmod, windows_core::s!("nvmlDeviceGetHandleByIndex_v2"))?;
            let temp_ptr = GetProcAddress(hmod, windows_core::s!("nvmlDeviceGetTemperature"))?;
            let util_ptr = GetProcAddress(hmod, windows_core::s!("nvmlDeviceGetUtilizationRates"))?;
            let mem_ptr = GetProcAddress(hmod, windows_core::s!("nvmlDeviceGetMemoryInfo"))?;
            let shut_ptr = GetProcAddress(hmod, windows_core::s!("nvmlShutdown"))?;

            let init: unsafe extern "C" fn() -> i32 = std::mem::transmute(init_ptr);
            if init() != 0 {
                let _ = FreeLibrary(hmod);
                return None;
            }
            let get_count: unsafe extern "C" fn(*mut u32) -> i32 = std::mem::transmute(count_ptr);
            let mut count = 0u32;
            if get_count(&mut count) != 0 || count == 0 {
                let shut: unsafe extern "C" fn() -> i32 = std::mem::transmute(shut_ptr);
                let _ = shut();
                let _ = FreeLibrary(hmod);
                return None;
            }
            let get_handle: unsafe extern "C" fn(u32, *mut *mut c_void) -> i32 =
                std::mem::transmute(handle_ptr);
            let mut device: *mut c_void = std::ptr::null_mut();
            if get_handle(0, &mut device) != 0 || device.is_null() {
                let shut: unsafe extern "C" fn() -> i32 = std::mem::transmute(shut_ptr);
                let _ = shut();
                let _ = FreeLibrary(hmod);
                return None;
            }
            #[allow(clippy::missing_transmute_annotations)]
            Some(Self {
                module: hmod,
                device,
                get_temp: std::mem::transmute(temp_ptr),
                get_util: std::mem::transmute(util_ptr),
                get_mem: std::mem::transmute(mem_ptr),
                shutdown: std::mem::transmute(shut_ptr),
            })
        }
    }

    fn sample(&self) -> (Option<f64>, Option<f64>, Option<(f64, f64)>) {
        let mut temp_c = None;
        let mut util_pct = None;
        let mut mem_mb = None;
        unsafe {
            let mut t = 0u32;
            if (self.get_temp)(self.device, 0, &mut t) == 0 && t > 0 && t < 130 {
                temp_c = Some(t as f64);
            }
            let mut u = NvmlUtilization::default();
            if (self.get_util)(self.device, &mut u) == 0 {
                util_pct = Some((u.gpu as f64).clamp(0.0, 100.0));
            }
            let mut m = NvmlMemory::default();
            if (self.get_mem)(self.device, &mut m) == 0 && m.total > 0 {
                let mb = 1024.0 * 1024.0;
                mem_mb = Some((m.used as f64 / mb, m.total as f64 / mb));
            }
        }
        (util_pct, temp_c, mem_mb)
    }
}

impl Drop for OptionalNvml {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.shutdown)();
            let _ = FreeLibrary(self.module);
        }
    }
}

/// Lazily initialized PDH query for Disk Read/Write and CPU Turbo Boost %.
struct LazyPdh {
    query: PDH_HQUERY,
    disk_read: PDH_HCOUNTER,
    disk_write: PDH_HCOUNTER,
    cpu_perf: PDH_HCOUNTER,
    primed: bool,
}

impl LazyPdh {
    fn open() -> Option<Self> {
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(None, 0, &mut query) != 0 {
                return None;
            }
            let mut disk_read = PDH_HCOUNTER::default();
            let mut disk_write = PDH_HCOUNTER::default();
            let mut cpu_perf = PDH_HCOUNTER::default();
            let p_r = to_wide(r"\PhysicalDisk(_Total)\Disk Read Bytes/sec");
            let p_w = to_wide(r"\PhysicalDisk(_Total)\Disk Write Bytes/sec");
            let p_c = to_wide(r"\Processor Information(_Total)\% Processor Performance");
            let _ = PdhAddEnglishCounterW(query, PCWSTR(p_r.as_ptr()), 0, &mut disk_read);
            let _ = PdhAddEnglishCounterW(query, PCWSTR(p_w.as_ptr()), 0, &mut disk_write);
            let _ = PdhAddEnglishCounterW(query, PCWSTR(p_c.as_ptr()), 0, &mut cpu_perf);
            let _ = PdhCollectQueryData(query);
            Some(Self {
                query,
                disk_read,
                disk_write,
                cpu_perf,
                primed: true,
            })
        }
    }

    fn sample(&mut self) -> (f64, f64, Option<f64>) {
        if !self.primed {
            return (0.0, 0.0, None);
        }
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return (0.0, 0.0, None);
            }
            let read = read_pdh_double(self.disk_read, false)
                .unwrap_or(0.0)
                .max(0.0);
            let write = read_pdh_double(self.disk_write, false)
                .unwrap_or(0.0)
                .max(0.0);
            let perf = read_pdh_double(self.cpu_perf, true);
            (read, write, perf)
        }
    }
}

impl Drop for LazyPdh {
    fn drop(&mut self) {
        if !self.query.is_invalid() {
            unsafe {
                let _ = PdhCloseQuery(self.query);
            }
        }
    }
}

unsafe fn read_pdh_double(counter: PDH_HCOUNTER, nocap100: bool) -> Option<f64> {
    if counter.is_invalid() {
        return None;
    }
    let mut val = PDH_FMT_COUNTERVALUE::default();
    const PDH_FMT_NOCAP100_RAW: u32 = 0x0000_8000;
    let flags = if nocap100 {
        PDH_FMT(PDH_FMT_DOUBLE.0 | PDH_FMT_NOCAP100_RAW)
    } else {
        PDH_FMT_DOUBLE
    };
    let status = unsafe { PdhGetFormattedCounterValue(counter, flags, None, &mut val) };
    if status == 0 {
        Some(unsafe { val.Anonymous.doubleValue })
    } else {
        None
    }
}

/// High-performance zero-WMI-hot-path native Windows telemetry collector.
pub struct SystemMetricsCollector {
    logical_cpus: usize,
    self_pid: u32,
    prev_idle: u64,
    prev_kernel: u64,
    prev_user: u64,
    has_prev_cpu: bool,

    prev_cores: Vec<SystemProcessorPerformanceInformation>,
    proc_buf: Vec<u8>,
    prev_procs: HashMap<u32, PrevProcSample>,
    last_proc_sample: Option<Instant>,
    cached_def_cpu: f64,
    cached_def_mem: f64,
    cached_def_r: f64,
    cached_def_w: f64,
    cached_def_found: bool,
    cached_av_cpu: f64,
    cached_av_ui_mb: f64,
    cached_av_svc_mb: f64,

    prev_net_in: u64,
    prev_net_out: u64,
    last_net_sample: Option<Instant>,

    pdh: Option<LazyPdh>,
    pdh_attempted: bool,

    dxgi_gpu: Option<(String, f64)>,
    dxgi_attempted: bool,
    nvml: Option<OptionalNvml>,
    nvml_attempted: bool,

    ssd_temp_circuit_broken: bool,
    last_sensor_sample: Option<Instant>,
    cached_ssd_temp: Option<f64>,

    last_def_status_check: Option<Instant>,
    cached_def_mode: DefenderRunningMode,
    cached_def_rtp: bool,
}

impl SystemMetricsCollector {
    pub fn new() -> Self {
        let logical_cpus = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        Self {
            logical_cpus,
            self_pid: unsafe { GetCurrentProcessId() },
            prev_idle: 0,
            prev_kernel: 0,
            prev_user: 0,
            has_prev_cpu: false,
            prev_cores: Vec::new(),
            proc_buf: vec![0u8; 512 * 1024],
            prev_procs: HashMap::with_capacity(64),
            last_proc_sample: None,
            cached_def_cpu: 0.0,
            cached_def_mem: 0.0,
            cached_def_r: 0.0,
            cached_def_w: 0.0,
            cached_def_found: false,
            cached_av_cpu: 0.0,
            cached_av_ui_mb: 0.0,
            cached_av_svc_mb: 0.0,
            prev_net_in: 0,
            prev_net_out: 0,
            last_net_sample: None,
            pdh: None,
            pdh_attempted: false,
            dxgi_gpu: None,
            dxgi_attempted: false,
            nvml: None,
            nvml_attempted: false,
            ssd_temp_circuit_broken: false,
            last_sensor_sample: None,
            cached_ssd_temp: None,
            last_def_status_check: None,
            cached_def_mode: DefenderRunningMode::Unknown,
            cached_def_rtp: false,
        }
    }

    /// Samples system telemetry with adaptive cost based on what UI panels/metrics are visible.
    pub fn sample(
        &mut self,
        detail_open: bool,
        need_gpu: bool,
        need_disk: bool,
        need_net: bool,
        force_top_procs: bool,
    ) -> PerfSnapshot {
        let started = Instant::now();
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);

        let mut snap = PerfSnapshot {
            timestamp_unix_ms: now_ms,
            ..Default::default()
        };

        // 1. CPU Total (GetSystemTimes — ~2 microseconds, zero alloc)
        snap.cpu_percent = self.sample_cpu_total();

        // 2. RAM (GlobalMemoryStatusEx — ~1 microsecond, zero alloc)
        let (ram_pct, ram_used, ram_total) = sample_memory();
        snap.ram_percent = ram_pct;
        snap.ram_used_gb = ram_used;
        snap.ram_total_gb = ram_total;

        // 3. Per-core CPU & frequency (only when detail panel is open)
        if detail_open {
            snap.per_core_cpu = self.sample_per_core_cpu();
        }

        // 4. Lazy PDH (Disk + CPU Turbo Boost)
        if detail_open || need_disk {
            if !self.pdh_attempted {
                self.pdh_attempted = true;
                self.pdh = LazyPdh::open();
            }
            if let Some(pdh) = self.pdh.as_mut() {
                let (r, w, perf_pct) = pdh.sample();
                snap.disk_read_bytes_per_sec = r;
                snap.disk_write_bytes_per_sec = w;
                snap.cpu_frequency_mhz = sample_cpu_frequency_mhz(self.logical_cpus, perf_pct);
            }
        } else {
            snap.cpu_frequency_mhz = sample_cpu_frequency_mhz(self.logical_cpus, None);
        }

        // 5. Network (GetIfTable2 — only when NET metric or detail panel active)
        if detail_open || need_net {
            let (down, up) = self.sample_network();
            snap.net_download_bytes_per_sec = down;
            snap.net_upload_bytes_per_sec = up;
        }

        // 6. GPU (DXGI + optional dynamic NVML — only when GPU metric or detail panel active)
        if detail_open || need_gpu {
            if !self.dxgi_attempted {
                self.dxgi_attempted = true;
                self.dxgi_gpu = query_dxgi_primary_adapter();
            }
            if !self.nvml_attempted {
                self.nvml_attempted = true;
                self.nvml = OptionalNvml::try_load();
            }
            if let Some((name, total_mb)) = &self.dxgi_gpu {
                snap.gpu_name = Some(name.clone());
                snap.gpu_vram_total_mb = Some(*total_mb);
            }
            if let Some(nvml) = &self.nvml {
                let (util, temp, mem) = nvml.sample();
                snap.gpu_percent = util;
                snap.gpu_temperature_c = temp;
                if let Some((used_mb, total_mb)) = mem {
                    snap.gpu_vram_used_mb = Some(used_mb);
                    snap.gpu_vram_total_mb = Some(total_mb);
                    if total_mb > 0.0 {
                        snap.gpu_vram_percent =
                            Some((used_mb / total_mb * 100.0).clamp(0.0, 100.0));
                    }
                }
            }
        }

        // 7. Low-frequency SSD temperature IOCTL (every 10s when detail panel open)
        if detail_open {
            let due = self
                .last_sensor_sample
                .is_none_or(|t| t.elapsed().as_secs() >= 10);
            if due {
                self.last_sensor_sample = Some(Instant::now());
                if !self.ssd_temp_circuit_broken {
                    match query_ssd_temperature_ioctl() {
                        Some(temp) => self.cached_ssd_temp = Some(temp),
                        None => self.ssd_temp_circuit_broken = true,
                    }
                }
            }
            snap.ssd_temperature_c = self.cached_ssd_temp;
        }

        // 8. Defender Mode & RTP (registry fast path every 60s — zero WMI)
        if self
            .last_def_status_check
            .is_none_or(|t| t.elapsed().as_secs() >= 60)
        {
            self.last_def_status_check = Some(Instant::now());
            let (mode, rtp) = read_defender_mode_registry();
            self.cached_def_mode = mode;
            self.cached_def_rtp = rtp;
        }
        snap.defender_mode = self.cached_def_mode;
        snap.defender_rtp_enabled = self.cached_def_rtp;

        // 9. Process Table (AM-PPL Defender, MinimalAD self, Top-10 CPU/RAM/Disk)
        let collect_top = detail_open || force_top_procs;
        let adaptive_due = collect_top
            || self.cached_def_cpu >= 15.0
            || self
                .last_proc_sample
                .is_none_or(|t| t.elapsed().as_millis() >= 1900);
        if adaptive_due {
            self.sample_processes(collect_top, &mut snap);
        } else {
            snap.defender_process_found = self.cached_def_found;
            snap.defender_cpu_percent = self.cached_def_cpu;
            snap.defender_memory_mb = self.cached_def_mem;
            snap.defender_io_read_bytes_per_sec = self.cached_def_r;
            snap.defender_io_write_bytes_per_sec = self.cached_def_w;
            snap.minimalad_cpu_percent = self.cached_av_cpu;
            snap.minimalad_ui_memory_mb = self.cached_av_ui_mb;
            snap.minimalad_service_memory_mb = self.cached_av_svc_mb;
            snap.minimalad_memory_mb = self.cached_av_ui_mb + self.cached_av_svc_mb;
        }

        snap.sampling_duration_us = started.elapsed().as_micros() as u64;
        snap
    }

    fn sample_cpu_total(&mut self) -> f64 {
        let (mut idle, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        if unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.is_err() {
            return 0.0;
        }
        let i = ft_u64(idle);
        let k = ft_u64(kernel);
        let u = ft_u64(user);
        let pct = if self.has_prev_cpu {
            let di = i.saturating_sub(self.prev_idle);
            let dk = k.saturating_sub(self.prev_kernel);
            let du = u.saturating_sub(self.prev_user);
            let total = dk.saturating_add(du);
            if total > 0 {
                let busy = total.saturating_sub(di);
                ((busy as f64 / total as f64) * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            }
        } else {
            0.0
        };
        self.prev_idle = i;
        self.prev_kernel = k;
        self.prev_user = u;
        self.has_prev_cpu = true;
        pct
    }

    fn sample_per_core_cpu(&mut self) -> Vec<f32> {
        let mut cur = vec![SystemProcessorPerformanceInformation::default(); self.logical_cpus];
        let mut ret_len = 0u32;
        let status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION_CLASS,
                cur.as_mut_ptr() as *mut c_void,
                (cur.len() * std::mem::size_of::<SystemProcessorPerformanceInformation>()) as u32,
                &mut ret_len,
            )
        };
        if status < 0 {
            return Vec::new();
        }
        let count =
            (ret_len as usize) / std::mem::size_of::<SystemProcessorPerformanceInformation>();
        cur.truncate(count);
        let mut out = vec![0.0f32; cur.len()];
        if self.prev_cores.len() == cur.len() {
            for (idx, (c, p)) in cur.iter().zip(self.prev_cores.iter()).enumerate() {
                let di = (c.idle_time - p.idle_time).max(0) as f64;
                let dk = (c.kernel_time - p.kernel_time).max(0) as f64;
                let du = (c.user_time - p.user_time).max(0) as f64;
                let total = dk + du;
                if total > 0.0 {
                    out[idx] = (((total - di) / total) * 100.0).clamp(0.0, 100.0) as f32;
                }
            }
        }
        self.prev_cores = cur;
        out
    }

    fn sample_network(&mut self) -> (f64, f64) {
        let mut table_ptr: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if unsafe { GetIfTable2(&mut table_ptr) }.is_err() || table_ptr.is_null() {
            return (0.0, 0.0);
        }
        let mut total_in = 0u64;
        let mut total_out = 0u64;
        unsafe {
            let count = (*table_ptr).NumEntries as usize;
            let rows = std::slice::from_raw_parts((*table_ptr).Table.as_ptr(), count);
            for row in rows {
                let if_type = row.Type;
                let flags = row.InterfaceAndOperStatusFlags._bitfield;
                let is_hw = (flags & 0x01) != 0;
                let is_filter = (flags & 0x02) != 0;
                if row.OperStatus == IfOperStatusUp
                    && is_hw
                    && !is_filter
                    && if_type != 24
                    && if_type != 131
                {
                    total_in = total_in.wrapping_add(row.InOctets);
                    total_out = total_out.wrapping_add(row.OutOctets);
                }
            }
            FreeMibTable(table_ptr as *const c_void);
        }
        let now = Instant::now();
        let (down, up) = if let Some(prev_t) = self.last_net_sample {
            let dt = now.duration_since(prev_t).as_secs_f64();
            if dt > 0.05 {
                let din = total_in.saturating_sub(self.prev_net_in) as f64 / dt;
                let dout = total_out.saturating_sub(self.prev_net_out) as f64 / dt;
                (din, dout)
            } else {
                (0.0, 0.0)
            }
        } else {
            (0.0, 0.0)
        };
        self.prev_net_in = total_in;
        self.prev_net_out = total_out;
        self.last_net_sample = Some(now);
        (down, up)
    }

    fn sample_processes(&mut self, collect_top: bool, snap: &mut PerfSnapshot) {
        // Grow reusable buffer on STATUS_INFO_LENGTH_MISMATCH
        let mut ret_len = 0u32;
        loop {
            let status = unsafe {
                NtQuerySystemInformation(
                    SYSTEM_PROCESS_INFORMATION_CLASS,
                    self.proc_buf.as_mut_ptr() as *mut c_void,
                    self.proc_buf.len() as u32,
                    &mut ret_len,
                )
            };
            if status == STATUS_INFO_LENGTH_MISMATCH {
                let next_cap = ((ret_len as usize).max(self.proc_buf.len()) + 256 * 1024)
                    .min(16 * 1024 * 1024);
                self.proc_buf.resize(next_cap, 0);
                continue;
            }
            if status < 0 {
                return;
            }
            break;
        }

        let now = Instant::now();
        let dt_secs = self
            .last_proc_sample
            .map(|t| now.duration_since(t).as_secs_f64())
            .unwrap_or(0.0);
        let denom = dt_secs * self.logical_cpus as f64 * 1e7; // 100ns units

        let mut def_found = false;
        let mut def_cpu = 0.0;
        let mut def_mem = 0.0;
        let mut def_r = 0.0;
        let mut def_w = 0.0;

        let mut av_cpu = 0.0;
        let mut av_ui_mb = 0.0;
        let mut av_svc_mb = 0.0;

        let mut top_cpu: Vec<ProcessUsage> = if collect_top {
            Vec::with_capacity(11)
        } else {
            Vec::new()
        };
        let mut top_mem: Vec<ProcessUsage> = if collect_top {
            Vec::with_capacity(11)
        } else {
            Vec::new()
        };
        let mut top_disk: Vec<ProcessUsage> = if collect_top {
            Vec::with_capacity(11)
        } else {
            Vec::new()
        };

        let mut offset = 0usize;
        let buf_len = self.proc_buf.len();

        while offset + 256 <= buf_len {
            let base = unsafe { self.proc_buf.as_ptr().add(offset) };
            // Exact x64 SYSTEM_PROCESS_INFORMATION offsets (verified against C# NativePerformanceApi.cs)
            let next_offset = unsafe { *(base as *const u32) } as usize;
            let working_set_private = unsafe { *(base.add(8) as *const i64) }.max(0) as u64;
            let user_time = unsafe { *(base.add(40) as *const i64) }.max(0) as u64;
            let kernel_time = unsafe { *(base.add(48) as *const i64) }.max(0) as u64;
            let name_len_bytes = unsafe { *(base.add(56) as *const u16) } as usize;
            let name_ptr = unsafe { *(base.add(64) as *const *const u16) };
            let pid = unsafe { *(base.add(80) as *const usize) } as u32;
            let working_set_size = unsafe { *(base.add(136) as *const usize) } as u64;
            let read_transfer = unsafe { *(base.add(232) as *const i64) }.max(0) as u64;
            let write_transfer = unsafe { *(base.add(240) as *const i64) }.max(0) as u64;

            if pid != 0 {
                let name_slice: &[u16] = if !name_ptr.is_null() && name_len_bytes >= 2 {
                    unsafe { std::slice::from_raw_parts(name_ptr, name_len_bytes / 2) }
                } else {
                    &[]
                };

                let is_def = utf16_eq_ascii_ci(name_slice, b"MsMpEng.exe");
                let is_svc = utf16_eq_ascii_ci(name_slice, b"MinimalAD.Service.exe")
                    || utf16_eq_ascii_ci(name_slice, b"minimalad-service.exe");
                let is_ui = pid == self.self_pid
                    || utf16_eq_ascii_ci(name_slice, b"MinimalAD.exe")
                    || utf16_eq_ascii_ci(name_slice, b"MinimalAD.UI.exe");

                // Fast path: when detail panel closed, zero heap allocations and only track target processes!
                if collect_top || is_def || is_svc || is_ui {
                    let cpu_100ns = user_time.saturating_add(kernel_time);
                    let (cpu_pct, r_bps, w_bps) = if let Some(prev) = self.prev_procs.get(&pid)
                        && dt_secs > 0.05
                    {
                        let dcpu = cpu_100ns.saturating_sub(prev.cpu_time_100ns) as f64;
                        let dr = read_transfer.saturating_sub(prev.read_bytes) as f64 / dt_secs;
                        let dw = write_transfer.saturating_sub(prev.write_bytes) as f64 / dt_secs;
                        (((dcpu / denom) * 100.0).clamp(0.0, 100.0), dr, dw)
                    } else {
                        (0.0, 0.0, 0.0)
                    };

                    self.prev_procs.insert(
                        pid,
                        PrevProcSample {
                            cpu_time_100ns: cpu_100ns,
                            read_bytes: read_transfer,
                            write_bytes: write_transfer,
                        },
                    );

                    let mem_bytes = if working_set_private > 0 {
                        working_set_private
                    } else {
                        working_set_size
                    };
                    let mem_mb = mem_bytes as f64 / (1024.0 * 1024.0);

                    if is_def {
                        def_found = true;
                        def_cpu += cpu_pct;
                        def_mem += mem_mb;
                        def_r += r_bps;
                        def_w += w_bps;
                    }
                    if is_ui {
                        av_cpu += cpu_pct;
                        av_ui_mb += mem_mb;
                    } else if is_svc {
                        av_cpu += cpu_pct;
                        av_svc_mb += mem_mb;
                    }

                    if collect_top {
                        let io_bps = r_bps + w_bps;
                        let wants_cpu = top_cpu.len() < 10
                            || top_cpu
                                .last()
                                .is_some_and(|last| cpu_pct > last.cpu_percent);
                        let wants_mem = top_mem.len() < 10
                            || top_mem
                                .last()
                                .is_some_and(|last| mem_mb > last.working_set_mb);
                        let wants_disk = top_disk.len() < 10
                            || top_disk
                                .last()
                                .is_some_and(|last| io_bps > last.io_bytes_per_sec);
                        if wants_cpu || wants_mem || wants_disk {
                            let name = if name_slice.is_empty() {
                                String::from("System")
                            } else {
                                String::from_utf16_lossy(name_slice)
                            };
                            let usage = ProcessUsage {
                                pid,
                                is_dev_tool: is_dev_tool_process(&name),
                                is_defender: is_def,
                                name,
                                cpu_percent: cpu_pct,
                                working_set_mb: mem_mb,
                                io_bytes_per_sec: io_bps,
                            };
                            if wants_cpu {
                                insert_top_k(&mut top_cpu, usage.clone(), 10, |a, b| {
                                    b.cpu_percent.total_cmp(&a.cpu_percent)
                                });
                            }
                            if wants_mem {
                                insert_top_k(&mut top_mem, usage.clone(), 10, |a, b| {
                                    b.working_set_mb.total_cmp(&a.working_set_mb)
                                });
                            }
                            if wants_disk {
                                insert_top_k(&mut top_disk, usage, 10, |a, b| {
                                    b.io_bytes_per_sec.total_cmp(&a.io_bytes_per_sec)
                                });
                            }
                        }
                    }
                }
            }

            if next_offset == 0 {
                break;
            }
            offset = offset.saturating_add(next_offset);
        }

        // Prevent map bloat if many short-lived PIDs exited
        if self.prev_procs.len() > 2048 {
            self.prev_procs.clear();
        }
        self.last_proc_sample = Some(now);
        self.cached_def_found = def_found;
        self.cached_def_cpu = def_cpu;
        self.cached_def_mem = def_mem;
        self.cached_def_r = def_r;
        self.cached_def_w = def_w;
        self.cached_av_cpu = av_cpu;
        self.cached_av_ui_mb = av_ui_mb;
        self.cached_av_svc_mb = av_svc_mb;

        snap.defender_process_found = def_found;
        snap.defender_cpu_percent = def_cpu;
        snap.defender_memory_mb = def_mem;
        snap.defender_io_read_bytes_per_sec = def_r;
        snap.defender_io_write_bytes_per_sec = def_w;
        snap.minimalad_cpu_percent = av_cpu;
        snap.minimalad_ui_memory_mb = av_ui_mb;
        snap.minimalad_service_memory_mb = av_svc_mb;
        snap.minimalad_memory_mb = av_ui_mb + av_svc_mb;
        snap.top_cpu_processes = top_cpu;
        snap.top_memory_processes = top_mem;
        snap.top_disk_processes = top_disk;
    }
}

impl Default for SystemMetricsCollector {
    fn default() -> Self {
        Self::new()
    }
}

fn insert_top_k<T, F>(list: &mut Vec<T>, item: T, k: usize, cmp: F)
where
    F: Fn(&T, &T) -> std::cmp::Ordering,
{
    if list.len() == k && cmp(&item, &list[k - 1]) != std::cmp::Ordering::Less {
        return;
    }
    let pos = list
        .iter()
        .position(|existing| cmp(&item, existing) == std::cmp::Ordering::Less)
        .unwrap_or(list.len());
    list.insert(pos, item);
    if list.len() > k {
        list.pop();
    }
}

#[inline]
fn ft_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

fn sample_memory() -> (f64, f64, f64) {
    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut mem) }.is_err() || mem.ullTotalPhys == 0 {
        return (0.0, 0.0, 0.0);
    }
    let gb = 1024.0 * 1024.0 * 1024.0;
    let total = mem.ullTotalPhys as f64 / gb;
    let used = mem.ullTotalPhys.saturating_sub(mem.ullAvailPhys) as f64 / gb;
    let pct = (used / total * 100.0).clamp(0.0, 100.0);
    (pct, used, total)
}

#[inline]
fn utf16_eq_ascii_ci(slice: &[u16], ascii: &[u8]) -> bool {
    if slice.len() != ascii.len() {
        return false;
    }
    slice
        .iter()
        .zip(ascii.iter())
        .all(|(&w, &b)| w <= 0x7F && (w as u8).eq_ignore_ascii_case(&b))
}

fn sample_cpu_frequency_mhz(logical_cpus: usize, pdh_perf_pct: Option<f64>) -> f64 {
    let count = logical_cpus.max(1);
    let mut stack_buf = [ProcessorPowerInformation::default(); 64];
    let mut heap_buf = Vec::new();
    let info: &mut [ProcessorPowerInformation] = if count <= stack_buf.len() {
        &mut stack_buf[..count]
    } else {
        heap_buf.resize(count, ProcessorPowerInformation::default());
        &mut heap_buf
    };
    let status = unsafe {
        CallNtPowerInformation(
            windows::Win32::System::Power::POWER_INFORMATION_LEVEL(PROCESSOR_INFORMATION_LEVEL),
            None,
            0,
            Some(info.as_mut_ptr() as *mut c_void),
            std::mem::size_of_val(info) as u32,
        )
    };
    if status.0 != 0 {
        return 0.0;
    }
    let avg_max: f64 =
        info.iter().map(|p| p.max_mhz as f64).sum::<f64>() / info.len().max(1) as f64;
    let avg_cur: f64 =
        info.iter().map(|p| p.current_mhz as f64).sum::<f64>() / info.len().max(1) as f64;
    if let Some(pct) = pdh_perf_pct
        && pct > 1.0
        && avg_max > 0.0
    {
        return avg_max * (pct / 100.0);
    }
    if avg_cur > 0.0 { avg_cur } else { avg_max }
}

fn query_dxgi_primary_adapter() -> Option<(String, f64)> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1().ok()? };
    let mut best: Option<(String, u64)> = None;
    for idx in 0..16u32 {
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(idx) }) else {
            break;
        };
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
            continue;
        }
        let vram = desc.DedicatedVideoMemory as u64;
        let name = minimalad_win32::from_wide(&desc.Description);
        if best.as_ref().is_none_or(|(_, b)| vram > *b) {
            best = Some((name, vram));
        }
    }
    best.map(|(n, v)| (n, v as f64 / (1024.0 * 1024.0)))
}

fn query_ssd_temperature_ioctl() -> Option<f64> {
    let path = to_wide(r"\\.\PhysicalDrive0");
    let handle = unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            Default::default(),
            None,
        )
    }
    .ok()?;
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    let query = StoragePropertyQuery {
        property_id: 49, // StorageDeviceTemperatureProperty
        query_type: 0,   // PropertyStandardQuery
        additional_parameters: [0; 4],
    };
    let mut desc = StorageTemperatureDataDescriptor::default();
    let mut bytes_ret = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(&query as *const _ as *const c_void),
            std::mem::size_of::<StoragePropertyQuery>() as u32,
            Some(&mut desc as *mut _ as *mut c_void),
            std::mem::size_of::<StorageTemperatureDataDescriptor>() as u32,
            Some(&mut bytes_ret),
            None,
        )
        .is_ok()
    };
    unsafe {
        let _ = CloseHandle(handle);
    }
    if ok && desc.info_count > 0 {
        let temp = desc.temperature_info[0].temperature;
        if temp > 0 && temp < 120 {
            return Some(temp as f64);
        }
    }
    None
}

fn read_defender_mode_registry() -> (DefenderRunningMode, bool) {
    const DEF_KEY: &str = r"SOFTWARE\Microsoft\Windows Defender";
    const RTP_KEY: &str = r"SOFTWARE\Microsoft\Windows Defender\Real-Time Protection";
    let disabled = read_dword(HKEY_LOCAL_MACHINE, DEF_KEY, "DisableAntiVirus").unwrap_or(0) != 0;
    let passive = read_dword(HKEY_LOCAL_MACHINE, DEF_KEY, "PassiveMode").unwrap_or(0) != 0;
    let rtp_off =
        read_dword(HKEY_LOCAL_MACHINE, RTP_KEY, "DisableRealtimeMonitoring").unwrap_or(0) != 0;
    if disabled {
        (DefenderRunningMode::Disabled, false)
    } else if passive {
        (DefenderRunningMode::Passive, !rtp_off)
    } else {
        (DefenderRunningMode::Active, !rtp_off)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collector_reads_real_system_metrics_without_admin() {
        let mut c = SystemMetricsCollector::new();
        let _ = c.sample(true, true, true, true, true);
        std::thread::sleep(std::time::Duration::from_millis(120));
        let s = c.sample(true, true, true, true, true);
        assert!(s.cpu_percent >= 0.0 && s.cpu_percent <= 100.0);
        assert!(s.ram_total_gb > 1.0);
        assert!(s.ram_percent > 0.0 && s.ram_percent <= 100.0);
        assert_eq!(s.per_core_cpu.len(), c.logical_cpus);
        assert!(!s.top_cpu_processes.is_empty());
        assert!(!s.top_memory_processes.is_empty());
    }
}
