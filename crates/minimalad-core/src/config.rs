//! `config.json`, in the format of the C# version. Unknown settings are kept, so both versions can share a file.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EngineBackendMode {
    #[default]
    Auto,
    BuiltinLightweight,
    ClamAvExternal,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DevOptimizationPolicy {
    /// In trusted developer folders, skip build output such as bin, obj and .pdb. Manual scans still scan it.
    #[default]
    SkipBuildArtifacts,
    /// No real-time scans in trusted developer folders at all.
    SkipAllRealTimeInTrustedDirs,
    Disabled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PerfMetricKind {
    Cpu,
    Ram,
    Gpu,
    Ssd,
    Net,
    Def,
    Av,
}

impl PerfMetricKind {
    pub const ALL: [PerfMetricKind; 7] = [Self::Cpu, Self::Ram, Self::Gpu, Self::Ssd, Self::Net, Self::Def, Self::Av];

    pub fn code(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Ram => "RAM",
            Self::Gpu => "GPU",
            Self::Ssd => "SSD",
            Self::Net => "NET",
            Self::Def => "DEF",
            Self::Av => "AV",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskbarDisplayMode {
    Compact,
    #[default]
    Standard,
    Graph,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskbarPlacementMode {
    /// On the taskbar next to the clock. The name is the one in `config.json`: older versions put the strip into the
    /// taskbar window. Now it is a window of its own above it.
    #[default]
    TaskbarEmbedded,
    /// The same with a surface of its own, and the user can drag it anywhere.
    FloatingDocked,
    TrayOnly,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PerfThemeMode {
    #[default]
    Auto,
    Light,
    Dark,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct PerformanceMonitorConfig {
    pub enabled: bool,
    pub placement_mode: TaskbarPlacementMode,
    pub show_on_secondary_taskbars: bool,
    pub display_mode: TaskbarDisplayMode,
    pub theme_mode: PerfThemeMode,
    /// 500, 1000, 2000 or 5000.
    pub refresh_interval_ms: i32,
    pub metric_order: Vec<PerfMetricKind>,
    pub enabled_metrics: Vec<PerfMetricKind>,
    pub font_family: String,
    pub font_size: f64,
    pub item_spacing: i32,
    pub color_low: String,
    pub color_medium: String,
    pub color_high: String,
    pub color_critical: String,
    pub defender_alert_enabled: bool,
    pub defender_alert_cpu_threshold: f64,
    pub defender_alert_duration_seconds: i32,
    pub defender_alert_cooldown_seconds: i32,
    /// 1, 6, 12 or 24.
    pub history_retention_hours: i32,
    pub auto_start_with_windows: bool,
    /// Where the user dragged the floating window.
    pub floating_x: Option<i32>,
    pub floating_y: Option<i32>,
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

impl Default for PerformanceMonitorConfig {
    fn default() -> Self {
        use PerfMetricKind::*;
        Self {
            enabled: true,
            placement_mode: TaskbarPlacementMode::default(),
            show_on_secondary_taskbars: false,
            display_mode: TaskbarDisplayMode::default(),
            theme_mode: PerfThemeMode::default(),
            refresh_interval_ms: 1000,
            metric_order: vec![Cpu, Ram, Def, Gpu, Ssd, Net, Av],
            enabled_metrics: vec![Cpu, Ram, Def],
            font_family: "Segoe UI".into(),
            font_size: 11.0,
            item_spacing: 10,
            color_low: "#10B981".into(),
            color_medium: "#EAB308".into(),
            color_high: "#F97316".into(),
            color_critical: "#EF4444".into(),
            defender_alert_enabled: true,
            defender_alert_cpu_threshold: 30.0,
            defender_alert_duration_seconds: 10,
            defender_alert_cooldown_seconds: 120,
            history_retention_hours: 24,
            auto_start_with_windows: false,
            floating_x: None,
            floating_y: None,
            other: Map::new(),
        }
    }
}

impl PerformanceMonitorConfig {
    /// Brings every value into its supported range.
    pub fn normalize(&mut self) {
        self.refresh_interval_ms = match self.refresh_interval_ms {
            ..=500 => 500,
            501..=1500 => 1000,
            1501..=3500 => 2000,
            _ => 5000,
        };
        self.history_retention_hours = match self.history_retention_hours {
            ..=1 => 1,
            2..=6 => 6,
            7..=12 => 12,
            _ => 24,
        };
        self.font_size = clamp_or(self.font_size, 8.0, 16.0, 11.0);
        self.item_spacing = self.item_spacing.clamp(2, 28);
        self.defender_alert_cpu_threshold = clamp_or(self.defender_alert_cpu_threshold, 1.0, 100.0, 30.0);
        self.defender_alert_duration_seconds = self.defender_alert_duration_seconds.clamp(1, 600);
        self.defender_alert_cooldown_seconds = self.defender_alert_cooldown_seconds.clamp(10, 3600);
        if self.font_family.trim().is_empty() {
            self.font_family = "Segoe UI".into();
        }
        normalize_hex(&mut self.color_low, "#10B981");
        normalize_hex(&mut self.color_medium, "#EAB308");
        normalize_hex(&mut self.color_high, "#F97316");
        normalize_hex(&mut self.color_critical, "#EF4444");
        distinct(&mut self.metric_order);
        for kind in PerfMetricKind::ALL {
            if !self.metric_order.contains(&kind) {
                self.metric_order.push(kind);
            }
        }
        distinct(&mut self.enabled_metrics);
    }

    pub fn ordered_enabled_metrics(&self) -> impl Iterator<Item = PerfMetricKind> + '_ {
        self.metric_order.iter().copied().filter(|kind| self.enabled_metrics.contains(kind))
    }

    pub fn is_enabled(&self, kind: PerfMetricKind) -> bool {
        self.enabled_metrics.contains(&kind)
    }

    /// Green below 50 %, yellow below 70 %, orange below 90 %, red from there.
    pub fn general_color(&self, percent: f64) -> &str {
        self.color_for(percent, [50.0, 70.0, 90.0])
    }

    /// Defender has its own limits: 5, 15 and 30 %.
    pub fn defender_color(&self, percent: f64) -> &str {
        self.color_for(percent, [5.0, 15.0, 30.0])
    }

    fn color_for(&self, percent: f64, [medium, high, critical]: [f64; 3]) -> &str {
        match percent {
            p if p >= critical => &self.color_critical,
            p if p >= high => &self.color_high,
            p if p >= medium => &self.color_medium,
            _ => &self.color_low,
        }
    }
}

fn clamp_or(value: f64, min: f64, max: f64, fallback: f64) -> f64 {
    if value.is_finite() { value.clamp(min, max) } else { fallback }
}

fn distinct(list: &mut Vec<PerfMetricKind>) {
    let mut seen = Vec::with_capacity(list.len());
    list.retain(|kind| {
        let new = !seen.contains(kind);
        if new {
            seen.push(*kind);
        }
        new
    });
}

/// `#RRGGBB` to its number.
pub fn parse_hex(text: &str) -> Option<u32> {
    let digits = text.trim().trim_start_matches('#');
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

fn normalize_hex(text: &mut String, fallback: &str) {
    *text = parse_hex(text).map_or_else(|| fallback.to_owned(), |rgb| format!("#{rgb:06X}"));
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct MinimalAdConfig {
    /// "en-US", "fr-FR" or "zh-CN".
    pub language: String,
    pub real_time_protection_enabled: bool,
    pub auto_quarantine_threats: bool,
    pub engine_mode: EngineBackendMode,
    pub dev_policy: DevOptimizationPolicy,
    /// Larger files are not scanned in real time, only on request.
    pub max_real_time_scan_file_size_bytes: i64,
    pub max_scan_cache_entries: i32,
    pub real_time_debounce_ms: i32,
    /// 0 turns the automatic signature check off.
    pub auto_update_interval_hours: i32,
    /// Folder of an official ClamAV for Windows, with clamscan.exe and freshclam.exe.
    pub clam_av_directory: String,
    pub signature_feed_urls: Vec<String>,
    pub monitored_directories: Vec<String>,
    pub trusted_dev_directories: Vec<String>,
    pub build_artifact_folder_names: Vec<String>,
    pub build_artifact_extensions: Vec<String>,
    /// Extensions scanned in real time. An empty list means all.
    pub priority_real_time_extensions: Vec<String>,
    pub performance_monitor: PerformanceMonitorConfig,
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| (*v).to_owned()).collect()
}

impl Default for MinimalAdConfig {
    /// Plain defaults without looking at this PC. See [`MinimalAdConfig::for_this_pc`].
    fn default() -> Self {
        Self {
            language: "en-US".into(),
            real_time_protection_enabled: true,
            auto_quarantine_threats: true,
            engine_mode: EngineBackendMode::default(),
            dev_policy: DevOptimizationPolicy::default(),
            max_real_time_scan_file_size_bytes: 64 * 1024 * 1024,
            max_scan_cache_entries: 50_000,
            real_time_debounce_ms: 350,
            auto_update_interval_hours: 12,
            clam_av_directory: String::new(),
            signature_feed_urls: Vec::new(),
            monitored_directories: Vec::new(),
            trusted_dev_directories: Vec::new(),
            build_artifact_folder_names: strings(&[
                "bin",
                "obj",
                ".vs",
                ".git",
                ".nuget",
                "packages",
                "node_modules",
                "TestResults",
                ".idea",
                "BenchmarkDotNet.Artifacts",
            ]),
            build_artifact_extensions: strings(&[
                ".pdb",
                ".obj",
                ".ilk",
                ".tlog",
                ".iobj",
                ".ipdb",
                ".pch",
                ".idb",
                ".lastbuildstate",
                ".cache",
                ".nupkg",
                ".snupkg",
                ".g.cs",
                ".generated.cs",
                ".deps.json",
                ".runtimeconfig.json",
                ".suo",
                ".user",
                ".db-wal",
                ".db-shm",
                ".lock",
            ]),
            priority_real_time_extensions: strings(&[
                ".exe", ".dll", ".sys", ".scr", ".com", ".bat", ".cmd", ".ps1", ".psm1", ".vbs", ".vbe", ".js", ".jse",
                ".wsf", ".wsh", ".msi", ".msp", ".hta", ".jar", ".lnk", ".iso", ".img", ".zip", ".7z", ".rar", ".cab",
                ".txt", ".doc", ".docx", ".xls", ".xlsx", ".pdf",
            ]),
            performance_monitor: PerformanceMonitorConfig::default(),
            other: Map::new(),
        }
    }
}

impl MinimalAdConfig {
    /// Defaults with the folders of the signed-in user and the developer tools installed on this PC.
    pub fn for_this_pc() -> Self {
        let mut config = Self::default();
        crate::dev_environment::add_default_directories(&mut config);
        config
    }

    /// Reads JSON written by either version. Setting names may use any letter case.
    pub fn from_json(text: &str) -> serde_json::Result<Self> {
        let mut value: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
        let known = serde_json::to_value(Self::default())?;
        restore_names(&mut value, &known);
        let mut config: Self = serde_json::from_value(value)?;
        config.performance_monitor.normalize();
        Ok(config)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("the config only holds plain data")
    }
}

/// Renames keys that differ only in case, and drops nulls so that they become defaults.
fn restore_names(value: &mut Value, known: &Value) {
    let (Value::Object(object), Value::Object(names)) = (value, known) else { return };
    for (key, mut item) in std::mem::take(object) {
        let name = names.keys().find(|name| name.eq_ignore_ascii_case(&key)).cloned().unwrap_or(key);
        if item.is_null() {
            continue;
        }
        if let Some(inner) = names.get(&name) {
            restore_names(&mut item, inner);
        }
        object.insert(name, item);
    }
}

struct Cached {
    config: Arc<MinimalAdConfig>,
    checked: Instant,
    written: Option<SystemTime>,
}

/// Loads and saves `config.json`. A loaded config is shared, and the file is looked at once a second at most.
pub struct ConfigStore {
    path: PathBuf,
    cached: Mutex<Option<Cached>>,
}

impl ConfigStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path, cached: Mutex::new(None) }
    }

    pub fn default_location() -> Self {
        Self::new(crate::paths::config_file(&crate::paths::data_root()))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Arc<MinimalAdConfig> {
        let mut cached = self.cached.lock();
        if let Some(c) = cached.as_ref().filter(|c| c.checked.elapsed() < Duration::from_secs(1)) {
            return c.config.clone();
        }
        let written = modified(&self.path);
        if let Some(c) = cached.as_mut().filter(|c| c.written == written) {
            c.checked = Instant::now();
            return c.config.clone();
        }
        let config = match std::fs::read_to_string(&self.path) {
            Ok(text) => match MinimalAdConfig::from_json(&text) {
                Ok(config) => Arc::new(config),
                Err(_) => {
                    // Another process may be writing it. Keep what was read before, and never lose a broken file.
                    if let Some(c) = cached.as_ref() {
                        return c.config.clone();
                    }
                    let _ = std::fs::copy(&self.path, self.path.with_extension("json.broken"));
                    self.create_defaults()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => self.create_defaults(),
            Err(_) => match cached.as_ref() {
                Some(c) => return c.config.clone(),
                None => Arc::new(MinimalAdConfig::for_this_pc()),
            },
        };
        *cached = Some(Cached { config: config.clone(), checked: Instant::now(), written: modified(&self.path) });
        config
    }

    fn create_defaults(&self) -> Arc<MinimalAdConfig> {
        let config = MinimalAdConfig::for_this_pc();
        // Not being allowed to write is fine: the defaults still apply.
        let _ = crate::paths::write_atomic(&self.path, config.to_json().as_bytes());
        Arc::new(config)
    }

    pub fn save(&self, config: &MinimalAdConfig) -> std::io::Result<()> {
        let mut cached = self.cached.lock();
        crate::paths::write_atomic(&self.path, config.to_json().as_bytes())?;
        *cached =
            Some(Cached { config: Arc::new(config.clone()), checked: Instant::now(), written: modified(&self.path) });
        Ok(())
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_csharp_format_and_keeps_unknown_settings() {
        let text = r##"{"Language":"fr-FR","maxscancacheentries":7,"EngineMode":"ClamAvExternal","Future":{"A":1},
            "SignatureFeedUrls":null,
            "PerformanceMonitor":{"RefreshIntervalMs":700,"EnabledMetrics":["Cpu","Cpu","Net"],"ColorLow":"abcdef",
            "ColorHigh":"nope","FloatingX":null,"MetricOrder":["Net"]}}"##;
        let config = MinimalAdConfig::from_json(text).unwrap();
        assert_eq!(config.language, "fr-FR");
        assert_eq!(config.max_scan_cache_entries, 7);
        assert_eq!(config.engine_mode, EngineBackendMode::ClamAvExternal);
        assert!(config.signature_feed_urls.is_empty());
        let perf = &config.performance_monitor;
        assert_eq!(perf.refresh_interval_ms, 1000);
        assert_eq!(perf.enabled_metrics, [PerfMetricKind::Cpu, PerfMetricKind::Net]);
        assert_eq!(perf.color_low, "#ABCDEF");
        assert_eq!(perf.color_high, "#F97316");
        assert_eq!(perf.metric_order.len(), 7);
        assert_eq!(perf.ordered_enabled_metrics().collect::<Vec<_>>(), [PerfMetricKind::Net, PerfMetricKind::Cpu]);
        let again = MinimalAdConfig::from_json(&config.to_json()).unwrap();
        assert_eq!(again, config);
        assert_eq!(again.other["Future"]["A"], 1);
    }

    #[test]
    fn keeps_a_broken_file_for_the_user() {
        let dir = std::env::temp_dir().join(format!("minimalad-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        std::fs::write(&path, "{ not json").unwrap();
        let store = ConfigStore::new(path.clone());
        assert_eq!(store.load().language, "en-US");
        assert_eq!(std::fs::read_to_string(dir.join("config.json.broken")).unwrap(), "{ not json");
        let mut changed = (*store.load()).clone();
        changed.language = "zh-CN".into();
        store.save(&changed).unwrap();
        assert_eq!(ConfigStore::new(path).load().language, "zh-CN");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn colors_follow_the_thresholds() {
        let c = PerformanceMonitorConfig::default();
        assert_eq!(c.general_color(49.9), "#10B981");
        assert_eq!(c.general_color(90.0), "#EF4444");
        assert_eq!(c.defender_color(5.0), "#EAB308");
        assert_eq!(c.defender_color(15.0), "#F97316");
    }
}
