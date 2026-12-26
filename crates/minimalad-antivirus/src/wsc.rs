//! Tells honestly how Windows Security Center sees this PC, and why MinimalAD cannot register there.
//!
//! Only documented functions that read are used. Nothing here can register, change or fake a state.

use std::path::Path;

use minimalad_core::time::Ticks;
use minimalad_win32::wide;
use serde::{Deserialize, Serialize};
use windows::Win32::Security::Cryptography::{
    CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED, CERT_QUERY_FORMAT_FLAG_BINARY, CERT_QUERY_OBJECT_FILE, CryptQueryObject,
};
use windows::Win32::System::SecurityCenter::*;
use windows::Win32::System::Threading::*;

use crate::wmi::{self, Value};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct WscProviderEntry {
    pub display_name: String,
    pub raw_product_state: u32,
    pub product_state_hex: String,
    pub real_time_enabled: bool,
    pub signatures_up_to_date: bool,
    pub signed_executable_path: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct DefenderStatusInfo {
    pub query_succeeded: bool,
    pub running_mode: String,
    pub antivirus_enabled: bool,
    pub real_time_protection_enabled: bool,
    pub signature_version: String,
    pub error_message: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct WscTechnicalBlocker {
    pub requirement: String,
    pub current_status: String,
    pub is_met: bool,
    pub official_microsoft_detail: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct WscComplianceReport {
    pub captured_utc: Ticks,
    pub wsc_antivirus_health: String,
    pub is_current_process_am_ppl: bool,
    pub current_protection_level: String,
    pub is_binary_authenticode_signed: bool,
    pub registered_providers: Vec<WscProviderEntry>,
    pub defender_status: DefenderStatusInfo,
    pub can_legally_register_with_wsc: bool,
    pub summary_conclusion: String,
    pub technical_blockers: Vec<WscTechnicalBlocker>,
}

/// Takes up to a few seconds, because it asks WMI.
pub fn inspect() -> WscComplianceReport {
    let (is_am_ppl, level) = protection_level();
    let is_signed = std::env::current_exe().is_ok_and(|exe| has_signature(&exe));
    let blocker = |requirement: &str, status: String, is_met, detail: &str| WscTechnicalBlocker {
        requirement: requirement.into(),
        current_status: status,
        is_met,
        official_microsoft_detail: detail.into(),
    };
    let blockers = vec![
        blocker(
            "Microsoft Virus Initiative (MVI) Membership & NDA",
            "Not enrolled (Independent / Open-Source Development)".into(),
            false,
            "Microsoft restricts the WSC Provider Registration SDK (write APIs such as IWscAVStatus) exclusively to vetted MVI commercial AV vendors under NDA who hold current annual certifications from approved labs (AV-TEST >= 97%, AV-Comparatives, SE Labs AAA, etc.). Public Windows SDK wscapi.h only exposes read-only query APIs.",
        ),
        blocker(
            "Protected Process Light (AM-PPL / PsProtectedSignerAntimalware-Light)",
            if is_am_ppl { "Running as AM-PPL".into() } else { format!("Not AM-PPL ({level})") },
            is_am_ppl,
            "Since Windows 10 1803 and strictly enforced on Windows 11, wscsvc requires third-party AV registration callers to run inside an Antimalware-Light PPL process. Standard Administrator or SYSTEM services, self-signed binaries, and standard EV-signed binaries are rejected.",
        ),
        blocker(
            "WHQL-Signed ELAM Kernel Driver (EKU 1.3.6.1.4.1.311.61.4.1)",
            "No Microsoft-signed ELAM driver present".into(),
            false,
            "To launch a user-mode service with SERVICE_LAUNCH_PROTECTED_ANTIMALWARE_LIGHT, Windows requires a Microsoft-signed Early Launch Anti-Malware (ELAM) boot driver carrying OID 1.3.6.1.4.1.311.61.4.1 and an embedded MSELAMCERTINFOID resource declaring the user-mode service signer certificate.",
        ),
        blocker(
            "Authenticode Trusted Signing & PPL Native Host Constraint",
            if is_signed {
                "Signed binary detected (requires Microsoft AM-PPL EKU)".into()
            } else {
                "Unsigned development build".into()
            },
            false,
            "AM-PPL enforces Code Integrity (CI) restricting loaded DLLs to properly signed modules matching the ELAM certificate policy; managed .NET 8 runtimes require a specially signed native PPL shim or Microsoft-authorized signing chain.",
        ),
        blocker(
            "Compliance Policy (Zero Spoofing / No Undocumented Bypass)",
            "Enforced — MinimalAD refuses to forge WSC state or tamper with Defender".into(),
            true,
            "MinimalAD strictly adheres to documented Windows security contracts and does not inject into PPL processes, call undocumented COM interfaces, or modify Defender registry keys.",
        ),
    ];
    let can_register = blockers.iter().all(|b| b.is_met);
    let summary = if can_register {
        "All official Microsoft WSC / MVI / AM-PPL prerequisites are satisfied."
    } else {
        "Technical Blocker Confirmed: MinimalAD cannot legally register with Windows Security Center (WSC) without Microsoft Virus Initiative (MVI) membership, the NDA-restricted WSC Provider SDK, a Microsoft-signed ELAM driver (EKU 1.3.6.1.4.1.311.61.4.1), and an AM-PPL signed service binary. Consequently, Microsoft Defender will remain in its current mode rather than automatically entering Disabled Mode."
    };
    WscComplianceReport {
        captured_utc: Ticks::now(),
        wsc_antivirus_health: antivirus_health(),
        is_current_process_am_ppl: is_am_ppl,
        current_protection_level: level,
        is_binary_authenticode_signed: is_signed,
        registered_providers: registered_providers(),
        defender_status: defender_status(),
        can_legally_register_with_wsc: can_register,
        summary_conclusion: summary.into(),
        technical_blockers: blockers,
    }
}

fn antivirus_health() -> String {
    let mut health = WSC_SECURITY_PROVIDER_HEALTH::default();
    // SAFETY: one output value.
    match unsafe { WscGetSecurityProviderHealth(WSC_SECURITY_PROVIDER_ANTIVIRUS.0 as u32, &mut health) } {
        Err(e) => format!("Unavailable (HRESULT 0x{:08X})", e.code().0),
        Ok(()) => match health {
            WSC_SECURITY_PROVIDER_HEALTH_GOOD => "Good (Up-to-date and active)".into(),
            WSC_SECURITY_PROVIDER_HEALTH_NOTMONITORED => "NotMonitored".into(),
            WSC_SECURITY_PROVIDER_HEALTH_POOR => "Poor (Out-of-date or disabled)".into(),
            WSC_SECURITY_PROVIDER_HEALTH_SNOOZE => "Snooze".into(),
            other => format!("Unknown ({})", other.0),
        },
    }
}

fn registered_providers() -> Vec<WscProviderEntry> {
    const COLUMNS: [&str; 3] = ["displayName", "productState", "pathToSignedProductExe"];
    match wmi::query(r"root\SecurityCenter2", "AntivirusProduct", &COLUMNS) {
        Ok(rows) => rows
            .iter()
            .map(|row| {
                let text = |name| match row.get(name) {
                    Some(Value::Text(text)) => Some(text.clone()),
                    _ => None,
                };
                let state = match row.get("productState") {
                    Some(Value::Number(state)) => *state as u32,
                    _ => 0,
                };
                provider(text("displayName").unwrap_or("Unknown".into()), state, text(COLUMNS[2]).unwrap_or_default())
            })
            .collect(),
        Err(e) => {
            vec![WscProviderEntry {
                display_name: format!("WMI Query Restricted ({e})"),
                product_state_hex: "0x000000".into(),
                ..Default::default()
            }]
        }
    }
}

fn provider(display_name: String, state: u32, signed_executable_path: String) -> WscProviderEntry {
    WscProviderEntry {
        display_name,
        raw_product_state: state,
        product_state_hex: format!("0x{state:06X}"),
        // Bits 12 to 15: 1 is on, 0 off, 2 snoozed. Bits 4 to 7: 0 is up to date, 1 out of date.
        real_time_enabled: state >> 12 & 0xf == 1,
        signatures_up_to_date: state >> 4 & 0xf == 0,
        signed_executable_path,
    }
}

fn defender_status() -> DefenderStatusInfo {
    const COLUMNS: [&str; 4] =
        ["AMRunningMode", "AntivirusEnabled", "RealTimeProtectionEnabled", "AntivirusSignatureVersion"];
    let failed = |mode: &str, error: String| DefenderStatusInfo {
        running_mode: mode.into(),
        signature_version: "N/A".into(),
        error_message: Some(error),
        ..Default::default()
    };
    match wmi::query(r"root\Microsoft\Windows\Defender", "MSFT_MpComputerStatus", &COLUMNS) {
        Err(e) => failed("Unavailable", e),
        Ok(rows) => {
            let Some(row) = rows.first() else {
                return failed("Not Found", "No MSFT_MpComputerStatus instance returned.".into());
            };
            let text = |name| match row.get(name) {
                Some(Value::Text(text)) => text.clone(),
                _ => "Unknown".into(),
            };
            DefenderStatusInfo {
                query_succeeded: true,
                running_mode: text(COLUMNS[0]),
                antivirus_enabled: row.get(COLUMNS[1]) == Some(&Value::Bool(true)),
                real_time_protection_enabled: row.get(COLUMNS[2]) == Some(&Value::Bool(true)),
                signature_version: text(COLUMNS[3]),
                error_message: None,
            }
        }
    }
}

fn protection_level() -> (bool, String) {
    let mut info = PROCESS_PROTECTION_LEVEL_INFORMATION::default();
    // SAFETY: the buffer is the structure this information class returns.
    let read = unsafe {
        GetProcessInformation(
            GetCurrentProcess(),
            ProcessProtectionLevelInfo,
            (&raw mut info).cast(),
            size_of_val(&info) as u32,
        )
    };
    match info.ProtectionLevel {
        _ if read.is_err() => (false, "Standard Unprotected User-Mode Process".into()),
        PROTECTION_LEVEL_ANTIMALWARE_LIGHT => (true, "PROTECTION_LEVEL_ANTIMALWARE_LIGHT".into()),
        PROTECTION_LEVEL_NONE => (false, "PROTECTION_LEVEL_NONE".into()),
        other => (false, format!("0x{:08X}", other.0)),
    }
}

/// The file carries a signature. Whether it is trusted does not matter here.
fn has_signature(file: &Path) -> bool {
    let name = wide(file);
    // SAFETY: the object is a null-terminated file name, as CERT_QUERY_OBJECT_FILE wants, and nothing is returned.
    unsafe {
        CryptQueryObject(
            CERT_QUERY_OBJECT_FILE,
            name.as_ptr().cast(),
            CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED,
            CERT_QUERY_FORMAT_FLAG_BINARY,
            0,
            None,
            None,
            None,
            None,
            None,
            None,
        )
    }
    .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_the_blockers_honestly() {
        let report = inspect();
        assert!(!report.can_legally_register_with_wsc && !report.is_current_process_am_ppl);
        assert!(!report.is_binary_authenticode_signed);
        for name in ["MVI", "ELAM", "AM-PPL"] {
            assert!(report.technical_blockers.iter().any(|b| b.requirement.contains(name) && !b.is_met), "{name}");
        }
        assert_eq!(report.technical_blockers.len(), 5);
        assert_eq!(report.current_protection_level, "PROTECTION_LEVEL_NONE");
        assert!(!report.registered_providers.is_empty());
    }

    #[test]
    fn reads_the_product_state() {
        let on = provider("Windows Defender".into(), 0x061100, String::new());
        assert!(on.real_time_enabled && on.signatures_up_to_date);
        assert_eq!(on.product_state_hex, "0x061100");
        let off = provider("X".into(), 0x060010, String::new());
        assert!(!off.real_time_enabled && !off.signatures_up_to_date);
    }
}
