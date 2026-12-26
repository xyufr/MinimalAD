//! CPU, memory and disk figures.

use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Power::PROCESSOR_POWER_INFORMATION;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;
use windows::Win32::System::WindowsProgramming::SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION as CoreTimes;

use crate::native::{Library, NtQuerySystemInformation, SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION};
use crate::pdh::{Counter, Query};

/// Busy share between two readings of (idle, total) time.
fn busy_percent(before: (u64, u64), now: (u64, u64)) -> Option<f64> {
    let (idle, total) = (now.0.saturating_sub(before.0), now.1.saturating_sub(before.1));
    (total > 0).then(|| total.saturating_sub(idle) as f64 * 100.0 / total as f64)
}

#[derive(Default)]
pub struct TotalCpu {
    last: Option<(u64, u64)>,
    percent: f64,
}

impl TotalCpu {
    pub fn sample(&mut self) -> f64 {
        let ticks = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
        let [mut idle, mut kernel, mut user] = [FILETIME::default(); 3];
        // SAFETY: three valid outputs.
        if unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.is_ok() {
            // Kernel time includes the idle time.
            let now = (ticks(idle), ticks(kernel) + ticks(user));
            if let Some(percent) = self.last.and_then(|last| busy_percent(last, now)) {
                self.percent = percent;
            }
            self.last = Some(now);
        }
        self.percent
    }
}

/// CPU use per core. Its first sample is only the starting point.
#[derive(Default)]
pub struct CoreCpu {
    times: Vec<CoreTimes>,
    last: Vec<(u64, u64)>,
}

impl CoreCpu {
    pub fn sample(&mut self, out: &mut Vec<f32>) {
        out.clear();
        // One processor group has at most 64 cores.
        self.times.resize(64, CoreTimes::default());
        let mut size = 0;
        // SAFETY: the length passed is that of the buffer in bytes.
        let status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION,
                self.times.as_mut_ptr().cast(),
                size_of_val(&self.times[..]) as u32,
                &mut size,
            )
        };
        if status != 0 {
            return self.last.clear();
        }
        let count = size as usize / size_of::<CoreTimes>();
        let now = self.times[..count].iter().map(|t| (t.IdleTime as u64, (t.KernelTime + t.UserTime) as u64));
        if self.last.len() == count {
            out.extend(self.last.iter().zip(now.clone()).map(|(l, n)| busy_percent(*l, n).unwrap_or(0.0) as f32));
        }
        self.last.clear();
        self.last.extend(now);
    }
}

/// Used and total bytes of physical memory.
pub fn memory() -> Option<(u64, u64)> {
    let mut status = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: the structure carries its size.
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    let total = status.ullTotalPhys;
    (total > 0).then(|| (total.saturating_sub(status.ullAvailPhys), total))
}

/// Average (current, base) MHz of all cores.
fn power_mhz() -> Option<(f64, f64)> {
    type Function = unsafe extern "system" fn(i32, *const u8, u32, *mut PROCESSOR_POWER_INFORMATION, u32) -> i32;
    const PROCESSOR_INFORMATION: i32 = 11;
    let library = Library::system("powrprof.dll")?;
    // SAFETY: the documented signature.
    let query: Function = unsafe { library.function(c"CallNtPowerInformation") }?;
    let mut cores = vec![PROCESSOR_POWER_INFORMATION::default(); crate::native::core_count() as usize];
    // SAFETY: the length passed is that of the buffer in bytes.
    let status = unsafe {
        query(PROCESSOR_INFORMATION, std::ptr::null(), 0, cores.as_mut_ptr(), size_of_val(&cores[..]) as u32)
    };
    let sum = |f: fn(&PROCESSOR_POWER_INFORMATION) -> u32| {
        cores.iter().map(|c| f64::from(f(c))).sum::<f64>() / cores.len() as f64
    };
    (status == 0).then(|| (sum(|c| c.CurrentMhz), sum(|c| c.MaxMhz)))
}

struct Zone {
    first: f64,
    moved: bool,
}

/// CPU frequency with turbo, and the temperature of the ACPI thermal zones.
pub struct CpuDetails {
    query: Option<(Query, Counter)>,
    base_mhz: Option<f64>,
}

impl CpuDetails {
    pub fn new() -> Self {
        let query = Query::new().and_then(|mut query| {
            let counter = query.add(r"\Processor Information(_Total)\% Processor Performance")?;
            query.collect();
            Some((query, counter))
        });
        Self { query, base_mhz: power_mhz().map(|(_, base)| base).filter(|mhz| *mhz > 0.0) }
    }

    pub fn mhz(&mut self) -> Option<f64> {
        let performance = self.query.as_mut().and_then(|(query, counter)| {
            query.collect().then(|| query.value(*counter)).flatten().filter(|p| (1.0..300.0).contains(p))
        });
        match (performance, self.base_mhz) {
            // The way Task Manager gets the turbo frequency.
            (Some(percent), Some(base)) => Some(base * percent / 100.0),
            _ => power_mhz().map(|(current, _)| current).filter(|mhz| *mhz > 0.0),
        }
    }
}

/// ACPI thermal zones. Many boards report a constant that is no temperature at all, so a zone only counts after its
/// value has changed.
#[derive(Default)]
pub struct ThermalZones {
    zones: Vec<Zone>,
    unsupported: bool,
}

impl ThermalZones {
    pub fn read(&mut self) -> Option<f64> {
        if self.unsupported {
            return None;
        }
        let mut hottest = None;
        let mut index = 0;
        let read = Query::new().is_some_and(|mut query| {
            let Some(counter) = query.add(r"\Thermal Zone Information(*)\High Precision Temperature") else {
                return false;
            };
            query.collect()
                && query.each(counter, |_, tenths_of_kelvin| {
                    hottest =
                        self.zone(index, tenths_of_kelvin / 10.0 - 273.15).into_iter().chain(hottest).reduce(f64::max);
                    index += 1;
                })
        });
        // No thermal zone now means none later.
        self.unsupported = !read || index == 0;
        hottest
    }

    fn zone(&mut self, index: usize, celsius: f64) -> Option<f64> {
        if index >= self.zones.len() {
            self.zones.push(Zone { first: celsius, moved: false });
        }
        let zone = &mut self.zones[index];
        zone.moved |= (celsius - zone.first).abs() > 0.05;
        (zone.moved && celsius > 5.0 && celsius < 125.0).then_some(crate::models::round_to(celsius, 1))
    }
}

/// Read and write speed of all physical disks together.
pub struct DiskSpeed {
    query: Query,
    read: Counter,
    write: Counter,
}

impl DiskSpeed {
    pub fn new() -> Option<Self> {
        let mut query = Query::new()?;
        let read = query.add(r"\PhysicalDisk(_Total)\Disk Read Bytes/sec")?;
        let write = query.add(r"\PhysicalDisk(_Total)\Disk Write Bytes/sec")?;
        query.collect();
        Some(Self { query, read, write })
    }

    pub fn sample(&mut self) -> (Option<f64>, Option<f64>) {
        if !self.query.collect() {
            return (None, None);
        }
        (self.query.value(self.read), self.query.value(self.write))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_thermal_zones_are_not_a_temperature() {
        let mut zones = ThermalZones::default();
        assert_eq!(zones.zone(0, 27.85), None);
        assert_eq!(zones.zone(0, 27.85), None);
        assert_eq!(zones.zone(1, 45.0), None);
        assert_eq!(zones.zone(1, 46.04), Some(46.0));
        assert_eq!(zones.zone(1, 45.0), Some(45.0));
        assert_eq!(zones.zone(0, 200.0), None);
    }

    #[test]
    fn busy_share_ignores_clocks_that_run_backwards() {
        assert_eq!(busy_percent((0, 0), (75, 100)), Some(25.0));
        assert_eq!(busy_percent((50, 100), (50, 100)), None);
        assert_eq!(busy_percent((50, 100), (10, 50)), None);
    }
}
