//! What this process itself uses, for the developer overlay. Nothing runs unless a [`SelfSampler`] is asked.

use std::fmt::Write;
use std::path::Path;
use std::time::Instant;

use minimalad_core::time::Ticks;
use minimalad_win32::OwnedHandle;
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{HANDLE, STILL_ACTIVE};
use windows::Win32::Graphics::Dxgi::{
    DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3,
};
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX, PROCESS_MEMORY_COUNTERS_EX2,
};
use windows::Win32::System::Threading::{
    GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetExitCodeThread, GetGuiResources, GetProcessHandleCount,
    GetProcessIoCounters, IO_COUNTERS, THREAD_QUERY_LIMITED_INFORMATION,
};
use windows::core::Interface;

use crate::models::round_to;
use crate::monitor::SamplingCost;
use crate::native::{Library, clock, core_count, cycles_percent, process_cycles};

/// Sizes are bytes. `None` means Windows did not tell, or a rate that has no previous sample yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SelfRecord {
    pub time: Ticks,
    /// Percent of all cores.
    pub cpu_percent: Option<f64>,
    pub private_bytes: Option<u64>,
    pub peak_private_bytes: Option<u64>,
    pub working_set: Option<u64>,
    pub peak_working_set: Option<u64>,
    pub private_working_set: Option<u64>,
    pub threads: Option<u32>,
    pub handles: Option<u32>,
    pub gdi_objects: u32,
    pub user_objects: u32,
    pub gpu_memory: Option<u64>,
    /// All file, pipe and device transfers, as in Task Manager's I/O columns.
    pub read_bytes_per_second: Option<f64>,
    pub write_bytes_per_second: Option<f64>,
    /// Share of the sampling thread of the [`crate::Monitor`] since the previous record.
    pub collector_cpu_percent: Option<f64>,
}

struct Last {
    at: Instant,
    clock: u64,
    cycles: u64,
    io: Option<IO_COUNTERS>,
    collector: Option<SamplingCost>,
}

pub struct SelfSampler {
    last: Option<Last>,
    cores: u32,
    /// Released before the library.
    adapters: Vec<IDXGIAdapter3>,
    _dxgi: Option<Library>,
}

impl Default for SelfSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl SelfSampler {
    pub fn new() -> Self {
        let (adapters, dxgi) = crate::gpu::adapters().map_or((Vec::new(), None), |(found, library)| {
            (found.iter().filter_map(|a| a.cast().ok()).collect(), Some(library))
        });
        Self { last: None, cores: core_count(), adapters, _dxgi: dxgi }
    }

    /// `collector` is [`crate::Monitor::sampling_cost`]. Rates cover the time since the previous call.
    pub fn sample(&mut self, collector: Option<SamplingCost>) -> SelfRecord {
        // SAFETY: a pseudo handle that is always valid.
        let process = unsafe { GetCurrentProcess() };
        let mut io = IO_COUNTERS::default();
        // SAFETY: a valid output.
        let io = unsafe { GetProcessIoCounters(process, &mut io) }.is_ok().then_some(io);
        let now = Last { at: Instant::now(), clock: clock(), cycles: process_cycles(), io, collector };

        let mut record = SelfRecord { time: Ticks::now(), threads: thread_count(process), ..Default::default() };
        read_memory(process, &mut record);
        let mut handles = 0;
        // SAFETY: a valid output; the other two calls take no pointers.
        unsafe {
            record.handles = GetProcessHandleCount(process, &mut handles).is_ok().then_some(handles);
            record.gdi_objects = GetGuiResources(process, GR_GDIOBJECTS);
            record.user_objects = GetGuiResources(process, GR_USEROBJECTS);
        }
        record.gpu_memory = self.gpu_memory();
        if let Some(last) = &self.last {
            let seconds = now.at.duration_since(last.at).as_secs_f64().max(0.001);
            let percent =
                |new: u64, old: u64, elapsed| round_to(cycles_percent(new.saturating_sub(old), elapsed, self.cores), 4);
            record.cpu_percent = Some(percent(now.cycles, last.cycles, now.clock.wrapping_sub(last.clock)));
            if let (Some(new), Some(old)) = (now.io, last.io) {
                let rate = |new: u64, old: u64| Some((new.saturating_sub(old) as f64 / seconds).round());
                record.read_bytes_per_second = rate(new.ReadTransferCount, old.ReadTransferCount);
                record.write_bytes_per_second = rate(new.WriteTransferCount, old.WriteTransferCount);
            }
            // A restarted monitor counts from zero again.
            if let (Some(new), Some(old)) = (now.collector, last.collector)
                && new.elapsed_cycles > old.elapsed_cycles
            {
                record.collector_cpu_percent =
                    Some(percent(new.cycles, old.cycles, new.elapsed_cycles - old.elapsed_cycles));
            }
        }
        self.last = Some(now);
        record
    }

    /// Memory of this process on all adapters, dedicated and shared.
    fn gpu_memory(&self) -> Option<u64> {
        let mut total = None;
        for adapter in &self.adapters {
            for segment in [DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL] {
                let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                // SAFETY: a valid adapter and output.
                if unsafe { adapter.QueryVideoMemoryInfo(0, segment, &mut info) }.is_ok() {
                    total = Some(total.unwrap_or(0) + info.CurrentUsage);
                }
            }
        }
        total
    }
}

fn read_memory(process: HANDLE, record: &mut SelfRecord) {
    let mut counters = PROCESS_MEMORY_COUNTERS_EX2::default();
    let sizes = [size_of::<PROCESS_MEMORY_COUNTERS_EX2>(), size_of::<PROCESS_MEMORY_COUNTERS_EX>()];
    // Windows before 22H2 only knows the shorter structure, which has the same beginning.
    // SAFETY: no size is larger than the structure.
    let read = sizes
        .into_iter()
        .find(|size| unsafe { GetProcessMemoryInfo(process, (&raw mut counters).cast(), *size as u32) }.is_ok());
    if let Some(size) = read {
        record.private_bytes = Some(counters.PrivateUsage as u64);
        record.peak_private_bytes = Some(counters.PeakPagefileUsage as u64);
        record.working_set = Some(counters.WorkingSetSize as u64);
        record.peak_working_set = Some(counters.PeakWorkingSetSize as u64);
        record.private_working_set = (size == sizes[0]).then_some(counters.PrivateWorkingSetSize as u64);
    }
}

windows::core::link!("ntdll.dll" "system" fn NtGetNextThread(process: *mut core::ffi::c_void, previous: *mut core::ffi::c_void, access: u32, attributes: u32, flags: u32, next: *mut *mut core::ffi::c_void) -> i32);

/// Walks only the threads of this process. A snapshot of the whole PC would cost far more.
fn thread_count(process: HANDLE) -> Option<u32> {
    let mut count = 0;
    let mut current: Option<OwnedHandle> = None;
    loop {
        let mut next = std::ptr::null_mut();
        // SAFETY: the previous handle is still open, and the new one is owned right away.
        let thread = unsafe {
            let previous = current.as_ref().map_or(std::ptr::null_mut(), |h| h.raw().0);
            let status = NtGetNextThread(process.0, previous, THREAD_QUERY_LIMITED_INFORMATION.0, 0, 0, &mut next);
            if status < 0 { None } else { OwnedHandle::new(HANDLE(next)) }
        };
        let Some(thread) = thread else { break };
        let mut code = 0;
        // SAFETY: the thread is open.
        // Threads that ended stay in the list while somebody holds a handle to them.
        if unsafe { GetExitCodeThread(thread.raw(), &mut code) }.is_ok() && code == STILL_ACTIVE.0 as u32 {
            count += 1;
        }
        current = Some(thread);
    }
    // This thread is always there, so 0 means the call does not work.
    (count > 0).then_some(count)
}

/// One line per record, with empty cells for missing values.
pub fn write_records_csv(path: &Path, records: &[SelfRecord]) -> std::io::Result<()> {
    let mut text = String::from(
        "TimestampUtc,CpuPercent,PrivateBytes,PeakPrivateBytes,WorkingSet,PeakWorkingSet,PrivateWorkingSet,Threads,\
         Handles,GdiObjects,UserObjects,GpuMemory,ReadBytesPerSec,WriteBytesPerSec,CollectorCpuPercent\r\n",
    );
    fn cell(value: Option<impl ToString>) -> String {
        value.map(|v| v.to_string()).unwrap_or_default()
    }
    for r in records {
        // Writing to a String cannot fail.
        let _ = write!(
            text,
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}\r\n",
            r.time.to_iso(),
            cell(r.cpu_percent),
            cell(r.private_bytes),
            cell(r.peak_private_bytes),
            cell(r.working_set),
            cell(r.peak_working_set),
            cell(r.private_working_set),
            cell(r.threads),
            cell(r.handles),
            r.gdi_objects,
            r.user_objects,
            cell(r.gpu_memory),
            cell(r.read_bytes_per_second),
            cell(r.write_bytes_per_second),
            cell(r.collector_cpu_percent),
        );
    }
    std::fs::write(path, text)
}

pub fn write_records_json(path: &Path, records: &[SelfRecord]) -> std::io::Result<()> {
    std::fs::write(path, serde_json::to_vec_pretty(records)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_this_process_and_exports() {
        let mut sampler = SelfSampler::new();
        let first = sampler.sample(None);
        assert_eq!((first.cpu_percent, first.read_bytes_per_second), (None, None));
        let (stop, wait) = std::sync::mpsc::channel::<()>();
        let extra: Vec<_> = {
            let wait = std::sync::Arc::new(parking_lot::Mutex::new(wait));
            (0..5).map(|_| wait.clone()).map(|w| std::thread::spawn(move || w.lock().recv().is_err())).collect()
        };
        let started = Instant::now();
        while started.elapsed().as_millis() < 100 {
            std::hint::black_box(clock());
        }
        let second = sampler.sample(None);
        // Other tests start and end threads at the same time, but these five are there.
        assert!(second.threads.unwrap() >= 6);
        assert!(second.cpu_percent.unwrap() > 0.0);
        assert!(second.private_bytes.unwrap() > 100_000 && second.handles.unwrap() > 0);
        drop(stop);
        extra.into_iter().for_each(|t| assert!(t.join().unwrap()));

        let dir = std::env::temp_dir().join(format!("minimalad-self-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        write_records_csv(&dir.join("a.csv"), &[first, second]).unwrap();
        write_records_json(&dir.join("a.json"), &[first, second]).unwrap();
        let csv = std::fs::read_to_string(dir.join("a.csv")).unwrap();
        let columns: Vec<_> = csv.lines().map(|l| l.split(',').count()).collect();
        assert_eq!(columns, [15, 15, 15]);
        let json: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("a.json")).unwrap()).unwrap();
        assert_eq!(json[1]["private_bytes"], second.private_bytes.unwrap());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
