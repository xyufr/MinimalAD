//! Startup Programs Inventory, Authenticode Verification, and Native Windows Switcher.
//! Covers HKCU/HKLM Run & RunOnce (64-bit & WOW6432Node), Startup Folders, and Scheduled Tasks.
//! Uses Windows' native `StartupApproved` 12-byte switch and Task Scheduler Enable/Disable
//! — never deletes startup entries and protects Windows system tasks & RunOnce entries.

use minimalad_win32::registry::{read_binary, write_binary};
use minimalad_win32::{from_wide, to_wide};
use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{CloseHandle, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HWND};
use windows::Win32::Security::Cryptography::Catalog::{
    CATALOG_INFO, CryptCATAdminAcquireContext2, CryptCATAdminCalcHashFromFileHandle2,
    CryptCATAdminEnumCatalogFromHash, CryptCATAdminReleaseCatalogContext,
    CryptCATAdminReleaseContext, CryptCATCatalogInfoFromContext,
};
use windows::Win32::Security::WinTrust::{
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_CATALOG_INFO, WINTRUST_DATA, WINTRUST_DATA_0,
    WINTRUST_FILE_INFO, WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_CATALOG, WTD_CHOICE_FILE,
    WTD_REVOCATION_CHECK_NONE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY,
    WTD_UI_NONE, WinVerifyTrust,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_GENERIC_READ, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE,
    RegCloseKey, RegEnumValueW, RegOpenKeyExW,
};
use windows_core::PCWSTR;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StartupSource {
    RunCurrentUser,
    RunAllUsers,
    RunOnceCurrentUser,
    RunOnceAllUsers,
    FolderCurrentUser,
    FolderAllUsers,
    TaskAtLogon,
    TaskAtBoot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StartupState {
    Enabled,
    Disabled,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SignatureStatus {
    Valid,
    NotSigned,
    Invalid,
    NotChecked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SwitchKind {
    RunCurrentUser,
    Run32CurrentUser,
    RunAllUsers,
    Run32AllUsers,
    FolderCurrentUser,
    FolderAllUsers,
    ScheduledTask,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartupSwitchSpec {
    pub kind: SwitchKind,
    pub entry_name: String,
    pub is_per_user: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartupItem {
    pub name: String,
    pub source: StartupSource,
    pub location: String,
    pub command: String,
    pub target_file: Option<String>,
    pub publisher: Option<String>,
    pub state: StartupState,
    pub signature: SignatureStatus,
    pub notes: Vec<String>,
    pub is_windows_task: bool,
    pub switch: Option<StartupSwitchSpec>,
}

impl StartupItem {
    pub fn can_switch(&self) -> bool {
        !self.is_windows_task && self.state != StartupState::Unknown && self.switch.is_some()
    }
}

/// Reads the full Windows startup inventory (Registry Run/RunOnce, Startup Folders, Scheduled Tasks).
pub fn read_startup_inventory() -> Vec<StartupItem> {
    let mut items = Vec::new();
    // 1. Registry Run & RunOnce (64-bit & WOW6432Node)
    read_registry_run(
        HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\CurrentVersion\Run",
        StartupSource::RunCurrentUser,
        Some(SwitchKind::RunCurrentUser),
        true,
        &mut items,
    );
    read_registry_run(
        HKEY_CURRENT_USER,
        r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run",
        StartupSource::RunCurrentUser,
        Some(SwitchKind::Run32CurrentUser),
        true,
        &mut items,
    );
    read_registry_run(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run",
        StartupSource::RunAllUsers,
        Some(SwitchKind::RunAllUsers),
        false,
        &mut items,
    );
    read_registry_run(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run",
        StartupSource::RunAllUsers,
        Some(SwitchKind::Run32AllUsers),
        false,
        &mut items,
    );
    read_registry_run(
        HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\CurrentVersion\RunOnce",
        StartupSource::RunOnceCurrentUser,
        None,
        true,
        &mut items,
    );
    read_registry_run(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\RunOnce",
        StartupSource::RunOnceAllUsers,
        None,
        false,
        &mut items,
    );

    // 2. Startup Folders
    if let Ok(appdata) = env::var("APPDATA") {
        let dir = PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs\Startup");
        read_startup_folder(
            &dir,
            StartupSource::FolderCurrentUser,
            SwitchKind::FolderCurrentUser,
            true,
            &mut items,
        );
    }
    if let Ok(prog_data) = env::var("ProgramData") {
        let dir = PathBuf::from(prog_data).join(r"Microsoft\Windows\Start Menu\Programs\StartUp");
        read_startup_folder(
            &dir,
            StartupSource::FolderAllUsers,
            SwitchKind::FolderAllUsers,
            false,
            &mut items,
        );
    }

    // 3. Scheduled Tasks with LogonTrigger or BootTrigger (parsed cleanly without blocking UI)
    read_scheduled_tasks(&mut items);

    items.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
    });
    items
}

fn read_registry_run(
    root: HKEY,
    subkey: &str,
    source: StartupSource,
    switch_kind: Option<SwitchKind>,
    is_per_user: bool,
    out: &mut Vec<StartupItem>,
) {
    let sub_w = to_wide(subkey);
    let mut hkey = HKEY::default();
    if unsafe { RegOpenKeyExW(root, PCWSTR(sub_w.as_ptr()), Some(0), KEY_READ, &mut hkey) }
        != ERROR_SUCCESS
    {
        return;
    }

    let hive_label = if root == HKEY_CURRENT_USER {
        "HKCU"
    } else {
        "HKLM"
    };
    let location = format!(r"{hive_label}\{subkey}");

    let mut idx = 0u32;
    let mut name_buf = vec![0u16; 512];
    let mut data_buf = vec![0u8; 4096];

    loop {
        let mut name_len = name_buf.len() as u32;
        let mut data_len = data_buf.len() as u32;
        let mut kind = REG_VALUE_TYPE::default();
        let status = unsafe {
            RegEnumValueW(
                hkey,
                idx,
                Some(windows_core::PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut kind.0),
                Some(data_buf.as_mut_ptr()),
                Some(&mut data_len),
            )
        };
        if status == ERROR_NO_MORE_ITEMS {
            break;
        }
        idx += 1;
        if status != ERROR_SUCCESS || (kind != REG_SZ && kind != REG_EXPAND_SZ) {
            continue;
        }
        let name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        let u16_count = (data_len as usize) / 2;
        let wide_val =
            unsafe { std::slice::from_raw_parts(data_buf.as_ptr() as *const u16, u16_count) };
        let cmd = from_wide(wide_val);

        let state = match switch_kind {
            Some(sk) => read_approval_state(sk, &name),
            None => StartupState::Enabled,
        };
        let switch = switch_kind.map(|kind| StartupSwitchSpec {
            kind,
            entry_name: name.clone(),
            is_per_user,
        });
        out.push(build_startup_item(
            name,
            source,
            location.clone(),
            cmd,
            state,
            switch,
            false,
        ));
    }

    unsafe {
        let _ = RegCloseKey(hkey);
    }
}

fn read_startup_folder(
    dir: &Path,
    source: StartupSource,
    switch_kind: SwitchKind,
    is_per_user: bool,
    out: &mut Vec<StartupItem>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let loc = dir.to_string_lossy().into_owned();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.eq_ignore_ascii_case("desktop.ini") {
            continue;
        }
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let cmd = path.to_string_lossy().into_owned();
        let state = read_approval_state(switch_kind, &name);
        let switch = Some(StartupSwitchSpec {
            kind: switch_kind,
            entry_name: name.clone(),
            is_per_user,
        });
        out.push(build_startup_item(
            name,
            source,
            loc.clone(),
            cmd,
            state,
            switch,
            false,
        ));
    }
}

fn read_scheduled_tasks(out: &mut Vec<StartupItem>) {
    // Query non-Microsoft tasks quickly from Tasks directory XML files (zero COM hang risk)
    let tasks_dir =
        PathBuf::from(env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string()))
            .join(r"System32\Tasks");
    if !tasks_dir.is_dir() {
        return;
    }
    let mut stack = vec![tasks_dir.clone()];
    while let Some(cur) = stack.pop() {
        let Ok(entries) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if !path.is_file() {
                continue;
            }
            let Ok(raw) = fs::read(&path) else {
                continue;
            };
            let xml = decode_task_xml(&raw);
            let is_boot = xml.contains("<BootTrigger");
            let is_logon = xml.contains("<LogonTrigger");
            if !is_boot && !is_logon {
                continue;
            }
            let rel = path
                .strip_prefix(&tasks_dir)
                .map(|p| format!("\\{}", p.to_string_lossy()))
                .unwrap_or_else(|_| path.to_string_lossy().into_owned());
            let name = entry.file_name().to_string_lossy().into_owned();
            let cmd = extract_xml_tag(&xml, "Command").unwrap_or_default();
            let args = extract_xml_tag(&xml, "Arguments").unwrap_or_default();
            let full_cmd = if args.is_empty() {
                cmd
            } else {
                format!("{cmd} {args}")
            };
            let enabled = extract_xml_tag(&xml, "Enabled")
                .map(|v| !v.eq_ignore_ascii_case("false") && v != "0")
                .unwrap_or(true);
            let state = if enabled {
                StartupState::Enabled
            } else {
                StartupState::Disabled
            };
            let source = if is_boot {
                StartupSource::TaskAtBoot
            } else {
                StartupSource::TaskAtLogon
            };
            let is_win_folder = rel.to_ascii_lowercase().starts_with(r"\microsoft\windows\");
            let switch = Some(StartupSwitchSpec {
                kind: SwitchKind::ScheduledTask,
                entry_name: rel.clone(),
                is_per_user: false,
            });
            out.push(build_startup_item(
                name,
                source,
                rel,
                full_cmd,
                state,
                switch,
                is_win_folder,
            ));
        }
    }
}

fn build_startup_item(
    name: String,
    source: StartupSource,
    location: String,
    command: String,
    state: StartupState,
    switch: Option<StartupSwitchSpec>,
    in_windows_task_folder: bool,
) -> StartupItem {
    let mut notes = Vec::new();
    let expanded = expand_env_vars(&command);
    let target = resolve_command_target(&expanded, &mut notes);

    let (signature, publisher) = match &target {
        None => {
            notes.push("FileUnknown".to_string());
            (SignatureStatus::NotChecked, None)
        }
        Some(p) if is_network_path(p) => {
            notes.push("NetworkFile".to_string());
            (SignatureStatus::NotChecked, None)
        }
        Some(p) if !Path::new(p).is_file() => {
            notes.push("FileMissing".to_string());
            (SignatureStatus::NotChecked, None)
        }
        Some(p) => {
            if is_in_temp_folder(p) {
                notes.push("TempFolder".to_string());
            }
            let sig = verify_authenticode_offline(Path::new(p));
            match sig {
                SignatureStatus::NotSigned => notes.push("NotSigned".to_string()),
                SignatureStatus::Invalid => notes.push("InvalidSignature".to_string()),
                SignatureStatus::NotChecked => notes.push("SignatureUnchecked".to_string()),
                SignatureStatus::Valid => {}
            }
            (sig, None)
        }
    };

    let is_windows_task = in_windows_task_folder
        && matches!(
            source,
            StartupSource::TaskAtBoot | StartupSource::TaskAtLogon
        )
        && signature == SignatureStatus::Valid
        && notes.is_empty();

    StartupItem {
        name,
        source,
        location,
        command,
        target_file: target,
        publisher,
        state,
        signature,
        notes,
        is_windows_task,
        switch,
    }
}

/// Parses 12-byte `StartupApproved` binary value (even first byte -> Enabled, odd -> Disabled).
pub fn parse_approval_bytes(bytes: Option<&[u8]>) -> StartupState {
    match bytes {
        None => StartupState::Enabled,
        Some([]) => StartupState::Unknown,
        Some(b) => {
            if (b[0] & 1) == 0 {
                StartupState::Enabled
            } else {
                StartupState::Disabled
            }
        }
    }
}

/// Creates a 12-byte `StartupApproved` binary value preserving upper bits of byte 0.
pub fn create_approval_bytes(existing: Option<&[u8]>, enabled: bool) -> [u8; 12] {
    let mut out = [0u8; 12];
    let first = existing.and_then(|b| b.first().copied()).unwrap_or(2);
    out[0] = if enabled { first & !1 } else { first | 1 };
    if !enabled {
        // Windows FILETIME (100ns since 1601-01-01)
        const DIFF: u64 = 11_644_473_600;
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let ft = (secs + DIFF) * 10_000_000;
        out[4..12].copy_from_slice(&ft.to_le_bytes());
    }
    out
}

fn approval_key_for(kind: SwitchKind) -> Option<(HKEY, &'static str)> {
    match kind {
        SwitchKind::RunCurrentUser => Some((
            HKEY_CURRENT_USER,
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run",
        )),
        SwitchKind::Run32CurrentUser => Some((
            HKEY_CURRENT_USER,
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run32",
        )),
        SwitchKind::RunAllUsers => Some((
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run",
        )),
        SwitchKind::Run32AllUsers => Some((
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run32",
        )),
        SwitchKind::FolderCurrentUser => Some((
            HKEY_CURRENT_USER,
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\StartupFolder",
        )),
        SwitchKind::FolderAllUsers => Some((
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\StartupFolder",
        )),
        SwitchKind::ScheduledTask => None,
    }
}

fn read_approval_state(kind: SwitchKind, entry_name: &str) -> StartupState {
    let Some((root, subkey)) = approval_key_for(kind) else {
        return StartupState::Unknown;
    };
    let bytes = read_binary(root, subkey, entry_name);
    parse_approval_bytes(bytes.as_deref())
}

/// Applies Windows' native enable/disable switch without deleting any startup entry.
pub fn apply_startup_switch(spec: &StartupSwitchSpec, enabled: bool) -> Result<(), String> {
    if spec.kind == SwitchKind::ScheduledTask {
        let arg = if enabled { "/ENABLE" } else { "/DISABLE" };
        let out = std::process::Command::new("schtasks.exe")
            .args(["/Change", "/TN", &spec.entry_name, arg])
            .output()
            .map_err(|e| e.to_string())?;
        return if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        };
    }
    let Some((root, subkey)) = approval_key_for(spec.kind) else {
        return Err("Unsupported switch kind".into());
    };
    let existing = read_binary(root, subkey, &spec.entry_name);
    let payload = create_approval_bytes(existing.as_deref(), enabled);
    write_binary(root, subkey, &spec.entry_name, &payload)
        .map_err(|code| format!("Registry write failed (Win32 error {code})"))?;
    Ok(())
}

/// Strictly offline Authenticode + Windows Catalog verification (`WinVerifyTrust`).
pub fn verify_authenticode_offline(path: &Path) -> SignatureStatus {
    let Ok(meta) = fs::metadata(path) else {
        return SignatureStatus::NotChecked;
    };
    if meta.len() == 0 {
        return SignatureStatus::NotSigned;
    }
    let path_str = path.to_string_lossy();
    let wide = to_wide(&path_str);

    // 1. Embedded signature verification (strictly offline)
    let mut file_info = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide.as_ptr()),
        hFile: Default::default(),
        pgKnownSubject: std::ptr::null_mut(),
    };
    let mut wtd = WINTRUST_DATA {
        cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 {
            pFile: &mut file_info,
        },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_REVOCATION_CHECK_NONE | WTD_CACHE_ONLY_URL_RETRIEVAL,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let res = unsafe { WinVerifyTrust(HWND::default(), &mut action, &mut wtd as *mut _ as *mut _) };
    wtd.dwStateAction = WTD_STATEACTION_CLOSE;
    unsafe {
        let _ = WinVerifyTrust(HWND::default(), &mut action, &mut wtd as *mut _ as *mut _);
    }
    if res == 0 {
        return SignatureStatus::Valid;
    }

    const TRUST_E_NOSIGNATURE: i32 = -2146762496; // 0x800B0100
    const TRUST_E_SUBJECT_FORM_UNKNOWN: i32 = -2146762749; // 0x800B0003
    const TRUST_E_PROVIDER_UNKNOWN: i32 = -2146762751; // 0x800B0001
    if !matches!(
        res,
        TRUST_E_NOSIGNATURE | TRUST_E_SUBJECT_FORM_UNKNOWN | TRUST_E_PROVIDER_UNKNOWN
    ) {
        return SignatureStatus::Invalid;
    }

    // 2. Fallback to Windows Catalog verification (e.g., cmd.exe, inbox OS binaries)
    verify_via_catalog(&wide)
}

fn verify_via_catalog(wide_path: &[u16]) -> SignatureStatus {
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide_path.as_ptr()),
            FILE_GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            Default::default(),
            None,
        )
    };
    let Ok(handle) = handle else {
        return SignatureStatus::NotChecked;
    };

    let mut cat_admin = 0isize;
    let alg = to_wide("SHA256");
    let acquired = unsafe {
        CryptCATAdminAcquireContext2(&mut cat_admin, None, PCWSTR(alg.as_ptr()), None, Some(0))
            .is_ok()
    };
    if !acquired {
        unsafe {
            let _ = CloseHandle(handle);
        }
        return SignatureStatus::NotSigned;
    }

    let mut hash_len = 0u32;
    let _ = unsafe {
        CryptCATAdminCalcHashFromFileHandle2(cat_admin, handle, &mut hash_len, None, None)
    };
    let mut status = SignatureStatus::NotSigned;
    if hash_len > 0 && hash_len <= 128 {
        let mut hash = vec![0u8; hash_len as usize];
        if unsafe {
            CryptCATAdminCalcHashFromFileHandle2(
                cat_admin,
                handle,
                &mut hash_len,
                Some(hash.as_mut_ptr()),
                None,
            )
            .is_ok()
        } {
            let mut prev_ctx = 0isize;
            loop {
                let ctx = unsafe {
                    CryptCATAdminEnumCatalogFromHash(
                        cat_admin,
                        &hash[..hash_len as usize],
                        None,
                        Some(&mut prev_ctx),
                    )
                };
                if ctx == 0 {
                    break;
                }
                prev_ctx = ctx;
                let mut cat_info = CATALOG_INFO {
                    cbStruct: std::mem::size_of::<CATALOG_INFO>() as u32,
                    ..Default::default()
                };
                if unsafe { CryptCATCatalogInfoFromContext(ctx, &mut cat_info, 0).is_ok() } {
                    let member_tag: String = hash.iter().map(|b| format!("{b:02X}")).collect();
                    let tag_w = to_wide(&member_tag);
                    let mut wtc = WINTRUST_CATALOG_INFO {
                        cbStruct: std::mem::size_of::<WINTRUST_CATALOG_INFO>() as u32,
                        pcwszCatalogFilePath: PCWSTR(cat_info.wszCatalogFile.as_ptr()),
                        pcwszMemberTag: PCWSTR(tag_w.as_ptr()),
                        pcwszMemberFilePath: PCWSTR(wide_path.as_ptr()),
                        hMemberFile: handle,
                        pbCalculatedFileHash: hash.as_mut_ptr(),
                        cbCalculatedFileHash: hash_len,
                        hCatAdmin: cat_admin,
                        ..Default::default()
                    };
                    let mut wtd = WINTRUST_DATA {
                        cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
                        dwUIChoice: WTD_UI_NONE,
                        fdwRevocationChecks: WTD_REVOKE_NONE,
                        dwUnionChoice: WTD_CHOICE_CATALOG,
                        Anonymous: WINTRUST_DATA_0 { pCatalog: &mut wtc },
                        dwStateAction: WTD_STATEACTION_VERIFY,
                        dwProvFlags: WTD_REVOCATION_CHECK_NONE | WTD_CACHE_ONLY_URL_RETRIEVAL,
                        ..Default::default()
                    };
                    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
                    let r = unsafe {
                        WinVerifyTrust(HWND::default(), &mut action, &mut wtd as *mut _ as *mut _)
                    };
                    wtd.dwStateAction = WTD_STATEACTION_CLOSE;
                    unsafe {
                        let _ = WinVerifyTrust(
                            HWND::default(),
                            &mut action,
                            &mut wtd as *mut _ as *mut _,
                        );
                    }
                    if r == 0 {
                        status = SignatureStatus::Valid;
                        unsafe {
                            let _ = CryptCATAdminReleaseCatalogContext(cat_admin, ctx, 0);
                        }
                        break;
                    } else {
                        status = SignatureStatus::Invalid;
                    }
                }
            }
        }
    }

    unsafe {
        let _ = CryptCATAdminReleaseContext(cat_admin, 0);
        let _ = CloseHandle(handle);
    }
    status
}

pub fn is_network_path(p: &str) -> bool {
    p.starts_with(r"\\") || p.starts_with("//") || p.to_ascii_lowercase().starts_with(r"\\?\unc\")
}

pub fn is_in_temp_folder(p: &str) -> bool {
    let norm = p.replace('/', "\\").to_ascii_lowercase();
    if let Ok(temp) = env::var("TEMP") {
        let t = temp
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase();
        if !t.is_empty() && norm.starts_with(&format!("{t}\\")) {
            return true;
        }
    }
    norm.contains(r"\appdata\local\temp\") || norm.starts_with(r"c:\windows\temp\")
}

fn expand_env_vars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%') {
            let var = &after[..end];
            if !var.is_empty()
                && let Ok(val) = env::var(var)
            {
                out.push_str(&val);
                rest = &after[end + 1..];
                continue;
            }
            out.push('%');
            out.push_str(var);
            out.push('%');
            rest = &after[end + 1..];
        } else {
            out.push_str(&rest[start..]);
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn resolve_command_target(cmd: &str, notes: &mut Vec<String>) -> Option<String> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (exe_part, args_part) = if let Some(after_q) = trimmed.strip_prefix('"') {
        if let Some(end_q) = after_q.find('"') {
            (&after_q[..end_q], after_q[end_q + 1..].trim())
        } else {
            (after_q, "")
        }
    } else if let Some(idx) = trimmed.find(' ') {
        // Shortest existing prefix matching CreateProcess
        let mut best: Option<(&str, &str)> = None;
        for (pos, ch) in trimmed.char_indices() {
            if ch == ' ' {
                let candidate = &trimmed[..pos];
                if !is_network_path(candidate) && Path::new(candidate).is_file() {
                    best = Some((candidate, trimmed[pos + 1..].trim()));
                    break;
                }
            }
        }
        best.unwrap_or((&trimmed[..idx], trimmed[idx + 1..].trim()))
    } else {
        (trimmed, "")
    };

    let lower_exe = Path::new(exe_part)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(exe_part)
        .to_ascii_lowercase();
    if matches!(
        lower_exe.as_str(),
        "cmd.exe"
            | "cmd"
            | "powershell.exe"
            | "powershell"
            | "pwsh.exe"
            | "wscript.exe"
            | "cscript.exe"
            | "mshta.exe"
    ) {
        notes.push("RunsCommand".to_string());
    }
    let _ = args_part;

    if is_network_path(exe_part) || Path::new(exe_part).is_absolute() {
        return Some(exe_part.to_string());
    }
    // Search System32 / Windows / PATH
    let win = env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let mut search_dirs = vec![format!(r"{win}\System32"), win];
    if let Ok(path_env) = env::var("PATH") {
        for p in path_env.split(';') {
            if !p.is_empty() && !is_network_path(p) {
                search_dirs.push(p.to_string());
            }
        }
    }
    for dir in search_dirs {
        let p = Path::new(&dir).join(exe_part);
        if p.is_file() {
            return Some(p.to_string_lossy().into_owned());
        }
        if Path::new(exe_part).extension().is_none() {
            let p_exe = Path::new(&dir).join(format!("{exe_part}.exe"));
            if p_exe.is_file() {
                return Some(p_exe.to_string_lossy().into_owned());
            }
        }
    }
    Some(exe_part.to_string())
}

fn decode_task_xml(raw: &[u8]) -> String {
    if raw.len() >= 2 && raw[0] == 0xFF && raw[1] == 0xFE {
        let u16s: Vec<u16> = raw[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&u16s)
    } else {
        String::from_utf8_lossy(raw).into_owned()
    }
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)?;
    Some(xml[start..start + end].trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_bytes_and_temp_and_network_checks_match_csharp() {
        assert_eq!(parse_approval_bytes(None), StartupState::Enabled);
        assert_eq!(
            parse_approval_bytes(Some(&[2, 0, 0, 0])),
            StartupState::Enabled
        );
        assert_eq!(
            parse_approval_bytes(Some(&[3, 0, 0, 0])),
            StartupState::Disabled
        );
        assert_eq!(
            parse_approval_bytes(Some(&[6, 0, 0, 0])),
            StartupState::Enabled
        );
        assert_eq!(
            parse_approval_bytes(Some(&[7, 0, 0, 0])),
            StartupState::Disabled
        );

        let disabled = create_approval_bytes(Some(&[6, 0, 0, 0]), false);
        assert_eq!(disabled[0], 7);
        assert_ne!(&disabled[4..12], &[0u8; 8]);
        let reenabled = create_approval_bytes(Some(&disabled), true);
        assert_eq!(reenabled[0], 6);
        assert_eq!(&reenabled[4..12], &[0u8; 8]);

        assert!(is_network_path(r"\\server\share\app.exe"));
        assert!(!is_network_path(r"C:\Program Files\app.exe"));
        assert!(is_in_temp_folder(
            r"C:\Users\Alex\AppData\Local\Temp\evil.exe"
        ));
        assert!(!is_in_temp_folder(r"C:\Program Files\Temperature\app.exe"));
    }

    #[test]
    fn catalog_signature_verifies_cmd_exe() {
        let cmd = PathBuf::from(r"C:\Windows\System32\cmd.exe");
        assert_eq!(verify_authenticode_offline(&cmd), SignatureStatus::Valid);
    }
}
