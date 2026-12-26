use std::sync::Arc;

use minimalad_core::time::Ticks;
use serde::{Deserialize, Serialize, Serializer};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HistoryRange {
    #[default]
    Seconds60,
    Minutes5,
    Minutes30,
    Hours24,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub enum DefenderMode {
    #[default]
    Unknown,
    Active,
    Passive,
    Disabled,
}

/// One stored sample. A negative value means "not measured".
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HistoryPoint {
    pub time: Ticks,
    pub cpu: f32,
    pub ram: f32,
    pub gpu: f32,
    pub defender_cpu: f32,
    pub minimalad_cpu: f32,
    pub disk_read_mb: f32,
    pub disk_write_mb: f32,
    pub net_down_kb: f32,
    pub net_up_kb: f32,
}

pub(crate) const HISTORY_FIELDS: usize = 9;

impl HistoryPoint {
    /// Values in the column order of the CSV export.
    pub(crate) fn values(&self) -> [f32; HISTORY_FIELDS] {
        [
            self.cpu,
            self.ram,
            self.gpu,
            self.defender_cpu,
            self.minimalad_cpu,
            self.disk_read_mb,
            self.disk_write_mb,
            self.net_down_kb,
            self.net_up_kb,
        ]
    }

    pub(crate) fn from_values(time: Ticks, v: [f32; HISTORY_FIELDS]) -> Self {
        let [cpu, ram, gpu, defender_cpu, minimalad_cpu, disk_read_mb, disk_write_mb, net_down_kb, net_up_kb] = v;
        Self { time, cpu, ram, gpu, defender_cpu, minimalad_cpu, disk_read_mb, disk_write_mb, net_down_kb, net_up_kb }
    }
}

/// CPU in percent of the whole PC, memory as the private working set that Task Manager shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct ProcessUse {
    pub cpu_percent: f64,
    pub memory_mb: f64,
    pub read_bytes_per_second: f64,
    pub write_bytes_per_second: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ProcessEntry {
    pub pid: u32,
    pub name: String,
    #[serde(flatten)]
    pub usage: ProcessUse,
    pub is_dev_tool: bool,
}

impl ProcessEntry {
    pub fn disk_bytes_per_second(&self) -> f64 {
        self.usage.read_bytes_per_second + self.usage.write_bytes_per_second
    }
}

/// `None` and empty lists mean "not measured", which the UI shows as N/A.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Snapshot {
    pub time: Ticks,

    pub cpu_percent: f64,
    pub cpu_mhz: Option<f64>,
    pub cpu_temperature: Option<f64>,
    pub cores: Vec<f32>,

    pub ram_percent: f64,
    pub ram_used_gb: f64,
    pub ram_total_gb: f64,

    #[serde(serialize_with = "shared_text")]
    pub gpu_name: Option<Arc<str>>,
    /// The busiest engine of any adapter, like the header of Task Manager's process list.
    pub gpu_percent: Option<f64>,
    pub gpu_temperature: Option<f64>,
    pub gpu_memory_percent: Option<f64>,
    pub gpu_memory_used_mb: Option<f64>,
    pub gpu_memory_total_mb: Option<f64>,

    pub disk_read_bytes_per_second: Option<f64>,
    pub disk_write_bytes_per_second: Option<f64>,
    /// Temperature of the drive Windows is installed on.
    pub system_drive_temperature: Option<f64>,

    pub net_down_bytes_per_second: Option<f64>,
    pub net_up_bytes_per_second: Option<f64>,

    /// MsMpEng.exe, `None` when it is not running.
    pub defender: Option<ProcessUse>,
    pub defender_average_24h: f64,
    pub defender_peak_24h: f64,
    pub defender_mode: DefenderMode,
    pub defender_real_time: Option<bool>,

    pub minimalad_ui: Option<ProcessUse>,
    pub minimalad_service: Option<ProcessUse>,

    /// Filled while the detail panel is open or Defender is busy.
    pub top_cpu: Vec<ProcessEntry>,
    pub top_memory: Vec<ProcessEntry>,
    pub top_disk: Vec<ProcessEntry>,
}

impl Snapshot {
    pub fn defender_cpu(&self) -> f64 {
        self.defender.map_or(0.0, |d| d.cpu_percent)
    }

    /// UI and service together.
    pub fn minimalad_cpu(&self) -> f64 {
        [self.minimalad_ui, self.minimalad_service].iter().flatten().map(|p| p.cpu_percent).sum()
    }

    pub fn minimalad_memory_mb(&self) -> f64 {
        [self.minimalad_ui, self.minimalad_service].iter().flatten().map(|p| p.memory_mb).sum()
    }

    pub fn history_point(&self) -> HistoryPoint {
        let scaled = |value: Option<f64>, unit: f64| value.map_or(-1.0, |v| (v / unit) as f32);
        const KB: f64 = 1024.0;
        HistoryPoint {
            time: self.time,
            cpu: self.cpu_percent as f32,
            ram: self.ram_percent as f32,
            gpu: scaled(self.gpu_percent, 1.0),
            defender_cpu: self.defender_cpu() as f32,
            minimalad_cpu: self.minimalad_cpu() as f32,
            disk_read_mb: scaled(self.disk_read_bytes_per_second, KB * KB),
            disk_write_mb: scaled(self.disk_write_bytes_per_second, KB * KB),
            net_down_kb: scaled(self.net_down_bytes_per_second, KB),
            net_up_kb: scaled(self.net_up_bytes_per_second, KB),
        }
    }
}

/// One line of `defender-spikes.jsonl`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct SpikeIncident {
    pub started_utc: Ticks,
    pub ended_utc: Ticks,
    #[serde(serialize_with = "dotnet_number")]
    pub duration_seconds: f64,
    #[serde(serialize_with = "dotnet_number")]
    pub peak_cpu_percent: f64,
    #[serde(serialize_with = "dotnet_number")]
    pub avg_cpu_percent: f64,
    #[serde(default)]
    pub top_processes: Vec<String>,
    #[serde(default)]
    pub correlated_dev_processes: Vec<String>,
}

fn shared_text<S: Serializer>(text: &Option<Arc<str>>, serializer: S) -> Result<S::Ok, S::Error> {
    text.as_deref().serialize(serializer)
}

/// .NET writes 10, not 10.0.
fn dotnet_number<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        serializer.serialize_i64(*value as i64)
    } else {
        serializer.serialize_f64(*value)
    }
}

pub(crate) fn round_to(value: f64, decimals: i32) -> f64 {
    let scale = 10f64.powi(decimals);
    (value * scale).round() / scale
}
