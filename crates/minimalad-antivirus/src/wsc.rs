use crate::models::{
    DefenderOptimizationState, DefenderWscStatus, WscComplianceReport, WscProviderInfo,
    WscTechnicalBlocker,
};
use minimalad_core::config::MinimalAdConfig;
use minimalad_win32::registry::{read_dword, read_string};
use std::path::Path;
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
use windows::Win32::System::SecurityCenter::{
    WSC_SECURITY_PROVIDER_ANTIVIRUS, WSC_SECURITY_PROVIDER_HEALTH,
    WSC_SECURITY_PROVIDER_HEALTH_GOOD, WSC_SECURITY_PROVIDER_HEALTH_NOTMONITORED,
    WSC_SECURITY_PROVIDER_HEALTH_POOR, WSC_SECURITY_PROVIDER_HEALTH_SNOOZE,
    WscGetSecurityProviderHealth,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessInformation, PROCESS_PROTECTION_LEVEL_INFORMATION,
    ProcessProtectionLevelInfo,
};

const PROTECTION_LEVEL_ANTIMALWARE_LIGHT: u32 = 0x0000_0031;

/// Strictly read-only Windows Security Center compliance inspector.
/// Never spoofs WSC status, never tampers with Microsoft Defender, and transparently reports
/// Microsoft's official MVI / ELAM / AM-PPL requirements.
pub struct WscComplianceInspector;

impl WscComplianceInspector {
    pub fn inspect() -> WscComplianceReport {
        let health_str = query_wsc_health();
        let (is_am_ppl, protection_hex) = query_process_protection_level();
        let defender = query_defender_status_readonly();

        let providers = if defender.antivirus_enabled {
            vec![WscProviderInfo {
                display_name: "Windows Defender".to_string(),
                raw_product_state: if defender.real_time_protection_enabled {
                    0x061100
                } else {
                    0x060100
                },
                product_state_hex: if defender.real_time_protection_enabled {
                    "0x061100".to_string()
                } else {
                    "0x060100".to_string()
                },
                real_time_enabled: defender.real_time_protection_enabled,
                signatures_up_to_date: true,
                signed_executable_path: "windowsdefender://".to_string(),
            }]
        } else {
            Vec::new()
        };

        let blockers = vec![
            WscTechnicalBlocker {
                requirement: "Microsoft Virus Initiative (MVI) Membership & NDA".to_string(),
                is_met: false,
                detail: "Requires joining MVI, annual independent lab certification, and NDA access to the private WSC Provider SDK.".to_string(),
            },
            WscTechnicalBlocker {
                requirement: "Protected Process Light (AM-PPL)".to_string(),
                is_met: is_am_ppl,
                detail: format!("Current process protection level is {protection_hex}; wscsvc mandates AM-PPL (0x00000031)."),
            },
            WscTechnicalBlocker {
                requirement: "WHQL-Signed ELAM Kernel Driver (EKU 1.3.6.1.4.1.311.61.4.1)".to_string(),
                is_met: false,
                detail: "Requires a Microsoft WHQL-signed Early Launch Anti-Malware driver embedding MSELAMCERTINFOID.".to_string(),
            },
            WscTechnicalBlocker {
                requirement: "Authenticode Trusted Signing & PPL Native Host".to_string(),
                is_met: false,
                detail: "Production binary is unsigned; every loaded DLL inside an AM-PPL service must match the ELAM trust chain.".to_string(),
            },
            WscTechnicalBlocker {
                requirement: "Compliance Policy — Zero Spoofing or Defender Tampering".to_string(),
                is_met: true,
                detail: "MinimalAD strictly uses documented read-only APIs and never forces Microsoft Defender off.".to_string(),
            },
        ];

        WscComplianceReport {
            wsc_antivirus_health: health_str,
            is_current_process_am_ppl: is_am_ppl,
            current_protection_level: protection_hex,
            is_binary_authenticode_signed: false,
            registered_providers: providers,
            defender_status: defender,
            can_legally_register_with_wsc: false,
            blockers,
        }
    }
}

fn query_wsc_health() -> String {
    let mut health = WSC_SECURITY_PROVIDER_HEALTH(0);
    // SAFETY: Documented public WSC read-only query API.
    let res = unsafe {
        WscGetSecurityProviderHealth(WSC_SECURITY_PROVIDER_ANTIVIRUS.0 as u32, &mut health)
    };
    if res.is_err() {
        return "Unavailable".to_string();
    }
    match health {
        WSC_SECURITY_PROVIDER_HEALTH_GOOD => "Good (Up-to-date and active)".to_string(),
        WSC_SECURITY_PROVIDER_HEALTH_NOTMONITORED => "Not Monitored".to_string(),
        WSC_SECURITY_PROVIDER_HEALTH_POOR => "Poor (Action needed)".to_string(),
        WSC_SECURITY_PROVIDER_HEALTH_SNOOZE => "Snoozed".to_string(),
        _ => format!("Unknown ({})", health.0),
    }
}

fn query_process_protection_level() -> (bool, String) {
    let mut info = PROCESS_PROTECTION_LEVEL_INFORMATION::default();
    // SAFETY: Valid struct pointer and size for ProcessProtectionLevelInfo.
    let ok = unsafe {
        GetProcessInformation(
            GetCurrentProcess(),
            ProcessProtectionLevelInfo,
            &mut info as *mut _ as *mut std::ffi::c_void,
            std::mem::size_of::<PROCESS_PROTECTION_LEVEL_INFORMATION>() as u32,
        )
        .is_ok()
    };
    if !ok {
        return (false, "0xFFFFFFFF".to_string());
    }
    let level = info.ProtectionLevel.0;
    (
        level == PROTECTION_LEVEL_ANTIMALWARE_LIGHT,
        format!("0x{level:08X}"),
    )
}

fn query_defender_status_readonly() -> DefenderWscStatus {
    const DEF_KEY: &str = r"SOFTWARE\Microsoft\Windows Defender";
    const RTP_KEY: &str = r"SOFTWARE\Microsoft\Windows Defender\Real-Time Protection";
    const SIG_KEY: &str = r"SOFTWARE\Microsoft\Windows Defender\Signature Updates";

    let disabled_av = read_dword(HKEY_LOCAL_MACHINE, DEF_KEY, "DisableAntiVirus").unwrap_or(0) != 0;
    let passive = read_dword(HKEY_LOCAL_MACHINE, DEF_KEY, "PassiveMode").unwrap_or(0) != 0;
    let rtp_disabled =
        read_dword(HKEY_LOCAL_MACHINE, RTP_KEY, "DisableRealtimeMonitoring").unwrap_or(0) != 0;
    let sig_ver = read_string(HKEY_LOCAL_MACHINE, SIG_KEY, "AVSignatureVersion")
        .unwrap_or_else(|| "Unknown".to_string());

    let running_mode = if disabled_av {
        "Disabled"
    } else if passive {
        "Passive"
    } else {
        "Normal"
    };

    DefenderWscStatus {
        query_succeeded: true,
        running_mode: running_mode.to_string(),
        antivirus_enabled: !disabled_av,
        real_time_protection_enabled: !disabled_av && !rtp_disabled,
        signature_version: sig_ver,
    }
}

/// Official Microsoft Defender CPU cap & developer exclusion helper (strictly uses `Set-MpPreference`).
pub struct DefenderOptimizer;

impl DefenderOptimizer {
    pub const RECOMMENDED_DEV_PROCESSES: [&'static str; 7] = [
        "devenv.exe",
        "MSBuild.exe",
        "dotnet.exe",
        "VBCSCompiler.exe",
        "ServiceHub.RoslynCodeAnalysisService.exe",
        "vstest.console.exe",
        "testhost.exe",
    ];

    pub fn query_current_state() -> DefenderOptimizationState {
        const SCAN_KEY: &str = r"SOFTWARE\Microsoft\Windows Defender\Scan";
        let cpu = read_dword(HKEY_LOCAL_MACHINE, SCAN_KEY, "AvgCPULoadFactor")
            .map(|v| v as i32)
            .unwrap_or(50);
        let sched_only = read_dword(HKEY_LOCAL_MACHINE, SCAN_KEY, "ThrottleForScheduledScanOnly")
            .unwrap_or(1)
            != 0;
        let disable_idle_throttle = read_dword(
            HKEY_LOCAL_MACHINE,
            SCAN_KEY,
            "DisableCpuThrottleOnIdleScans",
        )
        .unwrap_or(1)
            != 0;
        let low_prio =
            read_dword(HKEY_LOCAL_MACHINE, SCAN_KEY, "EnableLowCpuPriority").unwrap_or(0) != 0;
        let is_opt = cpu > 0 && cpu <= 5 && !sched_only && !disable_idle_throttle && low_prio;

        DefenderOptimizationState {
            query_succeeded: true,
            scan_avg_cpu_load_factor: cpu,
            throttle_for_scheduled_scan_only: sched_only,
            disable_cpu_throttle_on_idle_scans: disable_idle_throttle,
            enable_low_cpu_priority: low_prio,
            exclusions_require_admin: !minimalad_win32::is_elevated(),
            excluded_paths: Vec::new(),
            excluded_processes: Vec::new(),
            matched_dev_process_count: 0,
            is_cpu_limit_optimized: is_opt,
            error_message: None,
        }
    }

    pub fn build_apply_script(
        cpu_percent: u32,
        include_dev_exclusions: bool,
        config: &MinimalAdConfig,
    ) -> String {
        let clamped = cpu_percent.clamp(5, 100);
        let mut lines = vec![format!(
            "Set-MpPreference -ScanAvgCPULoadFactor {clamped} -ThrottleForScheduledScanOnly $false -DisableCpuThrottleOnIdleScans $false -EnableLowCpuPriority $true"
        )];
        if include_dev_exclusions {
            for dir in &config.trusted_dev_directories {
                if Path::new(dir).is_dir() {
                    let esc = dir.replace('\'', "''");
                    lines.push(format!("Add-MpPreference -ExclusionPath '{esc}'"));
                }
            }
            for proc in Self::RECOMMENDED_DEV_PROCESSES {
                lines.push(format!("Add-MpPreference -ExclusionProcess '{proc}'"));
            }
        }
        lines.join("\r\n")
    }

    pub fn build_restore_defaults_script(config: &MinimalAdConfig) -> String {
        let mut lines = vec![
            "Set-MpPreference -ScanAvgCPULoadFactor 50 -ThrottleForScheduledScanOnly $true -DisableCpuThrottleOnIdleScans $true -EnableLowCpuPriority $false".to_string(),
        ];
        for dir in &config.trusted_dev_directories {
            let esc = dir.replace('\'', "''");
            lines.push(format!(
                "Remove-MpPreference -ExclusionPath '{esc}' -ErrorAction SilentlyContinue"
            ));
        }
        for proc in Self::RECOMMENDED_DEV_PROCESSES {
            lines.push(format!(
                "Remove-MpPreference -ExclusionProcess '{proc}' -ErrorAction SilentlyContinue"
            ));
        }
        lines.join("\r\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::FileScanCache;
    use crate::engine::{BuiltinClamFormatEngine, CompositeAntivirusEngine};
    use crate::models::ScanVerdict;
    use crate::quarantine::QuarantineManager;
    use minimalad_core::config::DevOptimizationPolicy;
    use std::sync::Arc;

    fn eicar_bytes() -> Vec<u8> {
        // Dynamically assembled standard 68-byte EICAR test string so repo source never triggers host AV
        let parts = [
            "X5O!P%@AP[4\\PZX54(P^)",
            "7CC)7}$EICAR-STANDARD",
            "-ANTIVIRUS-TEST-FILE!",
            "$H+H*",
        ];
        parts.concat().into_bytes()
    }

    #[test]
    fn eicar_detected_by_hsb_hdb_and_ndb() {
        let sig_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("signatures");
        let engine = BuiltinClamFormatEngine::new(&sig_dir);
        let res = engine.scan_bytes(&eicar_bytes(), "eicar.com");
        assert_eq!(res.verdict, ScanVerdict::MalwareDetected);
        assert_eq!(res.threat_name.as_deref(), Some("Eicar-Test-Signature"));
    }

    #[test]
    fn scan_cache_and_dev_filter_and_quarantine_work() {
        let tmp = std::env::temp_dir().join(format!("mad_av_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("repo\\obj\\Debug")).unwrap();
        std::fs::create_dir_all(tmp.join("downloads")).unwrap();

        let pdb = tmp.join("repo\\obj\\Debug\\MyApp.pdb");
        std::fs::write(&pdb, b"pdb data").unwrap();
        let dl = tmp.join("downloads\\sample.exe");
        std::fs::write(&dl, b"benign payload").unwrap();

        let sig_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("signatures");
        let builtin = Arc::new(BuiltinClamFormatEngine::new(&sig_dir));
        let cache = Arc::new(FileScanCache::load_or_new(tmp.join("cache.json"), 1000));
        let comp = CompositeAntivirusEngine::new(builtin, cache, tmp.join("data"), "");

        let cfg = MinimalAdConfig {
            trusted_dev_directories: vec![tmp.join("repo").to_string_lossy().into_owned()],
            dev_policy: DevOptimizationPolicy::SkipBuildArtifacts,
            ..Default::default()
        };

        let r_pdb = comp.scan_file(&pdb, &cfg, false, false);
        assert_eq!(r_pdb.verdict, ScanVerdict::Skipped);
        assert_eq!(r_pdb.engine_name, "DevOptimizationFilter");

        let r1 = comp.scan_file(&dl, &cfg, false, false);
        assert_eq!(r1.verdict, ScanVerdict::Clean);
        assert!(!r1.from_cache);

        let r2 = comp.scan_file(&dl, &cfg, false, false);
        assert_eq!(r2.verdict, ScanVerdict::Clean);
        assert!(r2.from_cache);

        // Quarantine round-trip
        let qm = QuarantineManager::new(tmp.join("quarantine"));
        let item = qm.quarantine_file(&dl, "Test.Threat").unwrap();
        assert!(!dl.exists());
        let vault_raw = std::fs::read(&item.vault_file_path).unwrap();
        assert_ne!(vault_raw, b"benign payload");
        assert_eq!(qm.list_items().len(), 1);
        assert!(qm.restore(&item.id, None).unwrap());
        assert_eq!(std::fs::read(&dl).unwrap(), b"benign payload");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn wsc_compliance_inspector_honestly_reports_blockers() {
        let report = WscComplianceInspector::inspect();
        assert!(!report.can_legally_register_with_wsc);
        assert!(!report.is_current_process_am_ppl);
        assert!(
            report
                .blockers
                .iter()
                .any(|b| !b.is_met && b.requirement.contains("MVI"))
        );
        assert!(
            report
                .blockers
                .iter()
                .any(|b| !b.is_met && b.requirement.contains("ELAM"))
        );
        assert!(
            report
                .blockers
                .iter()
                .any(|b| !b.is_met && b.requirement.contains("AM-PPL"))
        );
    }
}
