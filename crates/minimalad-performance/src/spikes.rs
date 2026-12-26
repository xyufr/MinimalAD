//! Notices when Microsoft Defender keeps the CPU busy, and logs it with the processes that ran at that time.

use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use minimalad_core::config::PerformanceMonitorConfig;
use minimalad_core::time::Ticks;

use crate::models::{ProcessEntry, SpikeIncident, round_to};

const MAX_INCIDENTS: usize = 200;
/// A line has about 500 bytes, so this is well over 200 incidents.
const MAX_LOG_READ: u64 = 512 * 1024;
/// Without samples for this long the PC slept or the monitor was paused. The longest interval is 5 s.
const LONGEST_GAP_SECONDS: f64 = 15.0;

#[derive(Clone, Copy, Debug)]
pub struct AlertSettings {
    pub enabled: bool,
    pub cpu_threshold: f64,
    pub duration_seconds: i32,
    pub cooldown_seconds: i32,
}

impl From<&PerformanceMonitorConfig> for AlertSettings {
    fn from(c: &PerformanceMonitorConfig) -> Self {
        Self {
            enabled: c.defender_alert_enabled,
            cpu_threshold: c.defender_alert_cpu_threshold.clamp(1.0, 100.0),
            duration_seconds: c.defender_alert_duration_seconds.clamp(1, 600),
            cooldown_seconds: c.defender_alert_cooldown_seconds.clamp(10, 3600),
        }
    }
}

struct Spike {
    started: Ticks,
    last_sample: Ticks,
    peak: f64,
    sum: f64,
    samples: u32,
    /// Long enough to be logged.
    logged: bool,
    top: Vec<String>,
    dev_tools: Vec<String>,
}

impl Spike {
    fn incident(&self, end: Ticks) -> SpikeIncident {
        SpikeIncident {
            started_utc: self.started,
            ended_utc: end,
            duration_seconds: round_to(end.seconds_since(self.started).max(0.0), 1),
            peak_cpu_percent: round_to(self.peak, 1),
            avg_cpu_percent: round_to(self.sum / f64::from(self.samples), 1),
            top_processes: self.top.clone(),
            correlated_dev_processes: self.dev_tools.clone(),
        }
    }

    fn capture(&mut self, processes: &[ProcessEntry]) {
        self.top = processes
            .iter()
            .filter(|p| !p.name.eq_ignore_ascii_case("MsMpEng.exe"))
            .take(6)
            .map(|p| format!("{} ({:.1}%)", p.name, p.usage.cpu_percent))
            .collect();
        self.dev_tools.clear();
        for p in processes.iter().filter(|p| p.is_dev_tool) {
            minimalad_core::text::add_unique(&mut self.dev_tools, &p.name);
        }
    }
}

pub struct SpikeTracker {
    path: PathBuf,
    current: Option<Spike>,
    last_alert: Option<Ticks>,
    /// Incidents of this run. Older ones are only read from the log when somebody looks at them.
    session: VecDeque<SpikeIncident>,
    revision: u64,
}

impl SpikeTracker {
    pub fn new(path: PathBuf) -> Self {
        Self { path, current: None, last_alert: None, session: VecDeque::new(), revision: 0 }
    }

    pub fn is_above_threshold(&self) -> bool {
        self.current.is_some()
    }

    /// True while a spike runs whose other processes are not known yet.
    pub fn needs_processes(&self) -> bool {
        self.current.as_ref().is_some_and(|s| s.top.is_empty())
    }

    /// Changes whenever [`SpikeTracker::recent`] would return something new.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Takes one Defender sample. Returns the incident the user should be told about now.
    pub fn evaluate(
        &mut self,
        time: Ticks,
        defender_cpu: f64,
        top_cpu: &[ProcessEntry],
        settings: AlertSettings,
    ) -> Option<SpikeIncident> {
        if let Some(spike) = &self.current {
            let last = spike.last_sample;
            if time.seconds_since(last) > LONGEST_GAP_SECONDS {
                self.finish(last);
            }
        }
        if defender_cpu < settings.cpu_threshold {
            self.finish(time);
            return None;
        }

        let spike = self.current.get_or_insert_with(|| Spike {
            started: time,
            last_sample: time,
            peak: 0.0,
            sum: 0.0,
            samples: 0,
            logged: false,
            top: Vec::new(),
            dev_tools: Vec::new(),
        });
        spike.last_sample = time;
        spike.sum += defender_cpu;
        spike.samples += 1;
        let at_peak = defender_cpu >= spike.peak;
        spike.peak = spike.peak.max(defender_cpu);
        if !top_cpu.is_empty() && (at_peak || spike.top.is_empty()) {
            spike.capture(top_cpu);
        }

        if spike.logged || time.seconds_since(spike.started) < f64::from(settings.duration_seconds) {
            return None;
        }
        spike.logged = true;
        let incident = spike.incident(time);
        self.record(incident.clone());
        let cooled_down =
            self.last_alert.is_none_or(|last| time.seconds_since(last) >= f64::from(settings.cooldown_seconds));
        if !settings.enabled || !cooled_down {
            return None;
        }
        self.last_alert = Some(time);
        Some(incident)
    }

    /// Ends the running spike. One that was logged gets a second line with its final length and peak.
    fn finish(&mut self, end: Ticks) {
        if let Some(spike) = self.current.take().filter(|s| s.logged) {
            self.record(spike.incident(end));
        }
    }

    fn record(&mut self, incident: SpikeIncident) {
        self.revision += 1;
        // Not being allowed to write is fine: the incident is still shown during this run.
        let _ = append(&self.path, &incident);
        merge(&mut self.session, incident);
    }

    /// The newest incidents first. Reads the log, so call it when [`SpikeTracker::revision`] changed, not every second.
    pub fn recent(&self, count: usize) -> Vec<SpikeIncident> {
        let mut all = read_log(&self.path).unwrap_or_default();
        for incident in &self.session {
            merge(&mut all, incident.clone());
        }
        all.into_iter().rev().take(count).collect()
    }

    /// Deletes the log.
    pub fn clear(&mut self) -> std::io::Result<()> {
        self.session.clear();
        self.revision += 1;
        match std::fs::remove_file(&self.path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// The alert and the final line of one spike share their start time. Only the later one counts.
fn merge(list: &mut VecDeque<SpikeIncident>, incident: SpikeIncident) {
    match list.iter_mut().rev().find(|i| i.started_utc == incident.started_utc) {
        Some(known) => *known = incident,
        None => list.push_back(incident),
    }
    while list.len() > MAX_INCIDENTS {
        list.pop_front();
    }
}

fn append(path: &Path, incident: &SpikeIncident) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut line = serde_json::to_string(incident)?;
    line.push_str("\r\n");
    // One write, so that a line of another process cannot end up inside this one.
    std::fs::OpenOptions::new().append(true).create(true).open(path)?.write_all(line.as_bytes())
}

fn read_log(path: &Path) -> std::io::Result<VecDeque<SpikeIncident>> {
    let mut file = std::fs::File::open(path)?;
    let length = file.metadata()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(MAX_LOG_READ)))?;
    let mut bytes = Vec::new();
    file.take(MAX_LOG_READ).read_to_end(&mut bytes)?;
    let mut incidents = VecDeque::new();
    // Broken lines, and the first one when it was cut off, are skipped.
    for line in String::from_utf8_lossy(&bytes).lines() {
        if let Ok(incident) = serde_json::from_str(line.trim_start_matches('\u{feff}')) {
            merge(&mut incidents, incident);
        }
    }
    Ok(incidents)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ProcessUse;

    const SETTINGS: AlertSettings =
        AlertSettings { enabled: true, cpu_threshold: 30.0, duration_seconds: 10, cooldown_seconds: 60 };

    fn log(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("minimalad-spikes-{name}-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&path);
        path
    }

    fn process(name: &str, cpu_percent: f64) -> ProcessEntry {
        ProcessEntry {
            pid: 1,
            name: name.into(),
            usage: ProcessUse { cpu_percent, ..Default::default() },
            is_dev_tool: crate::is_dev_tool(name),
        }
    }

    #[test]
    fn alerts_after_the_duration_with_the_dev_tools() {
        let path = log("alert");
        let mut tracker = SpikeTracker::new(path.clone());
        let top = [
            process("MsMpEng.exe", 45.2),
            process("MSBuild.exe", 28.4),
            process("devenv.exe", 12.1),
            process("dotnet.exe", 8.5),
        ];
        let start = Ticks::now();
        let mut fired = Vec::new();
        for second in 0..=11 {
            let cpu = if second == 5 { 45.2 } else { 38.0 };
            fired.extend(tracker.evaluate(start.plus_seconds(f64::from(second)), cpu, &top, SETTINGS));
        }
        assert_eq!(fired.len(), 1);
        assert_eq!((fired[0].duration_seconds, fired[0].peak_cpu_percent), (10.0, 45.2));
        assert_eq!(fired[0].correlated_dev_processes, ["MSBuild.exe", "devenv.exe", "dotnet.exe"]);
        assert_eq!(fired[0].top_processes[0], "MSBuild.exe (28.4%)");
        assert_eq!(SpikeTracker::new(path.clone()).recent(50), fired);

        // The end of the spike replaces the first entry.
        assert!(tracker.evaluate(start.plus_seconds(12.0), 1.0, &[], SETTINGS).is_none());
        let recent = tracker.recent(50);
        assert_eq!((recent.len(), recent[0].duration_seconds), (1, 12.0));
        assert_eq!(SpikeTracker::new(path.clone()).recent(50), recent);

        // A second spike within the cooldown is logged without an alert.
        for second in 20..=31 {
            assert!(tracker.evaluate(start.plus_seconds(f64::from(second)), 50.0, &top, SETTINGS).is_none());
        }
        assert_eq!(tracker.recent(50).len(), 2);
        tracker.clear().unwrap();
        assert!(!path.exists() && tracker.recent(50).is_empty());
    }

    #[test]
    fn a_pause_ends_a_spike() {
        let path = log("pause");
        let mut tracker = SpikeTracker::new(path.clone());
        let start = Ticks::now();
        for second in [0.0, 5.0, 3600.0] {
            assert!(tracker.evaluate(start.plus_seconds(second), 90.0, &[], SETTINGS).is_none());
        }
        assert!(tracker.recent(1).is_empty());
        assert!(!path.exists());
    }

    #[test]
    fn reads_and_writes_the_lines_of_the_csharp_version() {
        let path = log("format");
        let line = r#"{"StartedUtc":"2026-12-26T07:12:16.3938766+00:00","EndedUtc":"2026-12-26T07:12:26.403945+00:00","DurationSeconds":10,"PeakCpuPercent":82.1,"AvgCpuPercent":72.2,"TopProcesses":["cargo.exe (33.5%)"],"CorrelatedDevProcesses":["cargo.exe"]}"#;
        std::fs::write(&path, format!("\u{feff}{line}\r\nbroken\r\n")).unwrap();
        let recent = SpikeTracker::new(path.clone()).recent(5);
        assert_eq!(recent.len(), 1);
        assert_eq!(serde_json::to_string(&recent[0]).unwrap(), line);
        std::fs::remove_file(path).unwrap();
    }
}
