use crate::models::{DefenderSpikeIncident, ProcessUsage};
use minimalad_core::config::PerformanceMonitorConfig;
use minimalad_core::format::format_unix_iso_utc;
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

const MAX_IN_MEMORY_INCIDENTS: usize = 200;

/// Detects sustained Microsoft Defender (`MsMpEng.exe`) high-CPU spikes, correlates active
/// developer processes, persists JSONL history, and enforces alert cooldowns.
pub struct DefenderSpikeTracker {
    log_path: PathBuf,
    incidents: VecDeque<DefenderSpikeIncident>,
    spike_active: bool,
    spike_start_secs: i64,
    spike_peak: f64,
    spike_sum: f64,
    spike_samples: u32,
    spike_reported: bool,
    spike_top_procs: Vec<String>,
    spike_dev_procs: Vec<String>,
    last_alert_secs: Option<i64>,
}

impl DefenderSpikeTracker {
    pub fn new(log_path: impl AsRef<Path>) -> Self {
        let log_path = log_path.as_ref().to_path_buf();
        let mut incidents = VecDeque::new();
        if let Ok(raw) = fs::read_to_string(&log_path) {
            for line in raw.lines() {
                let t = line.trim();
                if t.is_empty() {
                    continue;
                }
                if let Ok(inc) = serde_json::from_str::<DefenderSpikeIncident>(t) {
                    if incidents.len() >= MAX_IN_MEMORY_INCIDENTS {
                        incidents.pop_front();
                    }
                    incidents.push_back(inc);
                }
            }
        }
        Self {
            log_path,
            incidents,
            spike_active: false,
            spike_start_secs: 0,
            spike_peak: 0.0,
            spike_sum: 0.0,
            spike_samples: 0,
            spike_reported: false,
            spike_top_procs: Vec::new(),
            spike_dev_procs: Vec::new(),
            last_alert_secs: None,
        }
    }

    pub fn is_spike_active(&self) -> bool {
        self.spike_active
    }

    pub fn incidents(&self) -> Vec<DefenderSpikeIncident> {
        self.incidents.iter().rev().cloned().collect()
    }

    pub fn latest(&self) -> Option<&DefenderSpikeIncident> {
        self.incidents.back()
    }

    /// Evaluates one tick. Returns `Some(incident)` when an alert notification should be raised.
    pub fn evaluate(
        &mut self,
        now_unix_secs: i64,
        defender_cpu: f64,
        top_processes: &[ProcessUsage],
        cfg: &PerformanceMonitorConfig,
    ) -> Option<DefenderSpikeIncident> {
        let threshold = cfg.defender_alert_cpu_threshold.clamp(1.0, 100.0);
        let required_secs = cfg.defender_alert_duration_seconds.clamp(1, 600) as i64;
        let cooldown_secs = cfg.defender_alert_cooldown_seconds.clamp(10, 3600) as i64;

        if defender_cpu >= threshold {
            if !self.spike_active {
                self.spike_active = true;
                self.spike_start_secs = now_unix_secs;
                self.spike_peak = defender_cpu;
                self.spike_sum = defender_cpu;
                self.spike_samples = 1;
                self.spike_reported = false;
                self.spike_top_procs.clear();
                self.spike_dev_procs.clear();
                self.capture_process_context(top_processes);
            } else {
                self.spike_sum += defender_cpu;
                self.spike_samples += 1;
                if defender_cpu > self.spike_peak {
                    self.spike_peak = defender_cpu;
                    self.capture_process_context(top_processes);
                } else if self.spike_top_procs.is_empty() && !top_processes.is_empty() {
                    self.capture_process_context(top_processes);
                }
            }

            let elapsed = now_unix_secs.saturating_sub(self.spike_start_secs);
            if !self.spike_reported && elapsed >= required_secs {
                self.spike_reported = true;
                let inc = self.build_incident(now_unix_secs);
                if self.incidents.len() >= MAX_IN_MEMORY_INCIDENTS {
                    self.incidents.pop_front();
                }
                self.incidents.push_back(inc.clone());

                let cooldown_ok = self
                    .last_alert_secs
                    .is_none_or(|prev| now_unix_secs.saturating_sub(prev) >= cooldown_secs);
                if cfg.defender_alert_enabled && cooldown_ok {
                    self.last_alert_secs = Some(now_unix_secs);
                    return Some(inc);
                }
            }
            None
        } else {
            if self.spike_active && self.spike_reported {
                let finalized = self.build_incident(now_unix_secs);
                if let Some(last) = self.incidents.back_mut() {
                    *last = finalized.clone();
                }
                self.append_jsonl(&finalized);
            }
            self.spike_active = false;
            self.spike_reported = false;
            None
        }
    }

    fn capture_process_context(&mut self, procs: &[ProcessUsage]) {
        if procs.is_empty() {
            return;
        }
        self.spike_top_procs = procs
            .iter()
            .filter(|p| !p.is_defender)
            .take(6)
            .map(|p| format!("{} ({:.1}%)", p.name, p.cpu_percent))
            .collect();
        let mut devs: Vec<String> = procs
            .iter()
            .filter(|p| p.is_dev_tool)
            .map(|p| p.name.clone())
            .collect();
        devs.sort();
        devs.dedup();
        self.spike_dev_procs = devs;
    }

    fn build_incident(&self, end_secs: i64) -> DefenderSpikeIncident {
        let dur = end_secs.saturating_sub(self.spike_start_secs).max(1) as f64;
        let avg = if self.spike_samples > 0 {
            self.spike_sum / self.spike_samples as f64
        } else {
            self.spike_peak
        };
        DefenderSpikeIncident {
            started_utc: format_unix_iso_utc(self.spike_start_secs),
            ended_utc: format_unix_iso_utc(end_secs),
            duration_seconds: dur,
            peak_cpu_percent: self.spike_peak,
            avg_cpu_percent: avg,
            top_processes: self.spike_top_procs.clone(),
            correlated_dev_processes: self.spike_dev_procs.clone(),
        }
    }

    fn append_jsonl(&self, inc: &DefenderSpikeIncident) {
        if let Some(parent) = self.log_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(line) = serde_json::to_string(inc)
            && let Ok(mut f) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.log_path)
        {
            let _ = writeln!(f, "{line}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spike_triggers_after_duration_correlates_dev_and_persists() {
        let log = std::env::temp_dir().join(format!("mad_spikes_{}.jsonl", std::process::id()));
        let _ = fs::remove_file(&log);
        let mut tracker = DefenderSpikeTracker::new(&log);
        let cfg = PerformanceMonitorConfig::default();
        let procs = vec![
            ProcessUsage {
                pid: 100,
                name: "MSBuild.exe".to_string(),
                cpu_percent: 22.0,
                working_set_mb: 120.0,
                io_bytes_per_sec: 0.0,
                is_dev_tool: true,
                is_defender: false,
            },
            ProcessUsage {
                pid: 200,
                name: "devenv.exe".to_string(),
                cpu_percent: 15.0,
                working_set_mb: 800.0,
                io_bytes_per_sec: 0.0,
                is_dev_tool: true,
                is_defender: false,
            },
        ];

        let mut fired = None;
        for sec in 0..12i64 {
            let cpu = if sec == 6 { 45.2 } else { 35.0 };
            if let Some(inc) = tracker.evaluate(1_700_000_000 + sec, cpu, &procs, &cfg) {
                fired = Some(inc);
            }
        }
        let inc = fired.expect("should fire after 10s");
        assert!((inc.peak_cpu_percent - 45.2).abs() < 0.01);
        assert!(
            inc.correlated_dev_processes
                .contains(&"MSBuild.exe".to_string())
        );
        assert!(
            inc.correlated_dev_processes
                .contains(&"devenv.exe".to_string())
        );

        // End spike to persist finalized record
        tracker.evaluate(1_700_000_015, 2.0, &procs, &cfg);
        let reloaded = DefenderSpikeTracker::new(&log);
        assert_eq!(reloaded.incidents().len(), 1);
        let _ = fs::remove_file(&log);
    }
}
