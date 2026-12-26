//! Libraries loaded on demand, and the CPU cycle clock.

use minimalad_win32::wide;
use windows::Win32::Foundation::{FreeLibrary, HANDLE, HMODULE};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_FLAGS, LOAD_LIBRARY_SEARCH_SYSTEM32, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW,
};
use windows::Win32::System::Memory::{HeapOptimizeResources, HeapSetInformation};
use windows::Win32::System::SystemServices::{
    HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION, HEAP_OPTIMIZE_RESOURCES_INFORMATION,
};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::System::WindowsProgramming::{QueryProcessCycleTime, QueryThreadCycleTime};
use windows::core::{PCSTR, PCWSTR};

/// Unloads the library on drop. Declare it after everything that came from it, because fields drop in order.
pub struct Library(HMODULE);

impl Library {
    /// From the Windows folder only, so that a file next to the program can never be loaded instead.
    pub fn system(name: &str) -> Option<Self> {
        Self::load(name, LOAD_LIBRARY_SEARCH_SYSTEM32)
    }

    /// From an absolute path.
    pub fn at(path: &std::path::Path) -> Option<Self> {
        Self::load(path.to_str().filter(|_| path.is_absolute())?, LOAD_WITH_ALTERED_SEARCH_PATH)
    }

    fn load(name: &str, flags: LOAD_LIBRARY_FLAGS) -> Option<Self> {
        let name = wide(name);
        // SAFETY: `name` is null-terminated; the module is owned by the returned value.
        unsafe { LoadLibraryExW(PCWSTR(name.as_ptr()), None, flags) }.ok().map(Self)
    }

    /// # Safety
    /// `F` must be a function pointer type with the signature of the export, and not be called after the drop.
    pub unsafe fn function<F: Copy>(&self, name: &std::ffi::CStr) -> Option<F> {
        const { assert!(size_of::<F>() == size_of::<usize>()) };
        // SAFETY: the name is null-terminated; the caller vouches for the type.
        unsafe {
            let address = GetProcAddress(self.0, PCSTR(name.as_ptr().cast()))?;
            Some(std::mem::transmute_copy(&address))
        }
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: loaded by this value and freed once.
        let _ = unsafe { FreeLibrary(self.0) };
    }
}

/// Gives cached heap memory back to Windows after something large was unloaded.
pub fn trim_heap() {
    let information =
        HEAP_OPTIMIZE_RESOURCES_INFORMATION { Version: HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION, Flags: 0 };
    let size = size_of_val(&information);
    // SAFETY: no heap handle means all heaps; the structure is only read during the call.
    let _ = unsafe { HeapSetInformation(None, HeapOptimizeResources, Some((&raw const information).cast()), size) };
}

/// The clock that Windows counts process and thread cycles with. Every x64 CPU that runs Windows 11 has a constant rate.
pub fn clock() -> u64 {
    // SAFETY: the instruction exists on every x64 CPU.
    #[allow(unused_unsafe)]
    unsafe {
        std::arch::x86_64::_rdtsc()
    }
}

/// Cycles this process has used. Exact, while CPU times only advance in steps of 15.6 ms.
pub fn process_cycles() -> u64 {
    let mut cycles = 0;
    // SAFETY: the pseudo handle is always valid.
    let _ = unsafe { QueryProcessCycleTime(GetCurrentProcess(), &mut cycles) };
    cycles
}

pub fn thread_cycles(thread: HANDLE) -> u64 {
    let mut cycles = 0;
    // SAFETY: a bad handle only makes the call fail.
    let _ = unsafe { QueryThreadCycleTime(thread, &mut cycles) };
    cycles
}

/// Share of all CPU cores in percent.
pub fn cycles_percent(cycles: u64, elapsed: u64, cores: u32) -> f64 {
    if elapsed == 0 {
        return 0.0;
    }
    (cycles as f64 * 100.0 / (elapsed as f64 * f64::from(cores.max(1)))).clamp(0.0, 100.0)
}

pub fn core_count() -> u32 {
    const ALL_PROCESSOR_GROUPS: u16 = 0xFFFF;
    // SAFETY: no pointers involved.
    unsafe { windows::Win32::System::Threading::GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) }.max(1)
}

pub const SYSTEM_PROCESS_INFORMATION: i32 = 5;
pub const SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION: i32 = 8;
pub const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;

windows::core::link!("ntdll.dll" "system" fn NtQuerySystemInformation(class: i32, buffer: *mut core::ffi::c_void, length: u32, needed: *mut u32) -> i32);
