//! GPU use per process, from the counters that Task Manager shows too.

use minimalad_win32::wide;
use windows::Win32::System::Performance::*;
use windows::core::PCWSTR;

pub struct Gpu {
    query: PDH_HQUERY,
    engines: PDH_HCOUNTER,
    dedicated: PDH_HCOUNTER,
    shared: PDH_HCOUNTER,
    buffer: Vec<u64>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct GpuUse {
    /// The busiest engine, like in Task Manager.
    pub percent: f64,
    pub dedicated_bytes: f64,
    pub shared_bytes: f64,
}

impl Gpu {
    /// `None` when Windows has no such counters, for example on a virtual machine.
    pub fn new() -> Option<Self> {
        let mut query = PDH_HQUERY::default();
        // SAFETY: `query` receives the handle, which is closed on drop.
        if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) } != 0 {
            return None;
        }
        let none = PDH_HCOUNTER::default();
        let mut gpu = Self { query, engines: none, dedicated: none, shared: none, buffer: Vec::new() };
        gpu.engines = gpu.add(r"\GPU Engine(*)\Utilization Percentage")?;
        gpu.dedicated = gpu.add(r"\GPU Process Memory(*)\Dedicated Usage")?;
        gpu.shared = gpu.add(r"\GPU Process Memory(*)\Shared Usage")?;
        // SAFETY: the query is open. The use of the engines is the difference between two collections.
        (unsafe { PdhCollectQueryData(gpu.query) } == 0).then_some(gpu)
    }

    fn add(&self, path: &str) -> Option<PDH_HCOUNTER> {
        let (path, mut counter) = (wide(path), PDH_HCOUNTER::default());
        // SAFETY: the path is null-terminated and the query is open.
        let code = unsafe { PdhAddEnglishCounterW(self.query, PCWSTR(path.as_ptr()), 0, &mut counter) };
        (code == 0).then_some(counter)
    }

    /// The use since the last call.
    pub fn read(&mut self, ids: &[u32]) -> Option<GpuUse> {
        // SAFETY: the query is open.
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return None;
        }
        // An engine is shared by the processes, so its parts are added up before the busiest is chosen.
        let mut engines = std::collections::BTreeMap::<String, f64>::new();
        self.each(self.engines, ids, |engine, value| *engines.entry(engine.to_owned()).or_default() += value)?;
        let mut result = GpuUse { percent: engines.into_values().fold(0.0, f64::max), ..Default::default() };
        self.each(self.dedicated, ids, |_, value| result.dedicated_bytes += value)?;
        self.each(self.shared, ids, |_, value| result.shared_bytes += value)?;
        Some(result)
    }

    /// Calls `found` with the name behind the process id and the value, for the processes asked for.
    fn each(&mut self, counter: PDH_HCOUNTER, ids: &[u32], mut found: impl FnMut(&str, f64)) -> Option<()> {
        let mut count = 0;
        loop {
            let mut size = size_of_val(&self.buffer[..]) as u32;
            let target = (size > 0).then_some(self.buffer.as_mut_ptr().cast());
            // SAFETY: `size` is the size of the buffer in bytes; without a buffer it is zero.
            match unsafe { PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, target) } {
                0 => break,
                // New processes can appear between two calls, so leave some room.
                PDH_MORE_DATA => self.buffer.resize((size as usize + 4096).div_ceil(8), 0),
                _ => return None,
            }
        }
        if count == 0 {
            return Some(());
        }
        // SAFETY: Windows wrote `count` items to the start of the buffer, which is aligned for them. The names point
        // into the same buffer and are null-terminated.
        let items = unsafe {
            std::slice::from_raw_parts(self.buffer.as_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>(), count as usize)
        };
        for item in items.iter().filter(|i| i.FmtValue.CStatus <= 1) {
            // SAFETY: as above; with PDH_FMT_DOUBLE the value is a double.
            let (name, value) = unsafe { (item.szName.to_string(), item.FmtValue.Anonymous.doubleValue) };
            let Ok(name) = name else { continue };
            if let Some((id, rest)) = name.strip_prefix("pid_").and_then(|n| n.split_once('_'))
                && id.parse().is_ok_and(|id| ids.contains(&id))
            {
                found(rest, value);
            }
        }
        Some(())
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        // SAFETY: the query is owned and closed once, together with its counters.
        unsafe { PdhCloseQuery(self.query) };
    }
}
