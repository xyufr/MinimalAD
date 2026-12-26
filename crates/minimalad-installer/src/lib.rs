//! Single-EXE One-Click Installer, Uninstaller, Portable Mode, Windows Service Registration,
//! Rollback, and C# v1.x Configuration Migration.

use minimalad_core::config::{ConfigStore, UserPreferences};
use minimalad_core::paths::MinimalAdPaths;
use minimalad_core::{APP_VERSION, SERVICE_DISPLAY_NAME, SERVICE_NAME};
use minimalad_win32::process::shell_execute_elevated;
use minimalad_win32::registry::{
    USER_SETTINGS_SUBKEY, delete_tree, load_csharp_hkcu_preferences, remove_arp_uninstall_entry,
    set_autostart_hkcu, set_autostart_hklm, write_arp_uninstall_entry,
};
use minimalad_win32::{is_elevated, to_wide};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows::Win32::System::Registry::HKEY_CURRENT_USER;

#[derive(Debug, Clone, Default)]
pub struct LaunchOptions {
    pub portable: bool,
    pub minimized: bool,
    pub install_ui: bool,
    pub silent: bool,
    pub install_service_only: bool,
    pub no_auto_install: bool,
    pub uninstall: bool,
    pub purge_data: bool,
    pub update: bool,
    pub wait_pid: Option<u32>,
    pub check_service: bool,
    pub install_dir: Option<PathBuf>,
    pub test_instance: bool,
    pub show_performance: bool,
    pub capture_ui_screenshots: Option<PathBuf>,
    pub benchmark_mode: bool,
}

impl LaunchOptions {
    pub fn parse(args: &[String]) -> Self {
        let mut opts = Self::default();
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--portable" => opts.portable = true,
                "--minimized" => opts.minimized = true,
                "--install" => opts.install_ui = true,
                "--silent" => opts.silent = true,
                "--install-service-only" => opts.install_service_only = true,
                "--no-auto-install" => opts.no_auto_install = true,
                "--uninstall" => opts.uninstall = true,
                "--purge-data" => opts.purge_data = true,
                "--update" => opts.update = true,
                "--check-service" => opts.check_service = true,
                "--test-instance" => opts.test_instance = true,
                "--show-performance" => opts.show_performance = true,
                "--wait-pid" if i + 1 < args.len() => {
                    opts.wait_pid = args[i + 1].parse::<u32>().ok();
                    i += 1;
                }
                "--install-dir" if i + 1 < args.len() => {
                    opts.install_dir = Some(PathBuf::from(&args[i + 1]));
                    i += 1;
                }
                "--capture-ui-screenshots" if i + 1 < args.len() => {
                    opts.capture_ui_screenshots = Some(PathBuf::from(&args[i + 1]));
                    i += 1;
                }
                _ => {}
            }
            i += 1;
        }
        opts
    }

    pub fn resolved_install_dir(&self) -> PathBuf {
        self.install_dir
            .clone()
            .unwrap_or_else(|| PathBuf::from(MinimalAdPaths::DEFAULT_INSTALL_DIR))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallPlan {
    pub install_dir: PathBuf,
    pub install_service: bool,
    pub autostart: bool,
    pub silent: bool,
}

impl Default for InstallPlan {
    fn default() -> Self {
        Self {
            install_dir: PathBuf::from(MinimalAdPaths::DEFAULT_INSTALL_DIR),
            install_service: true,
            autostart: true,
            silent: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationReport {
    pub config_found: bool,
    pub backup_created: Option<String>,
    pub hkcu_migrated: bool,
    pub migrated_language: String,
    pub migrated_theme: String,
}

/// Safely migrates existing C# MinimalAD v1.x configuration (`C:\ProgramData\MinimalAD\config.json`
/// and `HKCU\Software\MinimalAD`), creating a backup first and preserving user preferences.
pub fn migrate_from_csharp(paths: &MinimalAdPaths) -> Result<MigrationReport, String> {
    let store = ConfigStore::new(paths);
    let config_found = store.path().is_file();
    let backup = if config_found {
        store
            .backup_existing()
            .map_err(|e| format!("Failed to back up C# config.json: {e}"))?
            .map(|p| p.to_string_lossy().into_owned())
    } else {
        None
    };

    let cfg = store.load();
    let mut prefs = UserPreferences::default();
    load_csharp_hkcu_preferences(&mut prefs);

    // Persist migrated user preferences JSON if not yet created
    let _ = paths.ensure_dirs();
    let prefs_file = paths.user_prefs_file();
    if !prefs_file.exists()
        && let Ok(json) = serde_json::to_string_pretty(&prefs)
    {
        let _ = fs::write(&prefs_file, json);
    }

    Ok(MigrationReport {
        config_found,
        backup_created: backup,
        hkcu_migrated: true,
        migrated_language: cfg.language,
        migrated_theme: prefs.theme.as_str().to_string(),
    })
}

/// Installs MinimalAD binaries, seeds signatures, migrates C# config, optionally registers
/// `MinimalADService` with failure recovery, creates ARP uninstall entry, and rolls back on failure.
pub fn execute_install(
    plan: &InstallPlan,
    embedded_service_bytes: Option<&[u8]>,
) -> Result<(), String> {
    if !is_elevated() {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut args = format!(
            "--install-service-only --install-dir \"{}\"",
            plan.install_dir.display()
        );
        if plan.silent {
            args.push_str(" --silent");
        }
        return shell_execute_elevated(&exe.to_string_lossy(), &args)
            .map_err(|c| format!("UAC elevation declined or failed (Win32 error {c})"));
    }

    // Validate install path safety
    let dir_str = plan.install_dir.to_string_lossy();
    if dir_str.trim().is_empty() || dir_str.contains("..") {
        return Err("Invalid installation directory".into());
    }

    let paths = MinimalAdPaths::standard();
    let _ = migrate_from_csharp(&paths);
    paths.ensure_dirs().map_err(|e| e.to_string())?;

    // Stop existing service before replacing binaries
    let _ = stop_windows_service();

    // Backup existing MinimalAD.exe for rollback
    let target_exe = plan.install_dir.join("MinimalAD.exe");
    let rollback_exe = plan.install_dir.join("MinimalAD.exe.bak");
    fs::create_dir_all(&plan.install_dir).map_err(|e| e.to_string())?;
    if target_exe.is_file() {
        let _ = fs::copy(&target_exe, &rollback_exe);
    }

    let res = (|| -> Result<(), String> {
        let current_exe = std::env::current_exe().map_err(|e| e.to_string())?;
        if !paths_equal(&current_exe, &target_exe) {
            fs::copy(&current_exe, &target_exe)
                .map_err(|e| format!("Failed copying MinimalAD.exe: {e}"))?;
        }

        // Deploy Windows Service executable (from embedded payload or sibling directory)
        let svc_dir = plan.install_dir.join("service");
        let svc_exe = svc_dir.join("MinimalAD.Service.exe");
        if plan.install_service {
            fs::create_dir_all(&svc_dir).map_err(|e| e.to_string())?;
            if let Some(bytes) = embedded_service_bytes {
                fs::write(&svc_exe, bytes)
                    .map_err(|e| format!("Failed writing embedded service binary: {e}"))?;
            } else if let Some(sibling) = current_exe
                .parent()
                .map(|p| p.join("MinimalAD.Service.exe"))
                && sibling.is_file()
            {
                fs::copy(&sibling, &svc_exe)
                    .map_err(|e| format!("Failed copying MinimalAD.Service.exe: {e}"))?;
            }
            if svc_exe.is_file() {
                register_and_start_service(&svc_exe)?;
            }
        }

        // Seed signature database if missing
        seed_embedded_signatures(&paths.signatures_dir());

        let exe_str = target_exe.to_string_lossy();
        let dir_display = plan.install_dir.to_string_lossy();
        if plan.autostart {
            let _ = set_autostart_hklm(&exe_str, true);
        }
        let est_kb = (fs::metadata(&target_exe)
            .map(|m| m.len())
            .unwrap_or(4_000_000)
            / 1024) as u32;
        let _ = write_arp_uninstall_entry(&dir_display, &exe_str, APP_VERSION, est_kb.max(1024));
        Ok(())
    })();

    if res.is_err() {
        // Rollback
        if rollback_exe.is_file() {
            let _ = fs::rename(&rollback_exe, &target_exe);
        }
    } else if rollback_exe.is_file() {
        let _ = fs::remove_file(&rollback_exe);
    }
    res
}

/// Cleanly uninstalls MinimalAD service, registry entries, program files, and optionally user data.
pub fn execute_uninstall(install_dir: &Path, purge_data: bool, silent: bool) -> Result<(), String> {
    if !is_elevated() {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut args = format!("--uninstall --install-dir \"{}\"", install_dir.display());
        if purge_data {
            args.push_str(" --purge-data");
        }
        if silent {
            args.push_str(" --silent");
        }
        return shell_execute_elevated(&exe.to_string_lossy(), &args)
            .map_err(|c| format!("UAC elevation declined or failed (Win32 error {c})"));
    }

    let _ = stop_windows_service();
    let _ = Command::new("sc.exe")
        .args(["delete", SERVICE_NAME])
        .output();

    let _ = set_autostart_hklm("", false);
    let _ = set_autostart_hkcu("", false);
    remove_arp_uninstall_entry();
    delete_tree(HKEY_CURRENT_USER, USER_SETTINGS_SUBKEY);

    let _ = fs::remove_dir_all(install_dir.join("service"));
    let _ = fs::remove_dir_all(install_dir.join("clamav"));

    if purge_data {
        let paths = MinimalAdPaths::standard();
        let _ = fs::remove_dir_all(&paths.data_root);
        let _ = fs::remove_dir_all(&paths.user_config_root);
    }

    // Schedule deferred cleanup of install_dir if running from inside it
    let current = std::env::current_exe().unwrap_or_default();
    if current
        .to_string_lossy()
        .to_ascii_lowercase()
        .starts_with(&install_dir.to_string_lossy().to_ascii_lowercase())
    {
        let _ = Command::new("cmd.exe")
            .args([
                "/C",
                &format!(
                    "ping 127.0.0.1 -n 3 > nul & rd /S /Q \"{}\"",
                    install_dir.display()
                ),
            ])
            .spawn();
    } else {
        let _ = fs::remove_dir_all(install_dir);
    }
    Ok(())
}

pub fn is_service_installed() -> bool {
    Command::new("sc.exe")
        .args(["query", SERVICE_NAME])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn stop_windows_service() -> Result<(), String> {
    let _ = Command::new("sc.exe").args(["stop", SERVICE_NAME]).output();
    std::thread::sleep(std::time::Duration::from_millis(600));
    Ok(())
}

fn register_and_start_service(svc_exe: &Path) -> Result<(), String> {
    let bin_arg = format!("binPath= \"{}\"", svc_exe.display());
    let disp_arg = format!("DisplayName= {SERVICE_DISPLAY_NAME}");

    if !is_service_installed() {
        let out = Command::new("sc.exe")
            .args([
                "create",
                SERVICE_NAME,
                &bin_arg,
                "start=",
                "auto",
                &disp_arg,
            ])
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(format!(
                "sc create failed: {}",
                String::from_utf8_lossy(&out.stdout)
            ));
        }
    } else {
        let _ = Command::new("sc.exe")
            .args(["config", SERVICE_NAME, &bin_arg, "start=", "auto"])
            .output();
    }
    let _ = Command::new("sc.exe")
        .args([
            "description",
            SERVICE_NAME,
            "MinimalAD Rust Native lightweight antivirus & developer protection service.",
        ])
        .output();
    let _ = Command::new("sc.exe")
        .args([
            "failure",
            SERVICE_NAME,
            "reset=",
            "86400",
            "actions=",
            "restart/5000/restart/15000/none/0",
        ])
        .output();
    let _ = Command::new("sc.exe")
        .args(["start", SERVICE_NAME])
        .output();
    Ok(())
}

fn seed_embedded_signatures(dest_dir: &Path) {
    let _ = fs::create_dir_all(dest_dir);
    let files: [(&str, &str); 4] = [
        (
            "manifest.json",
            include_str!("../../../signatures/manifest.json"),
        ),
        (
            "minimalad-base.hsb",
            include_str!("../../../signatures/minimalad-base.hsb"),
        ),
        (
            "minimalad-base.hdb",
            include_str!("../../../signatures/minimalad-base.hdb"),
        ),
        (
            "minimalad-base.ndb",
            include_str!("../../../signatures/minimalad-base.ndb"),
        ),
    ];
    for (name, content) in files {
        let p = dest_dir.join(name);
        if !p.exists() {
            let _ = fs::write(&p, content);
        }
    }
}

fn paths_equal(a: &Path, b: &Path) -> bool {
    let na = a.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
    let nb = b.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
    na == nb
}

/// Checks if a PID has exited (used during `--update --wait-pid <pid>`).
pub fn wait_for_pid_exit(pid: u32, max_wait_ms: u32) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    let _ = to_wide;
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            let _ = WaitForSingleObject(h, max_wait_ms);
            let _ = CloseHandle(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_flags_parse_all_required_options() {
        let args: Vec<String> = vec![
            "--portable",
            "--minimized",
            "--silent",
            "--no-auto-install",
            "--install-dir",
            r"D:\Apps\MinimalAD",
            "--wait-pid",
            "1234",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let opts = LaunchOptions::parse(&args);
        assert!(opts.portable);
        assert!(opts.minimized);
        assert!(opts.silent);
        assert!(opts.no_auto_install);
        assert_eq!(opts.wait_pid, Some(1234));
        assert_eq!(
            opts.resolved_install_dir(),
            PathBuf::from(r"D:\Apps\MinimalAD")
        );
    }

    #[test]
    fn csharp_migration_creates_backup_and_preserves_settings() {
        let tmp = std::env::temp_dir().join(format!("mad_mig_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let paths = MinimalAdPaths::custom(&tmp);
        fs::create_dir_all(&paths.data_root).unwrap();
        fs::write(
            paths.config_file(),
            r#"{"Language":"zh-CN","RealTimeProtectionEnabled":false}"#,
        )
        .unwrap();

        let report = migrate_from_csharp(&paths).unwrap();
        assert!(report.config_found);
        assert!(report.backup_created.is_some());
        assert_eq!(report.migrated_language, "zh-CN");
        assert!(
            paths
                .config_file()
                .with_extension("json.csharp-backup")
                .is_file()
        );

        let _ = fs::remove_dir_all(&tmp);
    }
}
