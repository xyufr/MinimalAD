//! Result records, in the JSON format System.Text.Json writes for the C# records of the same name.

use std::time::Duration;

use minimalad_core::time::Ticks;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Written as a number, like the C# enum.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum ScanVerdict {
    Clean = 0,
    MalwareDetected = 1,
    Skipped = 2,
    #[default]
    Error = 3,
}

impl Serialize for ScanVerdict {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(*self as u8)
    }
}

impl<'de> Deserialize<'de> for ScanVerdict {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match u8::deserialize(deserializer)? {
            0 => ScanVerdict::Clean,
            1 => ScanVerdict::MalwareDetected,
            2 => ScanVerdict::Skipped,
            _ => ScanVerdict::Error,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct ScanResult {
    pub file_path: String,
    pub verdict: ScanVerdict,
    pub threat_name: Option<String>,
    pub engine_name: String,
    #[serde(with = "time_span")]
    pub elapsed: Duration,
    pub from_cache: bool,
    pub detail: Option<String>,
    /// Always set by this version. The C# service leaves it empty.
    pub scanned_utc: Option<Ticks>,
}

impl ScanResult {
    pub fn new(path: &str, verdict: ScanVerdict, engine: &str) -> Self {
        Self {
            file_path: path.to_owned(),
            verdict,
            engine_name: engine.to_owned(),
            scanned_utc: Some(Ticks::now()),
            ..Self::default()
        }
    }

    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn is_threat(&self) -> bool {
        self.verdict == ScanVerdict::MalwareDetected
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct SignatureDatabaseInfo {
    pub database_version: String,
    pub hash_signature_count: i32,
    pub pattern_signature_count: i32,
    pub cvd_signature_count: i32,
    pub loaded_file_count: i32,
    pub loaded_utc: Ticks,
    pub loaded_files: Vec<String>,
}

impl SignatureDatabaseInfo {
    pub fn total_signatures(&self) -> i32 {
        self.hash_signature_count.saturating_add(self.pattern_signature_count).saturating_add(self.cvd_signature_count)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct SignatureUpdateResult {
    pub success: bool,
    pub message: String,
    pub new_database_version: String,
    pub total_signatures: i32,
    pub source_used: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct ServiceTelemetrySnapshot {
    pub service_connected: bool,
    pub real_time_protection_running: bool,
    pub active_engine: String,
    pub external_clam_av_available: bool,
    pub database_info: SignatureDatabaseInfo,
    pub total_files_scanned: i64,
    pub total_threats_detected: i64,
    pub total_dev_optimization_skipped: i64,
    pub scan_cache_count: i32,
    pub scan_cache_hits: i64,
    pub scan_cache_misses: i64,
    pub quarantine_count: i32,
    pub service_cpu_percent: f64,
    pub service_working_set_mb: f64,
    pub service_private_memory_mb: f64,
    pub active_watched_directories: Vec<String>,
    pub recent_events: Vec<ScanResult>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct DirectoryScanSummary {
    pub target_path: String,
    pub total_evaluated: i32,
    pub clean_count: i32,
    pub threat_count: i32,
    pub skipped_count: i32,
    pub cache_hit_count: i32,
    pub elapsed_milliseconds: f64,
    pub threats: Vec<ScanResult>,
    /// The first 100 results.
    pub sample_results: Vec<ScanResult>,
}

/// .NET `TimeSpan` in its constant format, `[d.]hh:mm:ss[.fffffff]`.
pub mod time_span {
    use super::*;

    pub fn serialize<S: Serializer>(value: &Duration, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&format(*value))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Duration, D::Error> {
        let text = String::deserialize(deserializer)?;
        parse(&text).ok_or_else(|| serde::de::Error::custom("not a time span"))
    }

    pub fn format(value: Duration) -> String {
        let seconds = value.as_secs();
        let (days, ticks) = (seconds / 86_400, value.subsec_nanos() / 100);
        let mut text = if days > 0 { format!("{days}.") } else { String::new() };
        text.push_str(&format!("{:02}:{:02}:{:02}", seconds / 3600 % 24, seconds / 60 % 60, seconds % 60));
        if ticks > 0 {
            text.push_str(&format!(".{ticks:07}"));
        }
        text
    }

    pub fn parse(text: &str) -> Option<Duration> {
        // A clock that was set back gives a negative span. It has no meaning here.
        let text = text.trim();
        if text.starts_with('-') {
            return Some(Duration::ZERO);
        }
        let mut parts = text.split(':');
        let (first, minutes, last) = (parts.next()?, parts.next()?.parse::<u64>().ok()?, parts.next()?);
        let (days, hours) = first.split_once('.').unwrap_or(("0", first));
        let (seconds, fraction) = last.split_once('.').unwrap_or((last, ""));
        let digits = fraction.get(..fraction.len().min(7))?;
        let ticks: u32 = format!("{digits:0<7}").parse().ok()?;
        let hours = days.parse::<u64>().ok()?.checked_mul(24)?.checked_add(hours.parse().ok()?)?;
        let total = hours.checked_mul(3600)?.checked_add(minutes.checked_mul(60)?)?;
        Some(Duration::new(total.checked_add(seconds.parse().ok()?)?, ticks * 100))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_what_dotnet_writes() {
        // Produced by System.Text.Json from the C# record.
        let json = r#"{"FilePath":"C:\\\u00E9\\a.exe","Verdict":1,"ThreatName":"T\u002Bx","EngineName":"E","Elapsed":"00:00:01.2345678","FromCache":true,"Detail":null,"ScannedUtc":"2026-12-22T09:23:24.5+00:00","TimestampUtc":"2026-12-22T09:23:24.5+00:00"}"#;
        let result: ScanResult = serde_json::from_str(json).unwrap();
        assert_eq!(result.file_path, "C:\\é\\a.exe");
        assert!(result.is_threat());
        assert_eq!(result.elapsed, Duration::from_nanos(1_234_567_800));
        let written: serde_json::Value = serde_json::to_value(&result).unwrap();
        let mut expected: serde_json::Value = serde_json::from_str(json).unwrap();
        // Computed by the C# record itself, and ignored when it reads JSON.
        expected.as_object_mut().unwrap().remove("TimestampUtc");
        assert_eq!(written, expected);
    }

    #[test]
    fn time_spans_round_trip() {
        for text in ["00:00:00", "00:00:01.2345678", "1.02:03:04", "23:59:59.0000001"] {
            assert_eq!(time_span::format(time_span::parse(text).unwrap()), text);
        }
        assert_eq!(time_span::parse("-00:00:01"), Some(Duration::ZERO));
        assert_eq!(time_span::parse("soon"), None);
    }
}
