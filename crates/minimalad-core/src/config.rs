use crate::paths::MinimalAdPaths;
use crate::theme::{AppTheme, normalize_hex_color};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum EngineBackendMode {
    #[default]
    Auto,
    BuiltinLightweight,
    ClamAvExternal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum DevOptimizationPolicy {
    #[default]
    SkipBuildArtifacts,
    SkipAllRealTimeInTrustedDirs,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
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
    pub const ALL: [PerfMetricKind; 7] = [
        PerfMetricKind::Cpu,
        PerfMetricKind::Ram,
        PerfMetricKind::Def,
        PerfMetricKind::Gpu,
        PerfMetricKind::Ssd,
        PerfMetricKind::Net,
        PerfMetricKind::Av,
    ];

    pub const fn short_label(self) -> &'static str {
        match self {
            PerfMetricKind::Cpu => "CPU",
            PerfMetricKind::Ram => "RAM",
            PerfMetricKind::Gpu => "GPU",
            PerfMetricKind::Ssd => "SSD",
            PerfMetricKind::Net => "NET",
            PerfMetricKind::Def => "DEF",
            PerfMetricKind::Av => "AV",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum TaskbarDisplayMode {
    Compact,
    #[default]
    Standard,
    Graph,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum TaskbarPlacementMode {
    #[default]
    TaskbarEmbedded,
    FloatingDocked,
    TrayOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum PerfThemeMode {
    #[default]
    Auto,
    Light,
    Dark,
}

/// Wire-compatible with C# `PerformanceMonitorConfig` (`config.json`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase", default)]
pub struct PerformanceMonitorConfig {
    pub enabled: bool,
    pub placement_mode: TaskbarPlacementMode,
    pub show_on_secondary_taskbars: bool,
    pub display_mode: TaskbarDisplayMode,
    pub theme_mode: PerfThemeMode,
    pub refresh_interval_ms: u32,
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
    pub defender_alert_duration_seconds: u32,
    pub defender_alert_cooldown_seconds: u32,
    pub history_retention_hours: u32,
    pub auto_start_with_windows: bool,
    pub floating_x: Option<i32>,
    pub floating_y: Option<i32>,
}

impl Default for PerformanceMonitorConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            placement_mode: TaskbarPlacementMode::TaskbarEmbedded,
            show_on_secondary_taskbars: false,
            display_mode: TaskbarDisplayMode::Standard,
            theme_mode: PerfThemeMode::Auto,
            refresh_interval_ms: 1000,
            metric_order: PerfMetricKind::ALL.to_vec(),
            enabled_metrics: vec![
                PerfMetricKind::Cpu,
                PerfMetricKind::Ram,
                PerfMetricKind::Def,
            ],
            font_family: "Segoe UI Variable".to_string(),
            font_size: 11.0,
            item_spacing: 10,
            color_low: "#10B981".to_string(),
            color_medium: "#EAB308".to_string(),
            color_high: "#F97316".to_string(),
            color_critical: "#EF4444".to_string(),
            defender_alert_enabled: true,
            defender_alert_cpu_threshold: 30.0,
            defender_alert_duration_seconds: 10,
            defender_alert_cooldown_seconds: 120,
            history_retention_hours: 24,
            auto_start_with_windows: false,
            floating_x: None,
            floating_y: None,
        }
    }
}

impl PerformanceMonitorConfig {
    pub fn normalize(&mut self) {
        self.refresh_interval_ms = if self.refresh_interval_ms <= 500 {
            500
        } else if self.refresh_interval_ms <= 1500 {
            1000
        } else if self.refresh_interval_ms <= 3500 {
            2000
        } else {
            5000
        };

        // Deduplicate metric_order and append missing metrics
        let mut ordered = Vec::with_capacity(PerfMetricKind::ALL.len());
        for m in &self.metric_order {
            if !ordered.contains(m) {
                ordered.push(*m);
            }
        }
        for m in PerfMetricKind::ALL {
            if !ordered.contains(&m) {
                ordered.push(m);
            }
        }
        self.metric_order = ordered;

        // Deduplicate enabled_metrics
        let mut enabled = Vec::with_capacity(self.enabled_metrics.len());
        for m in &self.enabled_metrics {
            if !enabled.contains(m) {
                enabled.push(*m);
            }
        }
        self.enabled_metrics = enabled;

        if self.font_family.trim().is_empty() {
            self.font_family = "Segoe UI Variable".to_string();
        }
        self.font_size = self.font_size.clamp(8.0, 16.0);
        self.item_spacing = self.item_spacing.clamp(2, 28);
        self.color_low = normalize_hex_color(&self.color_low, "#10B981");
        self.color_medium = normalize_hex_color(&self.color_medium, "#EAB308");
        self.color_high = normalize_hex_color(&self.color_high, "#F97316");
        self.color_critical = normalize_hex_color(&self.color_critical, "#EF4444");
        self.defender_alert_cpu_threshold = self.defender_alert_cpu_threshold.clamp(1.0, 100.0);
        self.defender_alert_duration_seconds = self.defender_alert_duration_seconds.clamp(1, 600);
        self.defender_alert_cooldown_seconds = self.defender_alert_cooldown_seconds.clamp(10, 3600);
        self.history_retention_hours = if self.history_retention_hours <= 1 {
            1
        } else if self.history_retention_hours <= 6 {
            6
        } else if self.history_retention_hours <= 12 {
            12
        } else {
            24
        };
    }

    /// Returns enabled metrics sorted according to `metric_order`.
    pub fn ordered_enabled_metrics(&self) -> Vec<PerfMetricKind> {
        self.metric_order
            .iter()
            .copied()
            .filter(|m| self.enabled_metrics.contains(m))
            .collect()
    }
}

/// Wire-compatible with C# `MinimalAdConfig` (`C:\ProgramData\MinimalAD\config.json`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase", default)]
pub struct MinimalAdConfig {
    pub language: String,
    pub real_time_protection_enabled: bool,
    pub auto_quarantine_threats: bool,
    pub engine_mode: EngineBackendMode,
    pub dev_policy: DevOptimizationPolicy,
    pub max_real_time_scan_file_size_bytes: u64,
    pub max_scan_cache_entries: usize,
    pub real_time_debounce_ms: u32,
    pub auto_update_interval_hours: u32,
    pub clam_av_directory: String,
    pub signature_feed_urls: Vec<String>,
    pub monitored_directories: Vec<String>,
    pub trusted_dev_directories: Vec<String>,
    pub build_artifact_folder_names: Vec<String>,
    pub build_artifact_extensions: Vec<String>,
    pub priority_real_time_extensions: Vec<String>,
    pub performance_monitor: PerformanceMonitorConfig,
}

impl Default for MinimalAdConfig {
    fn default() -> Self {
        let profile = MinimalAdPaths::user_profile();
        let monitored = vec![
            profile.join("Downloads").to_string_lossy().into_owned(),
            profile.join("Desktop").to_string_lossy().into_owned(),
        ];
        let mut trusted = vec![
            profile
                .join(r".nuget\packages")
                .to_string_lossy()
                .into_owned(),
            profile.join(r"source\repos").to_string_lossy().into_owned(),
            profile
                .join(r"AppData\Local\Microsoft\VisualStudio")
                .to_string_lossy()
                .into_owned(),
            profile
                .join(r"AppData\Local\NuGet")
                .to_string_lossy()
                .into_owned(),
        ];
        if let Ok(dotnet_root) = std::env::var("DOTNET_ROOT")
            && !dotnet_root.is_empty()
        {
            trusted.push(dotnet_root);
        }
        let default_dotnet = PathBuf::from(r"C:\Program Files\dotnet");
        if default_dotnet.is_dir() {
            trusted.push(default_dotnet.to_string_lossy().into_owned());
        }

        Self {
            language: "en-US".to_string(),
            real_time_protection_enabled: true,
            auto_quarantine_threats: true,
            engine_mode: EngineBackendMode::Auto,
            dev_policy: DevOptimizationPolicy::SkipBuildArtifacts,
            max_real_time_scan_file_size_bytes: 64 * 1024 * 1024,
            max_scan_cache_entries: 50_000,
            real_time_debounce_ms: 350,
            auto_update_interval_hours: 12,
            clam_av_directory: String::new(),
            signature_feed_urls: Vec::new(),
            monitored_directories: monitored,
            trusted_dev_directories: trusted,
            build_artifact_folder_names: vec![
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
                "target",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            build_artifact_extensions: vec![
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
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            priority_real_time_extensions: vec![
                ".exe", ".dll", ".sys", ".scr", ".com", ".bat", ".cmd", ".ps1", ".psm1", ".vbs",
                ".vbe", ".js", ".jse", ".wsf", ".wsh", ".msi", ".msp", ".hta", ".jar", ".lnk",
                ".iso", ".img", ".zip", ".7z", ".rar", ".cab", ".txt", ".doc", ".docx", ".xls",
                ".xlsx", ".pdf",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            performance_monitor: PerformanceMonitorConfig::default(),
        }
    }
}

/// Per-user UI preferences stored in `%LOCALAPPDATA%\MinimalAD\preferences.json`
/// (and mirrored/migrated from `HKCU\Software\MinimalAD` for C# v1.x compatibility).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct UserPreferences {
    pub theme: AppTheme,
    pub auto_update_check: bool,
    pub use_mica: bool,
    pub low_power_opaque: bool,
    pub reduced_motion: bool,
    pub dev_overlay_enabled: bool,
    pub dev_overlay_hotkey: String,
    pub screenshot_hotkey: String,
    pub recording_hotkey: String,
    pub screenshot_select_window: bool,
    pub screenshot_folder: Option<String>,
    pub recording_folder: Option<String>,
    pub recording_fps: u32,
    pub recording_mouse_effect: String,
    pub ocr_language: Option<String>,
}

impl Default for UserPreferences {
    fn default() -> Self {
        Self {
            theme: AppTheme::Light,
            auto_update_check: true,
            use_mica: true,
            low_power_opaque: false,
            reduced_motion: false,
            dev_overlay_enabled: false,
            dev_overlay_hotkey: "Ctrl+Shift+F12".to_string(),
            screenshot_hotkey: "F1".to_string(),
            recording_hotkey: "Ctrl+F1".to_string(),
            screenshot_select_window: true,
            screenshot_folder: None,
            recording_folder: None,
            recording_fps: 30,
            recording_mouse_effect: "Colors".to_string(),
            ocr_language: None,
        }
    }
}

struct CachedConfig {
    config: MinimalAdConfig,
    last_mtime: Option<SystemTime>,
    last_checked: Instant,
}

/// Thread-safe config store with 1000ms mtime check TTL and atomic writes.
pub struct ConfigStore {
    path: PathBuf,
    cache: Mutex<Option<CachedConfig>>,
}

impl ConfigStore {
    pub fn new(paths: &MinimalAdPaths) -> Self {
        Self {
            path: paths.config_file(),
            cache: Mutex::new(None),
        }
    }

    pub fn from_path(path: impl AsRef<Path>) -> Self {
        Self {
            path: path.as_ref().to_path_buf(),
            cache: Mutex::new(None),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> MinimalAdConfig {
        let mut guard = self.cache.lock();
        let now = Instant::now();
        if let Some(cached) = guard.as_ref()
            && now.duration_since(cached.last_checked).as_millis() < 1000
        {
            return cached.config.clone();
        }

        let mtime = fs::metadata(&self.path).and_then(|m| m.modified()).ok();
        if let Some(cached) = guard.as_mut()
            && cached.last_mtime == mtime
            && mtime.is_some()
        {
            cached.last_checked = now;
            return cached.config.clone();
        }

        let loaded = match fs::read_to_string(&self.path) {
            Ok(raw) => {
                // Strip UTF-8 BOM if written by C# / PowerShell
                let trimmed = raw.trim_start_matches('\u{feff}');
                match serde_json::from_str::<MinimalAdConfig>(trimmed) {
                    Ok(mut cfg) => {
                        cfg.performance_monitor.normalize();
                        cfg
                    }
                    Err(e) => {
                        tracing::warn!(
                            "Failed to parse {}: {e}; using defaults",
                            self.path.display()
                        );
                        guard.as_ref().map(|c| c.config.clone()).unwrap_or_default()
                    }
                }
            }
            Err(_) => {
                let mut cfg = MinimalAdConfig::default();
                cfg.performance_monitor.normalize();
                let _ = self.write_atomic(&cfg);
                cfg
            }
        };

        *guard = Some(CachedConfig {
            config: loaded.clone(),
            last_mtime: fs::metadata(&self.path).and_then(|m| m.modified()).ok(),
            last_checked: now,
        });
        loaded
    }

    pub fn save(&self, config: &MinimalAdConfig) -> std::io::Result<()> {
        let mut normalized = config.clone();
        normalized.performance_monitor.normalize();
        self.write_atomic(&normalized)?;
        let mtime = fs::metadata(&self.path).and_then(|m| m.modified()).ok();
        *self.cache.lock() = Some(CachedConfig {
            config: normalized,
            last_mtime: mtime,
            last_checked: Instant::now(),
        });
        Ok(())
    }

    /// Creates a timestamped backup of an existing C# `config.json` before migration.
    pub fn backup_existing(&self) -> std::io::Result<Option<PathBuf>> {
        if !self.path.is_file() {
            return Ok(None);
        }
        let backup = self.path.with_extension("json.csharp-backup");
        if !backup.exists() {
            fs::copy(&self.path, &backup)?;
        }
        Ok(Some(backup))
    }

    fn write_atomic(&self, cfg: &MinimalAdConfig) -> std::io::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(cfg)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, json.as_bytes())?;
        fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_perf_config_and_normalization() {
        let mut cfg = PerformanceMonitorConfig::default();
        assert!(cfg.enabled);
        assert_eq!(cfg.refresh_interval_ms, 1000);
        assert_eq!(cfg.defender_alert_cpu_threshold, 30.0);
        assert_eq!(cfg.defender_alert_duration_seconds, 10);
        assert_eq!(
            cfg.enabled_metrics,
            vec![
                PerfMetricKind::Cpu,
                PerfMetricKind::Ram,
                PerfMetricKind::Def
            ]
        );

        cfg.refresh_interval_ms = 250;
        cfg.history_retention_hours = 99;
        cfg.color_low = "invalid".to_string();
        cfg.metric_order = vec![PerfMetricKind::Def, PerfMetricKind::Def];
        cfg.normalize();

        assert_eq!(cfg.refresh_interval_ms, 500);
        assert_eq!(cfg.history_retention_hours, 24);
        assert_eq!(cfg.color_low, "#10B981");
        assert_eq!(cfg.metric_order.len(), 7);
        assert_eq!(cfg.metric_order[0], PerfMetricKind::Def);
    }

    #[test]
    fn csharp_config_json_roundtrip() {
        let csharp_json = r#"{
          "Language": "fr-FR",
          "RealTimeProtectionEnabled": true,
          "AutoQuarantineThreats": false,
          "EngineMode": "Auto",
          "DevPolicy": "SkipBuildArtifacts",
          "MaxRealTimeScanFileSizeBytes": 67108864,
          "MaxScanCacheEntries": 50000,
          "RealTimeDebounceMs": 350,
          "AutoUpdateIntervalHours": 12,
          "ClamAvDirectory": "",
          "PerformanceMonitor": {
            "Enabled": true,
            "PlacementMode": "TaskbarEmbedded",
            "DisplayMode": "Graph",
            "RefreshIntervalMs": 2000,
            "EnabledMetrics": ["Cpu", "Ram", "Gpu"]
          }
        }"#;
        let mut parsed: MinimalAdConfig = serde_json::from_str(csharp_json).unwrap();
        parsed.performance_monitor.normalize();
        assert_eq!(parsed.language, "fr-FR");
        assert!(!parsed.auto_quarantine_threats);
        assert_eq!(
            parsed.performance_monitor.display_mode,
            TaskbarDisplayMode::Graph
        );
        assert_eq!(parsed.performance_monitor.refresh_interval_ms, 2000);
        assert_eq!(parsed.performance_monitor.enabled_metrics.len(), 3);
    }
}
