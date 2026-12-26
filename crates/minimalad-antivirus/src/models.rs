use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScanVerdict {
    Clean,
    MalwareDetected,
    Skipped,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ScanResult {
    pub file_path: String,
    pub verdict: ScanVerdict,
    pub threat_name: Option<String>,
    pub engine_name: String,
    pub elapsed_ms: f64,
    pub from_cache: bool,
    pub detail: Option<String>,
    pub scanned_utc: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct DirectoryScanSummary {
    pub target_path: String,
    pub total_evaluated: usize,
    pub clean_count: usize,
    pub threat_count: usize,
    pub skipped_count: usize,
    pub cache_hit_count: usize,
    pub elapsed_milliseconds: f64,
    pub threats: Vec<ScanResult>,
    pub sample_results: Vec<ScanResult>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct SignatureDatabaseInfo {
    pub database_version: String,
    pub hash_signature_count: usize,
    pub pattern_signature_count: usize,
    pub cvd_signature_count: usize,
    pub loaded_file_count: usize,
    pub loaded_utc: String,
    pub loaded_files: Vec<String>,
    pub total_signatures: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct SignatureUpdateResult {
    pub succeeded: bool,
    pub source_used: String,
    pub message: String,
    pub database_info: SignatureDatabaseInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct QuarantineItem {
    pub id: String,
    pub original_path: String,
    pub threat_name: String,
    pub original_size: u64,
    pub quarantined_utc: String,
    pub vault_file_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct WscProviderInfo {
    pub display_name: String,
    pub raw_product_state: u32,
    pub product_state_hex: String,
    pub real_time_enabled: bool,
    pub signatures_up_to_date: bool,
    pub signed_executable_path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct DefenderWscStatus {
    pub query_succeeded: bool,
    pub running_mode: String,
    pub antivirus_enabled: bool,
    pub real_time_protection_enabled: bool,
    pub signature_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct WscTechnicalBlocker {
    pub requirement: String,
    pub is_met: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct WscComplianceReport {
    pub wsc_antivirus_health: String,
    pub is_current_process_am_ppl: bool,
    pub current_protection_level: String,
    pub is_binary_authenticode_signed: bool,
    pub registered_providers: Vec<WscProviderInfo>,
    pub defender_status: DefenderWscStatus,
    pub can_legally_register_with_wsc: bool,
    pub blockers: Vec<WscTechnicalBlocker>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct DefenderOptimizationState {
    pub query_succeeded: bool,
    pub scan_avg_cpu_load_factor: i32,
    pub throttle_for_scheduled_scan_only: bool,
    pub disable_cpu_throttle_on_idle_scans: bool,
    pub enable_low_cpu_priority: bool,
    pub exclusions_require_admin: bool,
    pub excluded_paths: Vec<String>,
    pub excluded_processes: Vec<String>,
    pub matched_dev_process_count: usize,
    pub is_cpu_limit_optimized: bool,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ServiceTelemetrySnapshot {
    pub service_connected: bool,
    pub real_time_protection_running: bool,
    pub active_engine: String,
    pub external_clam_av_available: bool,
    pub database_info: SignatureDatabaseInfo,
    pub total_files_scanned: u64,
    pub total_threats_detected: u64,
    pub total_dev_optimization_skipped: u64,
    pub scan_cache_count: usize,
    pub scan_cache_hits: u64,
    pub scan_cache_misses: u64,
    pub quarantine_count: usize,
    pub service_cpu_percent: f64,
    pub service_working_set_mb: f64,
    pub service_private_memory_mb: f64,
    pub active_watched_directories: usize,
    pub recent_events: Vec<ScanResult>,
}
