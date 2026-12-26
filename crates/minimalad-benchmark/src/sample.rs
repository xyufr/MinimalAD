//! One look at a group of processes.

use minimalad_win32::OwnedHandle;
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{FILETIME, HANDLE};
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX, PROCESS_MEMORY_COUNTERS_EX2,
};
use windows::Win32::System::Threading::*;

/// Sums over all processes. `None` when Windows does not tell.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub seconds: f64,
    pub processes: u32,
    pub private_bytes: u64,
    pub working_set_bytes: u64,
    /// The part of the working set that is not shared, which is what Task Manager shows.
    pub private_working_set_bytes: Option<u64>,
    pub threads: Option<u32>,
    pub handles: u32,
    pub gdi_objects: u32,
    pub user_objects: u32,
    /// Share of the whole CPU since the previous sample.
    pub cpu_percent: Option<f64>,
    pub gpu_percent: Option<f64>,
    pub gpu_dedicated_bytes: Option<f64>,
    pub gpu_shared_bytes: Option<f64>,
}

/// The highest values since the processes started, as Windows recorded them.
#[derive(Clone, Copy, Debug, Default)]
pub struct Peaks {
    pub private_bytes: u64,
    pub working_set_bytes: u64,
}

pub fn open(id: u32) -> Option<OwnedHandle> {
    // SAFETY: the handle is owned right away.
    unsafe { OwnedHandle::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id).ok()?) }
}

struct Memory {
    private: u64,
    working_set: u64,
    private_working_set: Option<u64>,
    peaks: Peaks,
}

fn memory(process: HANDLE) -> Option<Memory> {
    let mut info = PROCESS_MEMORY_COUNTERS_EX2::default();
    let full = size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32;
    let basic = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    let target = (&raw mut info).cast::<PROCESS_MEMORY_COUNTERS>();
    // Before Windows 11 22H2 only the shorter structure is known. It is the start of the longer one.
    // SAFETY: both sizes fit in `info`.
    let complete = unsafe { GetProcessMemoryInfo(process, target, full) }.is_ok();
    // SAFETY: as above.
    if !complete && unsafe { GetProcessMemoryInfo(process, target, basic) }.is_err() {
        return None;
    }
    Some(Memory {
        private: info.PrivateUsage as u64,
        working_set: info.WorkingSetSize as u64,
        private_working_set: complete.then_some(info.PrivateWorkingSetSize as u64),
        peaks: Peaks {
            private_bytes: info.PeakPagefileUsage as u64,
            working_set_bytes: info.PeakWorkingSetSize as u64,
        },
    })
}

fn threads(ids: &[u32]) -> Option<u32> {
    // SAFETY: the snapshot is owned right away, and dwSize tells the size of the entry.
    unsafe {
        let snapshot = OwnedHandle::new(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?)?;
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let (mut count, mut more) = (0, Process32FirstW(snapshot.raw(), &mut entry).is_ok());
        while more {
            if ids.contains(&entry.th32ProcessID) {
                count += entry.cntThreads;
            }
            more = Process32NextW(snapshot.raw(), &mut entry).is_ok();
        }
        Some(count)
    }
}

/// `None` when none of the processes can be read any more.
pub fn take(ids: &[u32]) -> Option<(Sample, Peaks)> {
    let (mut sample, mut peaks) =
        (Sample { private_working_set_bytes: Some(0), ..Default::default() }, Peaks::default());
    for process in ids.iter().filter_map(|id| open(*id)) {
        let Some(memory) = memory(process.raw()) else { continue };
        sample.processes += 1;
        sample.private_bytes += memory.private;
        sample.working_set_bytes += memory.working_set;
        sample.private_working_set_bytes =
            sample.private_working_set_bytes.zip(memory.private_working_set).map(|(a, b)| a + b);
        peaks.private_bytes += memory.peaks.private_bytes;
        peaks.working_set_bytes += memory.peaks.working_set_bytes;
        let mut handles = 0;
        // SAFETY: the handle is owned and allows queries.
        unsafe {
            if GetProcessHandleCount(process.raw(), &mut handles).is_ok() {
                sample.handles += handles;
            }
            sample.gdi_objects += GetGuiResources(process.raw(), GR_GDIOBJECTS);
            sample.user_objects += GetGuiResources(process.raw(), GR_USEROBJECTS);
        }
    }
    sample.threads = threads(ids);
    (sample.processes > 0).then_some((sample, peaks))
}

/// CPU time of one process in milliseconds.
pub fn cpu_ms(process: HANDLE) -> Option<f64> {
    let [mut created, mut ended, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: the handle allows queries and all outputs are valid.
    unsafe { GetProcessTimes(process, &mut created, &mut ended, &mut kernel, &mut user) }.ok()?;
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)) as f64;
    Some((ticks(kernel) + ticks(user)) / 10_000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_this_process() {
        let id = std::process::id();
        let (sample, peaks) = take(&[id]).unwrap();
        let own = minimalad_win32::process::own_memory();
        assert!(sample.private_bytes.abs_diff(own.private_bytes) < 20_000_000);
        assert!(sample.threads.unwrap() >= 1 && sample.handles > 10);
        assert!(peaks.private_bytes >= sample.private_bytes);
        assert!(sample.private_working_set_bytes.is_none_or(|p| p > 0 && p <= sample.working_set_bytes));
        assert!(cpu_ms(open(id).unwrap().raw()).is_some());
        assert!(take(&[]).is_none());
    }
}
