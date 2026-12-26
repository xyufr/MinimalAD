use crate::{from_wide, to_wide};
use minimalad_core::config::UserPreferences;
use minimalad_core::theme::AppTheme;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, KEY_WRITE, REG_BINARY,
    REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW,
    RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_core::PCWSTR;

pub const USER_SETTINGS_SUBKEY: &str = r"Software\MinimalAD";
pub const RUN_SUBKEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
pub const UNINSTALL_SUBKEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\MinimalAD";
const PERSONALIZE_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";

/// RAII handle wrapper for Win32 `HKEY`.
pub struct RegHandle(HKEY);

impl Drop for RegHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Handle was opened/created via RegOpenKeyExW/RegCreateKeyExW.
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

pub fn read_dword(root: HKEY, subkey: &str, value_name: &str) -> Option<u32> {
    let sub_w = to_wide(subkey);
    let val_w = to_wide(value_name);
    let mut hkey = HKEY::default();
    // SAFETY: Valid NUL-terminated UTF-16 buffers.
    let status =
        unsafe { RegOpenKeyExW(root, PCWSTR(sub_w.as_ptr()), Some(0), KEY_READ, &mut hkey) };
    if status != ERROR_SUCCESS {
        return None;
    }
    let _guard = RegHandle(hkey);
    let mut data = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let mut kind = REG_VALUE_TYPE::default();
    let status = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut kind),
            Some(&mut data as *mut u32 as *mut u8),
            Some(&mut size),
        )
    };
    if status == ERROR_SUCCESS && kind == REG_DWORD {
        Some(data)
    } else {
        None
    }
}

pub fn read_string(root: HKEY, subkey: &str, value_name: &str) -> Option<String> {
    let sub_w = to_wide(subkey);
    let val_w = to_wide(value_name);
    let mut hkey = HKEY::default();
    // SAFETY: Valid NUL-terminated UTF-16 buffers.
    let status =
        unsafe { RegOpenKeyExW(root, PCWSTR(sub_w.as_ptr()), Some(0), KEY_READ, &mut hkey) };
    if status != ERROR_SUCCESS {
        return None;
    }
    let _guard = RegHandle(hkey);
    let mut byte_len = 0u32;
    let mut kind = REG_VALUE_TYPE::default();
    let status = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut kind),
            None,
            Some(&mut byte_len),
        )
    };
    if status != ERROR_SUCCESS || byte_len == 0 {
        return None;
    }
    let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
    let status = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut kind),
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut byte_len),
        )
    };
    if status == ERROR_SUCCESS {
        Some(from_wide(&buf))
    } else {
        None
    }
}

pub fn read_binary(root: HKEY, subkey: &str, value_name: &str) -> Option<Vec<u8>> {
    let sub_w = to_wide(subkey);
    let val_w = to_wide(value_name);
    let mut hkey = HKEY::default();
    // SAFETY: Valid NUL-terminated UTF-16 buffers.
    let status =
        unsafe { RegOpenKeyExW(root, PCWSTR(sub_w.as_ptr()), Some(0), KEY_READ, &mut hkey) };
    if status != ERROR_SUCCESS {
        return None;
    }
    let _guard = RegHandle(hkey);
    let mut byte_len = 0u32;
    let mut kind = REG_VALUE_TYPE::default();
    let status = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut kind),
            None,
            Some(&mut byte_len),
        )
    };
    if status != ERROR_SUCCESS || kind != REG_BINARY {
        return None;
    }
    let mut buf = vec![0u8; byte_len as usize];
    let status = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut kind),
            Some(buf.as_mut_ptr()),
            Some(&mut byte_len),
        )
    };
    if status == ERROR_SUCCESS {
        buf.truncate(byte_len as usize);
        Some(buf)
    } else {
        None
    }
}

pub fn write_string(root: HKEY, subkey: &str, value_name: &str, value: &str) -> Result<(), u32> {
    let sub_w = to_wide(subkey);
    let val_w = to_wide(value_name);
    let data_w = to_wide(value);
    let mut hkey = HKEY::default();
    // SAFETY: Valid UTF-16 strings and byte slice derived from data_w.
    let status = unsafe {
        RegCreateKeyExW(
            root,
            PCWSTR(sub_w.as_ptr()),
            Some(0),
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(status.0);
    }
    let _guard = RegHandle(hkey);
    let bytes =
        unsafe { std::slice::from_raw_parts(data_w.as_ptr() as *const u8, data_w.len() * 2) };
    let status =
        unsafe { RegSetValueExW(hkey, PCWSTR(val_w.as_ptr()), Some(0), REG_SZ, Some(bytes)) };
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(status.0)
    }
}

pub fn write_dword(root: HKEY, subkey: &str, value_name: &str, value: u32) -> Result<(), u32> {
    let sub_w = to_wide(subkey);
    let val_w = to_wide(value_name);
    let mut hkey = HKEY::default();
    // SAFETY: Valid UTF-16 strings and 4-byte DWORD buffer.
    let status = unsafe {
        RegCreateKeyExW(
            root,
            PCWSTR(sub_w.as_ptr()),
            Some(0),
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(status.0);
    }
    let _guard = RegHandle(hkey);
    let bytes = value.to_le_bytes();
    let status = unsafe {
        RegSetValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            Some(0),
            REG_DWORD,
            Some(&bytes),
        )
    };
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(status.0)
    }
}

pub fn write_binary(root: HKEY, subkey: &str, value_name: &str, data: &[u8]) -> Result<(), u32> {
    let sub_w = to_wide(subkey);
    let val_w = to_wide(value_name);
    let mut hkey = HKEY::default();
    // SAFETY: Valid UTF-16 strings and data slice.
    let status = unsafe {
        RegCreateKeyExW(
            root,
            PCWSTR(sub_w.as_ptr()),
            Some(0),
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(status.0);
    }
    let _guard = RegHandle(hkey);
    let status = unsafe {
        RegSetValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            Some(0),
            REG_BINARY,
            Some(data),
        )
    };
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(status.0)
    }
}

pub fn delete_value(root: HKEY, subkey: &str, value_name: &str) -> bool {
    let sub_w = to_wide(subkey);
    let val_w = to_wide(value_name);
    let mut hkey = HKEY::default();
    // SAFETY: Valid UTF-16 buffers.
    let status = unsafe {
        RegOpenKeyExW(
            root,
            PCWSTR(sub_w.as_ptr()),
            Some(0),
            KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if status != ERROR_SUCCESS {
        return false;
    }
    let _guard = RegHandle(hkey);
    unsafe { RegDeleteValueW(hkey, PCWSTR(val_w.as_ptr())) == ERROR_SUCCESS }
}

pub fn delete_tree(root: HKEY, subkey: &str) -> bool {
    let sub_w = to_wide(subkey);
    // SAFETY: Valid UTF-16 string.
    unsafe { RegDeleteTreeW(root, PCWSTR(sub_w.as_ptr())) == ERROR_SUCCESS }
}

/// Returns `true` when Windows taskbar uses light theme (`SystemUsesLightTheme != 0`).
pub fn system_uses_light_theme() -> bool {
    read_dword(
        HKEY_CURRENT_USER,
        PERSONALIZE_SUBKEY,
        "SystemUsesLightTheme",
    )
    .map(|v| v != 0)
    .unwrap_or(false)
}

/// Returns `true` when Windows apps use light theme (`AppsUseLightTheme != 0`).
pub fn apps_use_light_theme() -> bool {
    read_dword(HKEY_CURRENT_USER, PERSONALIZE_SUBKEY, "AppsUseLightTheme")
        .map(|v| v != 0)
        .unwrap_or(true)
}

/// Reads legacy C# `HKCU\Software\MinimalAD` preferences and overlays them onto `prefs`.
pub fn load_csharp_hkcu_preferences(prefs: &mut UserPreferences) {
    if let Some(t) = read_string(HKEY_CURRENT_USER, USER_SETTINGS_SUBKEY, "Theme") {
        prefs.theme = AppTheme::parse(&t);
    }
    if let Some(v) = read_dword(HKEY_CURRENT_USER, USER_SETTINGS_SUBKEY, "AutoUpdateCheck") {
        prefs.auto_update_check = v != 0;
    }
    if let Some(v) = read_dword(
        HKEY_CURRENT_USER,
        USER_SETTINGS_SUBKEY,
        "ScreenshotSelectWindow",
    ) {
        prefs.screenshot_select_window = v != 0;
    }
    if let Some(v) = read_string(HKEY_CURRENT_USER, USER_SETTINGS_SUBKEY, "ScreenshotFolder")
        && !v.trim().is_empty()
    {
        prefs.screenshot_folder = Some(v);
    }
    if let Some(v) = read_string(HKEY_CURRENT_USER, USER_SETTINGS_SUBKEY, "RecordingFolder")
        && !v.trim().is_empty()
    {
        prefs.recording_folder = Some(v);
    }
    if let Some(v) = read_string(
        HKEY_CURRENT_USER,
        USER_SETTINGS_SUBKEY,
        "RecordingMouseEffect",
    ) && !v.trim().is_empty()
    {
        prefs.recording_mouse_effect = v;
    }
    if let Some(v) = read_string(HKEY_CURRENT_USER, USER_SETTINGS_SUBKEY, "OcrLanguage")
        && !v.trim().is_empty()
    {
        prefs.ocr_language = Some(v);
    }
}

pub fn save_theme_to_hkcu(theme: AppTheme) {
    let _ = write_string(
        HKEY_CURRENT_USER,
        USER_SETTINGS_SUBKEY,
        "Theme",
        theme.as_str(),
    );
}

pub fn set_autostart_hkcu(exe_path: &str, enabled: bool) -> Result<(), u32> {
    if enabled {
        let cmd = format!("\"{exe_path}\" --minimized --no-auto-install");
        write_string(HKEY_CURRENT_USER, RUN_SUBKEY, "MinimalADMonitor", &cmd)
    } else {
        delete_value(HKEY_CURRENT_USER, RUN_SUBKEY, "MinimalADMonitor");
        Ok(())
    }
}

pub fn set_autostart_hklm(exe_path: &str, enabled: bool) -> Result<(), u32> {
    if enabled {
        let cmd = format!("\"{exe_path}\" --minimized");
        write_string(HKEY_LOCAL_MACHINE, RUN_SUBKEY, "MinimalADTray", &cmd)
    } else {
        delete_value(HKEY_LOCAL_MACHINE, RUN_SUBKEY, "MinimalADTray");
        Ok(())
    }
}

pub fn write_arp_uninstall_entry(
    install_dir: &str,
    exe_path: &str,
    version: &str,
    estimated_kb: u32,
) -> Result<(), u32> {
    write_string(
        HKEY_LOCAL_MACHINE,
        UNINSTALL_SUBKEY,
        "DisplayName",
        "MinimalAD Rust Native",
    )?;
    write_string(
        HKEY_LOCAL_MACHINE,
        UNINSTALL_SUBKEY,
        "DisplayVersion",
        version,
    )?;
    write_string(
        HKEY_LOCAL_MACHINE,
        UNINSTALL_SUBKEY,
        "Publisher",
        "MinimalAD Project",
    )?;
    write_string(
        HKEY_LOCAL_MACHINE,
        UNINSTALL_SUBKEY,
        "InstallLocation",
        install_dir,
    )?;
    write_string(
        HKEY_LOCAL_MACHINE,
        UNINSTALL_SUBKEY,
        "DisplayIcon",
        exe_path,
    )?;
    let uninstall_cmd = format!("\"{exe_path}\" --uninstall --install-dir \"{install_dir}\"");
    write_string(
        HKEY_LOCAL_MACHINE,
        UNINSTALL_SUBKEY,
        "UninstallString",
        &uninstall_cmd,
    )?;
    write_dword(
        HKEY_LOCAL_MACHINE,
        UNINSTALL_SUBKEY,
        "EstimatedSize",
        estimated_kb,
    )?;
    write_dword(HKEY_LOCAL_MACHINE, UNINSTALL_SUBKEY, "NoModify", 1)?;
    write_dword(HKEY_LOCAL_MACHINE, UNINSTALL_SUBKEY, "NoRepair", 1)?;
    Ok(())
}

pub fn remove_arp_uninstall_entry() {
    let _ = delete_tree(HKEY_LOCAL_MACHINE, UNINSTALL_SUBKEY);
}
