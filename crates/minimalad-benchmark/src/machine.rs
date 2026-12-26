//! `machine`: what the measurement ran on. Contains no names of the PC or its user.

use minimalad_win32::from_wide;
use minimalad_win32::registry::{Hive, Key};
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{HLOCAL, LPARAM, LocalFree, RECT};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1};
use windows::Win32::Graphics::Gdi::{
    DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW, HDC, HMONITOR,
    MONITORINFO, MONITORINFOEXW,
};
use windows::Win32::System::Power::{
    GetSystemPowerStatus, PowerGetActiveScheme, PowerReadFriendlyName, SYSTEM_POWER_STATUS,
};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI, SetProcessDpiAwarenessContext,
};
use windows::core::{BOOL, PCWSTR};

use crate::Failure;
use crate::options::Options;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Machine {
    pub windows: Option<String>,
    pub cpu: Option<String>,
    pub logical_cores: usize,
    pub memory_bytes: Option<u64>,
    pub gpus: Vec<Gpu>,
    pub screens: Vec<Screen>,
    pub power_plan: Option<String>,
    pub on_battery: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Gpu {
    pub name: String,
    pub dedicated_memory_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Screen {
    pub width: i32,
    pub height: i32,
    /// 96 is 100 %.
    pub dpi: u32,
    pub hertz: Option<u32>,
    pub primary: bool,
}

pub fn run(options: &Options) -> Result<(), Failure> {
    let machine = Machine::read();
    println!("{}", serde_json::to_string_pretty(&machine)?);
    options.json.as_ref().map_or(Ok(()), |path| crate::report::write_json(path, &machine))
}

impl Machine {
    pub fn read() -> Self {
        let mut memory = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        // SAFETY: dwLength tells the size of the structure.
        let memory_bytes = unsafe { GlobalMemoryStatusEx(&mut memory) }.ok().map(|()| memory.ullTotalPhys);
        let mut power = SYSTEM_POWER_STATUS::default();
        // SAFETY: the output is valid.
        let line = unsafe { GetSystemPowerStatus(&mut power) }.ok().map(|()| power.ACLineStatus);
        Self {
            windows: windows_version(),
            cpu: Key::open(Hive::LocalMachine, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0")
                .and_then(|k| k.text("ProcessorNameString"))
                .map(|name| name.trim().to_owned()),
            logical_cores: std::thread::available_parallelism().map_or(1, |n| n.get()),
            memory_bytes,
            gpus: gpus(),
            screens: screens(),
            power_plan: power_plan(),
            on_battery: line.filter(|l| *l <= 1).map(|l| l == 0),
        }
    }
}

fn windows_version() -> Option<String> {
    let key = Key::open(Hive::LocalMachine, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")?;
    let build = key.text("CurrentBuildNumber")?;
    let mut name = key.text("ProductName")?;
    // Windows 11 still calls itself Windows 10 there.
    if build.parse::<u32>().is_ok_and(|b| b >= 22_000) {
        name = name.replace("Windows 10", "Windows 11");
    }
    let version = key.text("DisplayVersion").unwrap_or_default();
    let revision = key.dword("UBR").unwrap_or_default();
    Some(format!("{name} {version} (10.0.{build}.{revision})"))
}

fn gpus() -> Vec<Gpu> {
    let mut found = Vec::new();
    // SAFETY: plain COM calls on objects that are released on drop.
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return found };
        for index in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(index) else { break };
            let Ok(info) = adapter.GetDesc1() else { continue };
            if info.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0 {
                let name = from_wide(&info.Description).trim().to_owned();
                found.push(Gpu { name, dedicated_memory_bytes: info.DedicatedVideoMemory as u64 });
            }
        }
    }
    found
}

/// Without DPI awareness Windows would report scaled sizes.
pub fn use_physical_pixels() {
    // SAFETY: plain call. It fails when the awareness was set before, which is fine.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

fn screens() -> Vec<Screen> {
    unsafe extern "system" fn visit(monitor: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
        // SAFETY: `list` is the vector below, which outlives the enumeration; the structures carry their sizes.
        unsafe {
            let list = &mut *(list.0 as *mut Vec<Screen>);
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(monitor, (&raw mut info).cast::<MONITORINFO>()).as_bool() {
                let (mut dpi, mut same) = (96, 96);
                let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut same);
                let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
                let device = PCWSTR(info.szDevice.as_ptr());
                let known = EnumDisplaySettingsW(device, ENUM_CURRENT_SETTINGS, &mut mode).as_bool();
                let area = info.monitorInfo.rcMonitor;
                list.push(Screen {
                    width: area.right - area.left,
                    height: area.bottom - area.top,
                    dpi,
                    // 0 and 1 mean the default of the hardware.
                    hertz: (known && mode.dmDisplayFrequency > 1).then_some(mode.dmDisplayFrequency),
                    primary: info.monitorInfo.dwFlags & 1 != 0,
                });
            }
        }
        true.into()
    }
    let mut list: Vec<Screen> = Vec::new();
    use_physical_pixels();
    // SAFETY: the callback only runs during the call.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(visit), LPARAM(&raw mut list as isize));
    }
    list
}

fn power_plan() -> Option<String> {
    let mut plan = std::ptr::null_mut();
    // SAFETY: the plan is freed with LocalFree as documented; `size` is the size of the buffer in bytes.
    unsafe {
        if PowerGetActiveScheme(None, &mut plan).0 != 0 {
            return None;
        }
        let mut name = [0u16; 256];
        let mut size = size_of_val(&name) as u32;
        let code = PowerReadFriendlyName(None, Some(plan), None, None, Some(name.as_mut_ptr().cast()), &mut size);
        LocalFree(Some(HLOCAL(plan.cast())));
        (code.0 == 0).then(|| from_wide(&name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_this_pc() {
        let machine = Machine::read();
        assert!(machine.windows.as_ref().unwrap().contains("(10.0."), "{machine:?}");
        assert!(machine.cpu.is_some() && machine.logical_cores > 0);
        assert!(machine.memory_bytes.unwrap() > 1 << 30);
        let json = serde_json::to_string(&machine).unwrap();
        assert_eq!(serde_json::from_str::<Machine>(&json).unwrap(), machine);
        if let Ok(user) = std::env::var("USERNAME") {
            assert!(!json.split('"').any(|part| part == user));
        }
    }
}
