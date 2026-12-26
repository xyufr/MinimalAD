//! Messages. The payload of a response is JSON inside a JSON text.

use std::path::Path;

use minimalad_core::paths;
use serde::{Deserialize, Serialize};

pub use minimalad_antivirus::defender::DefenderOptimizationState;
pub use minimalad_antivirus::models::{
    DirectoryScanSummary, ScanResult, ScanVerdict, ServiceTelemetrySnapshot, SignatureDatabaseInfo,
    SignatureUpdateResult,
};
pub use minimalad_antivirus::quarantine::QuarantineItem;
pub use minimalad_antivirus::wsc::WscComplianceReport;

const PIPE_NAME: &str = "MinimalAD.Service.Ipc.v1";

/// Name of the pipe, without `\\.\pipe\`. With a redirected data folder it is another one, so that tests and
/// portable copies never talk to the installed service.
pub fn pipe_name() -> String {
    if paths::is_redirected() { pipe_name_for(&paths::data_root()) } else { PIPE_NAME.to_owned() }
}

pub fn pipe_name_for(data_root: &Path) -> String {
    let full = std::path::absolute(data_root).unwrap_or_else(|_| data_root.to_owned());
    let text = full.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase();
    // FNV-1a. The name only has to differ between folders.
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    format!("{PIPE_NAME}.{hash:016x}")
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct IpcRequest {
    pub action: String,
    pub target_path: Option<String>,
    pub payload_json: Option<String>,
}

impl IpcRequest {
    pub fn new(action: &str) -> Self {
        Self { action: action.to_owned(), ..Self::default() }
    }

    pub fn target(mut self, target: impl Into<String>) -> Self {
        self.target_path = Some(target.into());
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct IpcResponse {
    pub success: bool,
    pub error_message: Option<String>,
    pub payload_json: Option<String>,
}

impl IpcResponse {
    pub fn ok(payload: &impl Serialize) -> Self {
        match serde_json::to_string(payload) {
            Ok(json) => Self { success: true, error_message: None, payload_json: Some(json) },
            Err(e) => Self::error(e.to_string()),
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self { success: false, error_message: Some(message.into()), payload_json: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Written by System.Text.Json from the C# records.
    const TELEMETRY: &str = r#"{"ServiceConnected":true,"RealTimeProtectionRunning":true,"ActiveEngine":"E","ExternalClamAvAvailable":false,"DatabaseInfo":{"DatabaseVersion":"v","HashSignatureCount":1,"PatternSignatureCount":2,"CvdSignatureCount":3,"LoadedFileCount":4,"LoadedUtc":"2026-12-22T09:23:24.5+00:00","LoadedFiles":["f"],"TotalSignatures":6},"TotalFilesScanned":1,"TotalThreatsDetected":2,"TotalDevOptimizationSkipped":3,"ScanCacheCount":4,"ScanCacheHits":5,"ScanCacheMisses":6,"QuarantineCount":7,"ServiceCpuPercent":0.125,"ServiceWorkingSetMb":20,"ServicePrivateMemoryMb":30.5,"ActiveWatchedDirectories":["d"],"RecentEvents":[]}"#;
    const DEFENDER: &str = r#"{"QuerySucceeded":true,"ScanAvgCpuLoadFactor":5,"ThrottleForScheduledScanOnly":false,"DisableCpuThrottleOnIdleScans":false,"EnableLowCpuPriority":true,"ExcludedPaths":["p"],"ExcludedProcesses":["devenv.exe"],"MatchedDevProcessCount":1,"TotalRecommendedDevProcesses":7,"ErrorMessage":null,"ExclusionsRequireAdmin":false,"IsCpuLimitOptimized":true,"AreDevProcessesOptimized":false}"#;
    const WSC: &str = r#"{"CapturedUtc":"2026-12-22T09:23:24.5+00:00","WscAntivirusHealth":"h","IsCurrentProcessAmPpl":false,"CurrentProtectionLevel":"l","IsBinaryAuthenticodeSigned":true,"RegisteredProviders":[{"DisplayName":"d","RawProductState":1,"ProductStateHex":"0x1","RealTimeEnabled":true,"SignaturesUpToDate":false,"SignedExecutablePath":"e"}],"DefenderStatus":{"QuerySucceeded":true,"RunningMode":"m","AntivirusEnabled":true,"RealTimeProtectionEnabled":true,"SignatureVersion":"s","ErrorMessage":null},"CanLegallyRegisterWithWsc":false,"SummaryConclusion":"c","TechnicalBlockers":[{"Requirement":"r","CurrentStatus":"c","IsMet":true,"OfficialMicrosoftDetail":"d"}]}"#;
    const SUMMARY: &str = r#"{"TargetPath":"p","TotalEvaluated":1,"CleanCount":2,"ThreatCount":3,"SkippedCount":4,"CacheHitCount":5,"ElapsedMilliseconds":6.25,"Threats":[],"SampleResults":[]}"#;

    /// Every name C# writes must be read, and every name but the computed ones written again.
    fn same_names<T: Serialize + serde::de::DeserializeOwned>(json: &str, computed: &[&str]) -> T {
        fn names(value: &serde_json::Value, out: &mut Vec<String>) {
            match value {
                serde_json::Value::Object(o) => o.iter().for_each(|(k, v)| {
                    out.push(k.clone());
                    names(v, out);
                }),
                serde_json::Value::Array(a) => a.iter().for_each(|v| names(v, out)),
                _ => {}
            }
        }
        let value: T = serde_json::from_str(json).unwrap();
        let (mut expected, mut written) = (Vec::new(), Vec::new());
        names(&serde_json::from_str(json).unwrap(), &mut expected);
        names(&serde_json::to_value(&value).unwrap(), &mut written);
        expected.retain(|n| !computed.contains(&n.as_str()));
        expected.sort();
        written.sort();
        assert_eq!(written, expected);
        value
    }

    #[test]
    fn records_have_the_names_of_the_csharp_version() {
        let telemetry: ServiceTelemetrySnapshot = same_names(TELEMETRY, &["TotalSignatures"]);
        assert_eq!((telemetry.quarantine_count, telemetry.service_working_set_mb), (7, 20.0));
        assert_eq!(telemetry.database_info.total_signatures(), 6);
        let defender: DefenderOptimizationState =
            same_names(DEFENDER, &["IsCpuLimitOptimized", "AreDevProcessesOptimized"]);
        assert!(defender.is_cpu_limit_optimized() && !defender.are_dev_processes_optimized());
        let report: WscComplianceReport = same_names(WSC, &[]);
        assert_eq!(report.registered_providers[0].raw_product_state, 1);
        same_names::<DirectoryScanSummary>(SUMMARY, &[]);
        same_names::<IpcRequest>(r#"{"Action":"ScanFile","TargetPath":"C:\\x","PayloadJson":null}"#, &[]);
        same_names::<SignatureUpdateResult>(
            r#"{"Success":true,"Message":"m","NewDatabaseVersion":"v","TotalSignatures":5,"SourceUsed":"s"}"#,
            &[],
        );
    }

    #[test]
    fn redirected_folders_have_their_own_pipe() {
        let one = pipe_name_for(Path::new(r"C:\Temp\A"));
        assert_eq!(one, pipe_name_for(Path::new(r"c:\temp\a\")));
        assert_ne!(one, pipe_name_for(Path::new(r"C:\Temp\B")));
        assert!(one.starts_with(PIPE_NAME) && one != PIPE_NAME);
    }
}
