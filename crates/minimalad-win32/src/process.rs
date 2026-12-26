use crate::to_wide;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, FILETIME, GetLastError, HANDLE,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX, PROCESS_MEMORY_COUNTERS_EX2,
};
use windows::Win32::System::Threading::{
    CreateMutexW, GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetCurrentProcessId,
    GetGuiResources, GetProcessHandleCount, GetProcessIoCounters, GetProcessTimes, IO_COUNTERS,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows_core::PCWSTR;

/// Real-time OS metrics for the current MinimalAD process (used by Developer Performance Overlay & Benchmarks).
#[derive(Debug, Clone, Copy, Default)]
pub struct SelfProcessSnapshot {
    pub pid: u32,
    pub private_bytes: u64,
    pub working_set_bytes: u64,
    pub private_working_set_bytes: u64,
    pub peak_working_set_bytes: u64,
    pub handle_count: u32,
    pub thread_count: u32,
    pub gdi_objects: u32,
    pub user_objects: u32,
    pub cpu_time_100ns: u64,
    pub io_read_bytes: u64,
    pub io_write_bytes: u64,
}

#[inline]
fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

/// Captures exact OS memory, handle, GDI/USER, thread, CPU time, and I/O metrics for the current process.
pub fn sample_self_process() -> SelfProcessSnapshot {
    let mut snap = SelfProcessSnapshot::default();
    // SAFETY: All Win32 process info structs have exact `cb` sizes initialized.
    unsafe {
        let proc = GetCurrentProcess();
        let pid = GetCurrentProcessId();
        snap.pid = pid;

        // Try PROCESS_MEMORY_COUNTERS_EX2 first (Windows 10/11 — includes PrivateWorkingSetSize)
        let mut pmc2 = PROCESS_MEMORY_COUNTERS_EX2 {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32,
            ..Default::default()
        };
        if GetProcessMemoryInfo(proc, &mut pmc2 as *mut _ as *mut _, pmc2.cb).is_ok() {
            snap.private_bytes = pmc2.PrivateUsage as u64;
            snap.working_set_bytes = pmc2.WorkingSetSize as u64;
            snap.private_working_set_bytes = pmc2.PrivateWorkingSetSize as u64;
            snap.peak_working_set_bytes = pmc2.PeakWorkingSetSize as u64;
        } else {
            let mut pmc = PROCESS_MEMORY_COUNTERS_EX {
                cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
                ..Default::default()
            };
            if GetProcessMemoryInfo(proc, &mut pmc as *mut _ as *mut _, pmc.cb).is_ok() {
                snap.private_bytes = pmc.PrivateUsage as u64;
                snap.working_set_bytes = pmc.WorkingSetSize as u64;
                snap.private_working_set_bytes = pmc.PrivateUsage as u64;
                snap.peak_working_set_bytes = pmc.PeakWorkingSetSize as u64;
            }
        }

        let mut handles = 0u32;
        if GetProcessHandleCount(proc, &mut handles).is_ok() {
            snap.handle_count = handles;
        }

        snap.gdi_objects = GetGuiResources(proc, GR_GDIOBJECTS);
        snap.user_objects = GetGuiResources(proc, GR_USEROBJECTS);

        let (mut create, mut exit, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        if GetProcessTimes(proc, &mut create, &mut exit, &mut kernel, &mut user).is_ok() {
            snap.cpu_time_100ns = filetime_to_u64(kernel) + filetime_to_u64(user);
        }

        let mut io = IO_COUNTERS::default();
        if GetProcessIoCounters(proc, &mut io).is_ok() {
            snap.io_read_bytes = io.ReadTransferCount;
            snap.io_write_bytes = io.WriteTransferCount;
        }

        snap.thread_count = count_process_threads(pid);
    }
    snap
}

fn count_process_threads(pid: u32) -> u32 {
    // SAFETY: Snapshot handle is always closed via CloseHandle.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) else {
            return 0;
        };
        let mut entry = THREADENTRY32 {
            dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        let mut count = 0u32;
        if Thread32First(snapshot, &mut entry).is_ok() {
            loop {
                if entry.th32OwnerProcessID == pid {
                    count += 1;
                }
                if Thread32Next(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
        count
    }
}

/// Named Win32 Mutex guard to enforce single-instance UI or prevent concurrent updates.
pub struct SingleInstanceGuard {
    handle: HANDLE,
    pub already_exists: bool,
}

impl SingleInstanceGuard {
    pub fn acquire(name: &str) -> Option<Self> {
        let wide = to_wide(name);
        // SAFETY: CreateMutexW returns a valid handle or error.
        unsafe {
            let handle = CreateMutexW(None, false, PCWSTR(wide.as_ptr())).ok()?;
            let already_exists = GetLastError() == ERROR_ALREADY_EXISTS;
            Some(Self {
                handle,
                already_exists,
            })
        }
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            // SAFETY: Handle created by CreateMutexW.
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

/// Launches an executable elevated via UAC (`runas`). Returns `Ok(())` if launched,
/// `Err(code)` (e.g., 1223 for UAC cancelled) otherwise.
pub fn shell_execute_elevated(exe: &str, args: &str) -> Result<(), u32> {
    let verb = to_wide("runas");
    let file = to_wide(exe);
    let params = to_wide(args);
    // SAFETY: Standard ShellExecuteW call with NUL-terminated UTF-16 strings.
    let res = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR(params.as_ptr()),
            None,
            SW_SHOWNORMAL,
        )
    };
    if res.0 as isize > 32 {
        Ok(())
    } else {
        Err(unsafe { GetLastError().0 })
    }
}

/// Opens Windows Explorer selecting a file or folder.
pub fn open_in_explorer_select(path: &str) {
    let _ = std::process::Command::new("explorer.exe")
        .arg(format!("/select,\"{path}\""))
        .spawn();
}

/// Opens a URI or shell protocol (e.g., `windowsdefender://threatsettings/`).
pub fn open_shell_uri(uri: &str) {
    let verb = to_wide("open");
    let target = to_wide(uri);
    // SAFETY: NUL-terminated UTF-16 strings.
    unsafe {
        let _ = ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}
