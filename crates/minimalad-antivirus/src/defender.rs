//! Microsoft Defender's own, documented performance settings: how much CPU a scan may use, and exclusions for
//! developer tools. Reading uses WMI. Changing happens only when the user asks, through `Set-MpPreference` and the
//! administrator prompt. Defender itself is never switched off.

use std::fs::OpenOptions;
use std::io::{Read, Seek};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use minimalad_core::i18n::t;
use minimalad_core::text::{add_unique, eq_ignore_case, find_ignore_case};
use minimalad_core::tf;
use minimalad_win32::process::{LaunchError, is_elevated, quote_argument, run_elevated};
use minimalad_win32::shell::known_folder;
use serde::{Deserialize, Serialize};
use windows::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_Profile, FOLDERID_System};

use crate::wmi::{self, Row, Value};

pub const RECOMMENDED_DEV_PROCESSES: [&str; 7] = [
    "devenv.exe",
    "MSBuild.exe",
    "dotnet.exe",
    "VBCSCompiler.exe",
    "ServiceHub.RoslynCodeAnalysisService.exe",
    "vstest.console.exe",
    "testhost.exe",
];
pub const DEFAULT_CPU_PERCENT: i32 = 5;
/// `CreateProcess` takes 32,767 characters.
const COMMAND_LIMIT: usize = 30_000;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct DefenderOptimizationState {
    pub query_succeeded: bool,
    pub scan_avg_cpu_load_factor: i32,
    pub throttle_for_scheduled_scan_only: bool,
    pub disable_cpu_throttle_on_idle_scans: bool,
    pub enable_low_cpu_priority: bool,
    pub excluded_paths: Vec<String>,
    pub excluded_processes: Vec<String>,
    pub matched_dev_process_count: i32,
    pub total_recommended_dev_processes: i32,
    pub error_message: Option<String>,
    /// Windows 11 shows exclusions to administrators only.
    pub exclusions_require_admin: bool,
}

impl Default for DefenderOptimizationState {
    fn default() -> Self {
        Self {
            query_succeeded: false,
            scan_avg_cpu_load_factor: -1,
            throttle_for_scheduled_scan_only: true,
            disable_cpu_throttle_on_idle_scans: true,
            enable_low_cpu_priority: false,
            excluded_paths: Vec::new(),
            excluded_processes: Vec::new(),
            matched_dev_process_count: 0,
            total_recommended_dev_processes: RECOMMENDED_DEV_PROCESSES.len() as i32,
            error_message: None,
            exclusions_require_admin: false,
        }
    }
}

impl DefenderOptimizationState {
    pub fn is_cpu_limit_optimized(&self) -> bool {
        self.query_succeeded
            && (1..=5).contains(&self.scan_avg_cpu_load_factor)
            && !self.throttle_for_scheduled_scan_only
            && !self.disable_cpu_throttle_on_idle_scans
            && self.enable_low_cpu_priority
    }

    pub fn are_dev_processes_optimized(&self) -> bool {
        self.query_succeeded
            && !self.exclusions_require_admin
            && self.matched_dev_process_count >= self.total_recommended_dev_processes
    }

    /// What somebody without administrator rights may see, the same as Windows shows them.
    pub fn without_exclusions(mut self) -> Self {
        self.excluded_paths.clear();
        self.excluded_processes.clear();
        self.matched_dev_process_count = 0;
        self.exclusions_require_admin = self.query_succeeded;
        self
    }

    pub fn from_raw(
        cpu_factor: i32,
        scheduled_only: bool,
        disable_on_idle: bool,
        low_priority: bool,
        paths: &[String],
        processes: &[String],
    ) -> Self {
        // To others, Windows gives one text in place of the list: "N/A: Must be an administrator to view exclusions"
        let hidden = |list: &[String]| {
            list.iter().any(|v| {
                v.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("N/A:"))
                    || find_ignore_case(v, "Must be an administrator").is_some()
            })
        };
        let requires_admin = hidden(paths) || hidden(processes);
        let visible = |list: &[String]| -> Vec<String> {
            if requires_admin {
                return Vec::new();
            }
            list.iter().filter(|v| !v.trim().is_empty()).cloned().collect()
        };
        let excluded_processes = visible(processes);
        let matched = RECOMMENDED_DEV_PROCESSES
            .iter()
            .filter(|r| excluded_processes.iter().any(|p| eq_ignore_case(p, r)))
            .count();
        Self {
            query_succeeded: true,
            scan_avg_cpu_load_factor: cpu_factor,
            throttle_for_scheduled_scan_only: scheduled_only,
            disable_cpu_throttle_on_idle_scans: disable_on_idle,
            enable_low_cpu_priority: low_priority,
            excluded_paths: visible(paths),
            excluded_processes,
            matched_dev_process_count: matched as i32,
            exclusions_require_admin: requires_admin,
            ..Self::default()
        }
    }

    fn failed(error: impl Into<String>) -> Self {
        Self { error_message: Some(error.into()), ..Self::default() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefenderActionOutcome {
    Applied,
    /// The user said no to the administrator prompt. Nothing was changed.
    Declined,
    Failed,
}

#[derive(Clone, Debug)]
pub struct DefenderActionResult {
    pub outcome: DefenderActionOutcome,
    pub message: String,
    pub updated_state: DefenderOptimizationState,
}

pub fn query_current_state() -> DefenderOptimizationState {
    const COLUMNS: [&str; 6] = [
        "ScanAvgCPULoadFactor",
        "ThrottleForScheduledScanOnly",
        "DisableCpuThrottleOnIdleScans",
        "EnableLowCpuPriority",
        "ExclusionPath",
        "ExclusionProcess",
    ];
    let rows = match wmi::query(r"root\Microsoft\Windows\Defender", "MSFT_MpPreference", &COLUMNS) {
        Ok(rows) => rows,
        Err(e) => return DefenderOptimizationState::failed(e),
    };
    let Some(row) = rows.first() else {
        return DefenderOptimizationState::failed("No MSFT_MpPreference instance returned.");
    };
    let flag = |name| matches!(row.get(name), Some(Value::Bool(true)));
    let list = |row: &Row, name| match row.get(name) {
        Some(Value::Texts(list)) => list.clone(),
        _ => Vec::new(),
    };
    let factor = match row.get(COLUMNS[0]) {
        Some(Value::Number(n)) => *n as i32,
        _ => 50,
    };
    DefenderOptimizationState::from_raw(
        factor,
        flag(COLUMNS[1]),
        flag(COLUMNS[2]),
        flag(COLUMNS[3]),
        &list(row, COLUMNS[4]),
        &list(row, COLUMNS[5]),
    )
}

/// PowerShell ends a quoted text at any of these characters, not only at the plain one.
fn quote(value: &str) -> String {
    let mut quoted = String::from("'");
    for c in value.chars() {
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') {
            quoted.push(c);
        }
        quoted.push(c);
    }
    quoted.push('\'');
    quoted
}

fn quote_list<S: AsRef<str>>(values: &[S]) -> String {
    values.iter().map(|v| quote(v.as_ref())).collect::<Vec<_>>().join(", ")
}

/// The trusted folders that exist, plus the NuGet and Visual Studio caches of the user.
fn effective_dev_paths(trusted: &[String]) -> Vec<String> {
    let mut paths = Vec::new();
    let mut add = |path: PathBuf| {
        // Excluding a whole drive would switch Defender off for it.
        if path.is_dir() && path.parent().is_some() {
            add_unique(&mut paths, path.to_string_lossy().trim_end_matches(['\\', '/']));
        }
    };
    for folder in trusted.iter().filter(|t| !t.trim().is_empty()) {
        if let Ok(path) = std::path::absolute(folder) {
            add(path);
        }
    }
    if let Some(profile) = known_folder(&FOLDERID_Profile) {
        add(profile.join(r".nuget\packages"));
    }
    if let Some(local) = known_folder(&FOLDERID_LocalAppData) {
        add(local.join(r"Microsoft\VisualStudio"));
    }
    paths.sort_by_key(|p| p.to_uppercase());
    paths
}

/// The commands that [`apply_optimization`] runs, one per line.
pub fn build_apply_script(trusted: &[String], include_exclusions: bool, cpu_percent: i32) -> String {
    let mut script = format!(
        "$ErrorActionPreference = 'Stop'\r\nSet-MpPreference -ScanAvgCPULoadFactor {} -ThrottleForScheduledScanOnly $false -DisableCpuThrottleOnIdleScans $false -EnableLowCpuPriority $true\r\n",
        cpu_percent.clamp(5, 100)
    );
    if include_exclusions {
        let paths = effective_dev_paths(trusted);
        if !paths.is_empty() {
            script.push_str(&format!("Add-MpPreference -ExclusionPath @({})\r\n", quote_list(&paths)));
        }
        script
            .push_str(&format!("Add-MpPreference -ExclusionProcess @({})\r\n", quote_list(&RECOMMENDED_DEV_PROCESSES)));
    }
    script
}

/// The commands that [`restore_defaults`] runs, one per line.
pub fn build_restore_script(trusted: &[String]) -> String {
    let mut script = String::from(
        "$ErrorActionPreference = 'SilentlyContinue'\r\nSet-MpPreference -ScanAvgCPULoadFactor 50 -ThrottleForScheduledScanOnly $true -DisableCpuThrottleOnIdleScans $true -EnableLowCpuPriority $false\r\n",
    );
    let paths = effective_dev_paths(trusted);
    if !paths.is_empty() {
        script.push_str(&format!("Remove-MpPreference -ExclusionPath @({})\r\n", quote_list(&paths)));
    }
    script
        .push_str(&format!("Remove-MpPreference -ExclusionProcess @({})\r\n", quote_list(&RECOMMENDED_DEV_PROCESSES)));
    script
}

/// Limits the CPU use of Defender scans, and with `include_exclusions` excludes developer tools and folders.
/// Shows the administrator prompt. Only call this when the user asked for it.
pub fn apply_optimization(trusted: &[String], include_exclusions: bool, cpu_percent: i32) -> DefenderActionResult {
    let success = if include_exclusions { "DefApplySuccessFull" } else { "DefApplySuccessCpuOnly" };
    run_script(&build_apply_script(trusted, include_exclusions, cpu_percent), t(success))
}

/// Back to the defaults of Windows, without the exclusions MinimalAD added. Shows the administrator prompt.
pub fn restore_defaults(trusted: &[String]) -> DefenderActionResult {
    run_script(&build_restore_script(trusted), t("DefRestoreSuccess"))
}

/// Reports the settings from inside the elevated process, because exclusions are hidden from everybody else.
fn report_command(file: &Path) -> String {
    format!(
        "try {{ $p = Get-MpPreference; $state = [ordered]@{{ \
         ScanAvgCPULoadFactor = [int]$p.ScanAvgCPULoadFactor; \
         ThrottleForScheduledScanOnly = [bool]$p.ThrottleForScheduledScanOnly; \
         DisableCpuThrottleOnIdleScans = [bool]$p.DisableCpuThrottleOnIdleScans; \
         EnableLowCpuPriority = [bool]$p.EnableLowCpuPriority; \
         ExclusionPath = @($p.ExclusionPath | Where-Object {{ $_ }}); \
         ExclusionProcess = @($p.ExclusionProcess | Where-Object {{ $_ }}) }}; \
         [IO.File]::WriteAllText({}, ($state | ConvertTo-Json -Depth 3)) }} catch {{ }}; exit 0",
        quote(&file.to_string_lossy())
    )
}

/// The commands go on the command line and not through a script file: another program of the user could change such a
/// file while the administrator prompt is open, and would then run with administrator rights.
fn powershell_arguments(script: &str, report: &Path) -> String {
    let commands = script.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("; ");
    let command = format!("{commands}; {}", report_command(report));
    format!("-NoProfile -NonInteractive -WindowStyle Hidden -Command {}", quote_argument(&command))
}

fn run_script(script: &str, success: &str) -> DefenderActionResult {
    use DefenderActionOutcome::*;
    let result = |outcome, message: String, state: Option<DefenderOptimizationState>| DefenderActionResult {
        outcome,
        message,
        updated_state: state.unwrap_or_else(query_current_state),
    };
    let report = std::env::temp_dir().join(format!(
        "minimalad-defender-state-{}-{}.json",
        std::process::id(),
        minimalad_core::time::Ticks::now().0
    ));
    // Kept open without the right to delete or rename it, so that the elevated process writes into this very file.
    let holder = hold_report(&report);
    let Some(powershell) = known_folder(&FOLDERID_System).map(|s| s.join(r"WindowsPowerShell\v1.0\powershell.exe"))
    else {
        return result(Failed, t("SecDefNoPowerShell").into(), None);
    };
    let arguments = powershell_arguments(script, &report);
    let exit_code = if arguments.len() > COMMAND_LIMIT {
        Err(LaunchedNot::Failed(t("SecDefTooLong").into()))
    } else if is_elevated() {
        Command::new(powershell)
            .raw_arg(&arguments)
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map(|s| s.code().unwrap_or(-1) as u32)
            .map_err(|e| LaunchedNot::Failed(e.to_string()))
    } else {
        match run_elevated(&powershell, &arguments, true) {
            Ok(child) => child.wait(u32::MAX).ok_or_else(|| LaunchedNot::Failed(t("SecDefNoPowerShell").into())),
            Err(LaunchError::Declined) => Err(LaunchedNot::Declined),
            Err(e) => Err(LaunchedNot::Failed(e.to_string())),
        }
    };
    let state = holder.ok().and_then(|mut file| read_report(&mut file));
    let _ = std::fs::remove_file(&report);
    match exit_code {
        Ok(0) => result(Applied, success.to_owned(), state),
        Ok(code) => result(Failed, tf!("SecDefExitCodeFmt", code), state),
        Err(LaunchedNot::Declined) => result(Declined, t("SecDefDeclined").into(), None),
        Err(LaunchedNot::Failed(e)) => result(Failed, tf!("SecDefFailedFmt", e), None),
    }
}

/// PowerShell opens the file so that others may only read it, which is all this handle does.
fn hold_report(report: &Path) -> std::io::Result<std::fs::File> {
    drop(OpenOptions::new().write(true).create_new(true).open(report)?);
    OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0).open(report)
}

enum LaunchedNot {
    Declined,
    Failed(String),
}

fn read_report(file: &mut std::fs::File) -> Option<DefenderOptimizationState> {
    let mut text = String::new();
    file.rewind().ok()?;
    file.take(4 * 1024 * 1024).read_to_string(&mut text).ok()?;
    let report: serde_json::Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    let flag = |name: &str| report.get(name).and_then(|v| v.as_bool()).unwrap_or(false);
    let list = |name: &str| -> Vec<String> {
        match report.get(name) {
            Some(serde_json::Value::Array(list)) => list.iter().filter_map(|v| v.as_str()).map(str::to_owned).collect(),
            Some(serde_json::Value::String(one)) => vec![one.clone()],
            _ => Vec::new(),
        }
    };
    Some(DefenderOptimizationState::from_raw(
        report.get("ScanAvgCPULoadFactor").and_then(|v| v.as_i64()).unwrap_or(50) as i32,
        flag("ThrottleForScheduledScanOnly"),
        flag("DisableCpuThrottleOnIdleScans"),
        flag("EnableLowCpuPriority"),
        &list("ExclusionPath"),
        &list("ExclusionProcess"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::test_support::TempFolder;

    #[test]
    fn scripts_change_only_the_documented_settings() {
        let folder = TempFolder::new("defender");
        let dev = folder.path().join("MyVsRepo");
        std::fs::create_dir(&dev).unwrap();
        let trusted = [dev.to_string_lossy().into_owned(), r"C:\".into(), r"C:\does\not\exist".into()];
        let limit = "Set-MpPreference -ScanAvgCPULoadFactor 5 -ThrottleForScheduledScanOnly $false -DisableCpuThrottleOnIdleScans $false -EnableLowCpuPriority $true";

        let cpu_only = build_apply_script(&trusted, false, 5);
        assert!(cpu_only.contains(limit) && !cpu_only.contains("Add-MpPreference"));
        assert!(build_apply_script(&trusted, false, 0).contains("LoadFactor 5 "));

        let full = build_apply_script(&trusted, true, 5);
        assert!(full.contains(limit) && full.contains("Add-MpPreference -ExclusionPath"));
        assert!(full.contains(&trusted[0]) && !full.contains(r"C:\does") && !full.contains("'C:'"));
        for process in RECOMMENDED_DEV_PROCESSES {
            assert!(full.contains(process));
        }
        let restore = build_restore_script(&trusted);
        assert!(restore.contains("Set-MpPreference -ScanAvgCPULoadFactor 50"));
        assert!(restore.contains("Remove-MpPreference -ExclusionProcess"));
        for script in [cpu_only, full, restore] {
            assert!(!script.contains("DisableRealtimeMonitoring"));
        }
    }

    #[test]
    fn names_cannot_leave_their_quotes() {
        assert_eq!(quote("it's"), "'it''s'");
        assert_eq!(quote("a\u{2019}; evil"), "'a\u{2019}\u{2019}; evil'");
    }

    #[test]
    fn hidden_exclusions_are_not_counted() {
        let hidden = ["N/A: Must be an administrator to view exclusions".to_owned()];
        let state = DefenderOptimizationState::from_raw(5, false, false, true, &hidden, &hidden);
        assert!(state.exclusions_require_admin && state.excluded_paths.is_empty());
        assert_eq!(state.matched_dev_process_count, 0);
        assert!(state.is_cpu_limit_optimized() && !state.are_dev_processes_optimized());

        let all: Vec<String> = RECOMMENDED_DEV_PROCESSES.iter().map(|p| p.to_uppercase()).collect();
        let state = DefenderOptimizationState::from_raw(5, false, false, true, &[], &all);
        assert!(state.are_dev_processes_optimized());
        assert!(!state.without_exclusions().are_dev_processes_optimized());
    }

    /// Runs only the part that reports, which reads settings and changes nothing. No elevation.
    #[test]
    fn the_report_of_the_elevated_process_can_be_read() {
        let folder = TempFolder::new("defender-report");
        let report = folder.path().join("it's a \u{2019} report.json");
        let mut holder = hold_report(&report).unwrap();
        let script = "$ErrorActionPreference = 'Stop'\r\n$null = @('it''s', 'x\u{2019}\u{2019}y')\r\n";
        let status = Command::new(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe")
            .raw_arg(powershell_arguments(script, &report))
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(0));
        let state = read_report(&mut holder).expect("no report");
        assert!(state.query_succeeded && state.scan_avg_cpu_load_factor >= 0);
        assert_eq!(state.scan_avg_cpu_load_factor, query_current_state().scan_avg_cpu_load_factor);
    }
}
