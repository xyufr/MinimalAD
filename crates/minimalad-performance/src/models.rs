use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DefenderRunningMode {
    #[default]
    Unknown,
    Active,
    Passive,
    Disabled,
}

impl DefenderRunningMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "Unknown",
            Self::Active => "Active",
            Self::Passive => "Passive",
            Self::Disabled => "Disabled",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ProcessUsage {
    pub pid: u32,
    pub name: String,
    pub cpu_percent: f64,
    pub working_set_mb: f64,
    pub io_bytes_per_sec: f64,
    pub is_dev_tool: bool,
    pub is_defender: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct PerfSnapshot {
    pub timestamp_unix_ms: i64,
    pub cpu_percent: f64,
    pub cpu_frequency_mhz: f64,
    pub cpu_temperature_c: Option<f64>,
    pub per_core_cpu: Vec<f32>,

    pub ram_percent: f64,
    pub ram_used_gb: f64,
    pub ram_total_gb: f64,

    pub gpu_name: Option<String>,
    pub gpu_percent: Option<f64>,
    pub gpu_temperature_c: Option<f64>,
    pub gpu_vram_percent: Option<f64>,
    pub gpu_vram_used_mb: Option<f64>,
    pub gpu_vram_total_mb: Option<f64>,

    pub disk_read_bytes_per_sec: f64,
    pub disk_write_bytes_per_sec: f64,
    pub ssd_temperature_c: Option<f64>,

    pub net_download_bytes_per_sec: f64,
    pub net_upload_bytes_per_sec: f64,

    pub defender_process_found: bool,
    pub defender_cpu_percent: f64,
    pub defender_memory_mb: f64,
    pub defender_io_read_bytes_per_sec: f64,
    pub defender_io_write_bytes_per_sec: f64,
    pub defender_mode: DefenderRunningMode,
    pub defender_rtp_enabled: bool,
    pub defender_24h_avg_cpu: f64,
    pub defender_24h_peak_cpu: f64,

    pub minimalad_cpu_percent: f64,
    pub minimalad_memory_mb: f64,
    pub minimalad_ui_memory_mb: f64,
    pub minimalad_service_memory_mb: f64,

    pub top_cpu_processes: Vec<ProcessUsage>,
    pub top_memory_processes: Vec<ProcessUsage>,
    pub top_disk_processes: Vec<ProcessUsage>,

    pub sampling_duration_us: u64,
}

/// Compact 48-byte `Copy` history sample stored in fixed zero-GC ring buffers.
#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
pub struct PerfHistoryPoint {
    pub timestamp_unix_secs: i64,
    pub cpu_percent: f32,
    pub ram_percent: f32,
    pub gpu_percent: f32, // < 0.0 means N/A
    pub defender_cpu_percent: f32,
    pub minimalad_cpu_percent: f32,
    pub disk_read_mbps: f32,
    pub disk_write_mbps: f32,
    pub net_down_kbps: f32,
    pub net_up_kbps: f32,
    pub _pad: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryRange {
    Seconds60,
    Minutes5,
    Minutes30,
    Hours24,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct DefenderSpikeIncident {
    pub started_utc: String,
    pub ended_utc: String,
    pub duration_seconds: f64,
    pub peak_cpu_percent: f64,
    pub avg_cpu_percent: f64,
    pub top_processes: Vec<String>,
    pub correlated_dev_processes: Vec<String>,
}

/// Self-monitoring metrics displayed in the optional Developer Performance Overlay (Section 9).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DevOverlayMetrics {
    pub timestamp_utc: String,
    pub process_cpu_percent: f64,
    pub private_bytes: u64,
    pub working_set_bytes: u64,
    pub private_working_set_bytes: u64,
    pub peak_memory_bytes: u64,
    pub thread_count: u32,
    pub handle_count: u32,
    pub gdi_objects: u32,
    pub user_objects: u32,
    pub gpu_memory_mb: Option<f64>,
    pub fps: f32,
    pub frame_time_ms: f64,
    pub render_time_ms: f64,
    pub cpu_sampling_time_ms: f64,
    pub disk_io_bytes_per_sec: f64,
    pub allocation_rate_kb_per_sec: f64,
    pub startup_time_ms: f64,
    pub ipc_latency_ms: f64,
    pub active_workers: u32,
}

impl DevOverlayMetrics {
    pub fn csv_header() -> &'static str {
        "TimestampUtc,ProcessCpuPct,PrivateMB,WorkingSetMB,PrivateWsMB,PeakMemMB,Threads,Handles,GdiObjects,UserObjects,GpuMemMB,Fps,FrameTimeMs,RenderTimeMs,SamplingTimeMs,DiskIoKBps,AllocRateKBps,StartupMs,IpcLatencyMs,ActiveWorkers"
    }

    pub fn to_csv_row(&self) -> String {
        let mb = 1024.0 * 1024.0;
        let gpu = self
            .gpu_memory_mb
            .map(|v| format!("{v:.2}"))
            .unwrap_or_else(|| "N/A".to_string());
        format!(
            "{},{:.3},{:.2},{:.2},{:.2},{:.2},{},{},{},{},{},{:.1},{:.3},{:.3},{:.3},{:.2},{:.2},{:.2},{:.3},{}",
            self.timestamp_utc,
            self.process_cpu_percent,
            self.private_bytes as f64 / mb,
            self.working_set_bytes as f64 / mb,
            self.private_working_set_bytes as f64 / mb,
            self.peak_memory_bytes as f64 / mb,
            self.thread_count,
            self.handle_count,
            self.gdi_objects,
            self.user_objects,
            gpu,
            self.fps,
            self.frame_time_ms,
            self.render_time_ms,
            self.cpu_sampling_time_ms,
            self.disk_io_bytes_per_sec / 1024.0,
            self.allocation_rate_kb_per_sec,
            self.startup_time_ms,
            self.ipc_latency_ms,
            self.active_workers,
        )
    }
}
