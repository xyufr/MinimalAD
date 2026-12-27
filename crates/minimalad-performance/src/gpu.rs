//! GPU load, memory and temperature: PDH counters, the adapter from DXGI and the graphics kernel. NVML only fills gaps on
//! NVIDIA cards, because it takes 15 MB that it never gives back.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Arc;

use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Dxgi::{DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIAdapter1, IDXGIFactory1};
use windows::core::{GUID, HRESULT, Interface};

use crate::native::Library;
use crate::pdh::{Counter, Query};

const MB: f64 = 1024.0 * 1024.0;
pub const NVIDIA: u32 = 0x10DE;
pub const INTEL: u32 = 0x8086;

/// All real adapters. Drop them before the library.
pub fn adapters() -> Option<(Vec<IDXGIAdapter1>, Library)> {
    type Create = unsafe extern "system" fn(*const GUID, *mut *mut c_void) -> HRESULT;
    let library = Library::system("dxgi.dll")?;
    let mut found = Vec::new();
    // SAFETY: the documented signature. The factory is released at the end of the block, before the library.
    unsafe {
        let create: Create = library.function(c"CreateDXGIFactory1")?;
        let mut factory = std::ptr::null_mut();
        create(&IDXGIFactory1::IID, &mut factory).ok().ok()?;
        let factory = IDXGIFactory1::from_raw(factory);
        for index in 0..16 {
            let Ok(adapter) = factory.EnumAdapters1(index) else { break };
            let software = adapter.GetDesc1().is_ok_and(|d| d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0);
            if !software {
                found.push(adapter);
            }
        }
    }
    Some((found, library))
}

/// The adapter with the most memory of its own.
pub struct Card {
    pub name: Arc<str>,
    pub memory: u64,
    pub luid: u64,
    pub vendor: u32,
}

pub fn primary() -> Option<Card> {
    let (adapters, _library) = adapters()?;
    let mut best: Option<Card> = None;
    for adapter in adapters {
        // SAFETY: a valid adapter.
        let Ok(d) = (unsafe { adapter.GetDesc1() }) else { continue };
        if best.as_ref().is_none_or(|b| d.DedicatedVideoMemory as u64 > b.memory) {
            best = Some(Card {
                name: minimalad_win32::from_wide(&d.Description).trim().into(),
                memory: d.DedicatedVideoMemory as u64,
                luid: u64::from(d.AdapterLuid.HighPart as u32) << 32 | u64::from(d.AdapterLuid.LowPart),
                vendor: d.VendorId,
            });
        }
    }
    best
}

#[derive(Clone, Default)]
pub struct GpuUse {
    pub name: Option<Arc<str>>,
    pub percent: Option<f64>,
    pub used_mb: Option<f64>,
    pub total_mb: Option<f64>,
}

pub struct Gpu {
    counters: Option<(Query, Counter, Option<Counter>)>,
    primary: Option<Card>,
    /// Loaded when Windows itself does not know a figure. `None` inside: there is no NVML.
    nvml: Option<Option<Nvml>>,
    /// Load per engine, summed over the processes that use it. Reused.
    engines: Vec<(u64, f64)>,
    sampled: bool,
    /// How many readings in a row had no load or memory, and how many no temperature.
    gaps: u32,
    cold: u32,
    last_temperature: Option<f64>,
}

/// NVML costs 13 MB for as long as it is loaded. A single missing reading, which happens now and then, is no reason.
const LASTING: u32 = 3;

impl Gpu {
    pub fn new() -> Self {
        let counters = Query::new().and_then(|mut query| {
            let engines = query.add(r"\GPU Engine(*)\Utilization Percentage")?;
            let memory = query.add(r"\GPU Adapter Memory(*)\Dedicated Usage");
            query.collect();
            Some((query, engines, memory))
        });
        Self {
            counters,
            primary: primary(),
            nvml: None,
            engines: Vec::new(),
            sampled: false,
            gaps: 0,
            cold: 0,
            last_temperature: None,
        }
    }

    fn nvml(&mut self) -> Option<&Nvml> {
        // On any other primary card the figures would belong to the wrong adapter.
        let nvidia = self.primary.as_ref().is_some_and(|p| p.vendor == NVIDIA);
        self.nvml.get_or_insert_with(|| nvidia.then(Nvml::new).flatten()).as_ref()
    }

    pub fn sample(&mut self) -> GpuUse {
        let (mut percent, mut used) = (None, None);
        if let Some((query, engines, memory)) = &mut self.counters
            && query.collect()
        {
            let loads = &mut self.engines;
            loads.clear();
            query.each(*engines, |name, value| {
                // pid_1234_luid_0x00000000_0x0000CEE6_phys_0_eng_0_engtype_3D: one engine from "luid" on.
                let Some(at) = find(name, "luid_") else { return };
                let engine = hash(&name[at..]);
                match loads.iter_mut().find(|(id, _)| *id == engine) {
                    Some((_, sum)) => *sum += value,
                    None => loads.push((engine, value)),
                }
            });
            percent = loads.iter().map(|(_, sum)| sum.min(100.0)).reduce(f64::max);
            if let (Some(counter), Some(primary)) = (*memory, &self.primary) {
                query.each(counter, |name, value| {
                    if luid(name) == Some(primary.luid) {
                        used = Some(used.unwrap_or(0.0) + value / MB);
                    }
                });
            }
        }
        let mut total = self.primary.as_ref().map(|p| p.memory as f64 / MB).filter(|mb| *mb > 0.0);
        // The first reading has no load yet, which is no gap.
        let gap = self.sampled && (percent.is_none() || used.is_none() || total.is_none());
        self.sampled = true;
        self.gaps = if gap { self.gaps + 1 } else { 0 };
        if self.gaps >= LASTING
            && let Some(nvml) = self.nvml()
        {
            percent = percent.or_else(|| nvml.percent());
            let memory = nvml.memory();
            used = used.or(memory.map(|m| m.used as f64 / MB));
            total = total.or(memory.map(|m| m.total as f64 / MB));
        }
        GpuUse { name: self.primary.as_ref().map(|p| p.name.clone()), percent, used_mb: used, total_mb: total }
    }

    /// `measured` is what [`kernel_temperature`] found. The library of NVIDIA helps out when that is nothing.
    pub fn temperature(&mut self, measured: Option<f64>) -> Option<f64> {
        self.cold = if measured.is_none() { self.cold + 1 } else { 0 };
        self.last_temperature = match self.cold {
            0 => measured,
            // The value of a moment ago is still close.
            n if n < LASTING => self.last_temperature,
            _ => self.nvml()?.temperature(),
        };
        self.last_temperature
    }
}

/// D3DKMT_ADAPTER_PERFDATA
#[repr(C)]
#[derive(Default)]
struct PerfData {
    physical_adapter: u32,
    memory_frequencies: [u64; 3],
    memory_bandwidth: u64,
    pcie_bandwidth: u64,
    fan_rpm: u32,
    power: u32,
    /// Tenths of a degree Celsius.
    temperature: u32,
    power_state_override: u8,
}

#[repr(C)]
struct QueryAdapterInfo {
    adapter: u32,
    kind: u32,
    data: *mut c_void,
    size: u32,
}

#[repr(C)]
struct OpenAdapterFromLuid {
    luid: LUID,
    adapter: u32,
}

/// Where Task Manager gets the temperature from. Works with the drivers of every vendor since WDDM 2.4.
pub fn kernel_temperature(luid: u64) -> Option<f64> {
    const ADAPTER_PERF_DATA: u32 = 62;
    let library = Library::system("gdi32.dll")?;
    // SAFETY: the signatures and structures of d3dkmthk.h. An opened adapter is closed again.
    unsafe {
        let open: unsafe extern "system" fn(*mut OpenAdapterFromLuid) -> i32 =
            library.function(c"D3DKMTOpenAdapterFromLuid")?;
        let query: unsafe extern "system" fn(*const QueryAdapterInfo) -> i32 =
            library.function(c"D3DKMTQueryAdapterInfo")?;
        let close: unsafe extern "system" fn(*const u32) -> i32 = library.function(c"D3DKMTCloseAdapter")?;
        let luid = LUID { LowPart: luid as u32, HighPart: (luid >> 32) as i32 };
        let mut opened = OpenAdapterFromLuid { luid, adapter: 0 };
        (open(&mut opened) == 0).then_some(())?;
        let mut data = PerfData::default();
        let status = query(&QueryAdapterInfo {
            adapter: opened.adapter,
            kind: ADAPTER_PERF_DATA,
            data: (&raw mut data).cast(),
            size: size_of::<PerfData>() as u32,
        });
        close(&opened.adapter);
        let celsius = f64::from(data.temperature) / 10.0;
        (status == 0 && celsius > 0.0 && celsius < 150.0).then_some(celsius)
    }
}

fn find(name: &[u16], text: &str) -> Option<usize> {
    name.windows(text.len()).position(|w| w.iter().zip(text.bytes()).all(|(c, t)| *c == u16::from(t)))
}

/// FNV-1a
fn hash(name: &[u16]) -> u64 {
    name.iter().fold(0xcbf2_9ce4_8422_2325, |h, c| (h ^ u64::from(*c)).wrapping_mul(0x100_0000_01b3))
}

/// The adapter in `luid_0x00000000_0x0000CEE6_phys_0`.
fn luid(name: &[u16]) -> Option<u64> {
    let start = find(name, "luid_0x")? + "luid_0x".len();
    let hex = |from: usize| {
        name.get(from..from + 8)?
            .iter()
            .try_fold(0, |n: u64, c| Some(n << 4 | u64::from(char::from_u32(u32::from(*c))?.to_digit(16)?)))
    };
    Some(hex(start)? << 32 | hex(start + "00000000_0x".len())?)
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NvmlMemory {
    total: u64,
    free: u64,
    used: u64,
}

#[repr(C)]
#[derive(Default)]
struct NvmlLoad {
    gpu: u32,
    memory: u32,
}

/// The first card, through the library that comes with the NVIDIA driver.
struct Nvml {
    device: *mut c_void,
    shutdown: unsafe extern "C" fn() -> i32,
    temperature: Option<unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32>,
    load: Option<unsafe extern "C" fn(*mut c_void, *mut NvmlLoad) -> i32>,
    memory: Option<unsafe extern "C" fn(*mut c_void, *mut NvmlMemory) -> i32>,
    _library: Library,
}

impl Nvml {
    fn new() -> Option<Self> {
        let library = Library::system("nvml.dll").or_else(|| {
            let programs = PathBuf::from(std::env::var_os("ProgramFiles")?);
            Library::at(&programs.join(r"NVIDIA Corporation\NVSMI\nvml.dll"))
        })?;
        // SAFETY: the signatures of nvml.h. After a successful init, `Nvml` shuts it down on drop.
        unsafe {
            let init: unsafe extern "C" fn() -> i32 =
                library.function(c"nvmlInit_v2").or_else(|| library.function(c"nvmlInit"))?;
            let device: unsafe extern "C" fn(u32, *mut *mut c_void) -> i32 = library
                .function(c"nvmlDeviceGetHandleByIndex_v2")
                .or_else(|| library.function(c"nvmlDeviceGetHandleByIndex"))?;
            let shutdown = library.function(c"nvmlShutdown")?;
            (init() == 0).then_some(())?;
            let mut nvml = Self {
                device: std::ptr::null_mut(),
                shutdown,
                temperature: library.function(c"nvmlDeviceGetTemperature"),
                load: library.function(c"nvmlDeviceGetUtilizationRates"),
                memory: library.function(c"nvmlDeviceGetMemoryInfo"),
                _library: library,
            };
            (device(0, &mut nvml.device) == 0 && !nvml.device.is_null()).then_some(nvml)
        }
    }

    fn temperature(&self) -> Option<f64> {
        let mut celsius = 0;
        // SAFETY: a valid device; sensor 0 is the GPU itself.
        let status = unsafe { self.temperature?(self.device, 0, &mut celsius) };
        (status == 0 && (1..150).contains(&celsius)).then_some(f64::from(celsius))
    }

    fn percent(&self) -> Option<f64> {
        let mut load = NvmlLoad::default();
        // SAFETY: a valid device.
        (unsafe { self.load?(self.device, &mut load) } == 0).then(|| f64::from(load.gpu.min(100)))
    }

    fn memory(&self) -> Option<NvmlMemory> {
        let mut memory = NvmlMemory::default();
        // SAFETY: a valid device.
        (unsafe { self.memory?(self.device, &mut memory) } == 0 && memory.total > 0).then_some(memory)
    }
}

impl Drop for Nvml {
    fn drop(&mut self) {
        // SAFETY: initialized once by `new`; the library is unloaded afterwards.
        unsafe { (self.shutdown)() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_counter_names() {
        let wide = |s: &str| s.encode_utf16().collect::<Vec<_>>();
        assert_eq!(luid(&wide("luid_0x00000001_0x0000CEE6_phys_0")), Some(0x1_0000_CEE6));
        assert_eq!(luid(&wide("luid_0x0000")), None);
        let engine = |pid: &str, engine: &str| {
            let name = wide(&format!("pid_{pid}_luid_0x00000000_0x0000CEE6_phys_0_eng_{engine}"));
            hash(&name[find(&name, "luid_").unwrap()..])
        };
        assert_eq!(engine("4", "0_engtype_3D"), engine("1234", "0_engtype_3D"));
        assert_ne!(engine("4", "0_engtype_3D"), engine("4", "1_engtype_3D"));
    }
}
