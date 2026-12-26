//! The JSON report.

use std::collections::BTreeMap;
use std::path::Path;

use minimalad_core::time::Ticks;
use minimalad_win32::wide;
use serde::{Deserialize, Serialize};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW,
};
use windows::core::{PCWSTR, w};

use crate::Failure;
use crate::machine::Machine;
use crate::options::Options;
use crate::sample::Sample;

/// Raised whenever an existing field changes its meaning.
pub const SCHEMA: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
pub struct Report {
    pub schema: u32,
    pub tool: String,
    pub label: String,
    pub captured_utc: String,
    pub machine: Machine,
    pub program: Program,
    pub scenarios: BTreeMap<String, Scenario>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Program {
    /// Only the name, because the path can contain the name of the user.
    pub file: String,
    pub version: Option<String>,
    pub bytes: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Scenario {
    /// "process" or "startup".
    pub kind: String,
    pub captured_utc: String,
    pub arguments: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warmup_seconds: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runs: Option<u32>,
    /// Names end with their unit. Something that could not be measured is missing.
    pub metrics: BTreeMap<String, Stats>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub samples: Vec<Sample>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stats {
    pub count: usize,
    pub first: f64,
    pub last: f64,
    pub min: f64,
    pub average: f64,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub max: f64,
}

impl Stats {
    /// `None` without values. Percentiles are values that really occurred (nearest rank).
    pub fn of(values: &[f64]) -> Option<Self> {
        let mut sorted = values.to_vec();
        sorted.sort_by(f64::total_cmp);
        let rank = |percent: f64| sorted[((percent / 100.0 * sorted.len() as f64).ceil() as usize).max(1) - 1];
        Some(Self {
            count: values.len(),
            first: *values.first()?,
            last: *values.last()?,
            min: sorted[0],
            average: values.iter().sum::<f64>() / values.len() as f64,
            p50: rank(50.0),
            p95: rank(95.0),
            p99: rank(99.0),
            max: *sorted.last()?,
        })
    }
}

impl Program {
    pub fn read(path: &Path) -> Self {
        Self {
            file: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            version: file_version(path),
            bytes: std::fs::metadata(path).ok().map(|m| m.len()),
        }
    }
}

fn file_version(path: &Path) -> Option<String> {
    let path = wide(path);
    // SAFETY: the buffer has the size Windows asked for, and the result points into it.
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(path.as_ptr()), None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u64; (size as usize).div_ceil(8)];
        GetFileVersionInfoW(PCWSTR(path.as_ptr()), None, size, data.as_mut_ptr().cast()).ok()?;
        let (mut info, mut length) = (std::ptr::null_mut(), 0);
        let found = VerQueryValueW(data.as_ptr().cast(), w!("\\"), &mut info, &mut length).as_bool();
        if !found || (length as usize) < size_of::<VS_FIXEDFILEINFO>() {
            return None;
        }
        let info = &*info.cast::<VS_FIXEDFILEINFO>();
        let (high, low) = (info.dwFileVersionMS, info.dwFileVersionLS);
        Some(format!("{}.{}.{}.{}", high >> 16, high & 0xFFFF, low >> 16, low & 0xFFFF))
    }
}

pub fn read(path: &Path) -> Result<Report, Failure> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let report: Report = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("{} is no report of this tool: {e}", path.display()))?;
    if report.schema != SCHEMA {
        return Err(format!("{} has the unknown format {}.", path.display(), report.schema).into());
    }
    Ok(report)
}

pub fn write_json(path: &Path, value: &impl Serialize) -> Result<(), Failure> {
    let mut text = serde_json::to_string_pretty(value)?;
    text.push('\n');
    minimalad_core::paths::write_atomic(path, text.as_bytes()).map_err(|e| format!("{}: {e}", path.display()).into())
}

/// Prints the scenario and writes it to the file from the options.
pub fn save(options: &Options, program: Program, scenario: Scenario) -> Result<(), Failure> {
    let name = options.name.clone().unwrap_or_else(|| scenario.kind.clone());
    print(&name, &scenario);
    let Some(path) = &options.json else { return Ok(()) };
    let mut report = if options.append && path.exists() {
        let report = read(path)?;
        if report.program != program {
            return Err(format!("{} belongs to another program or version.", path.display()).into());
        }
        report
    } else {
        Report {
            schema: SCHEMA,
            tool: format!("minimalad-benchmark {}", minimalad_core::VERSION),
            label: options.label.clone().unwrap_or_else(|| program.file.clone()),
            captured_utc: scenario.captured_utc.clone(),
            machine: Machine::read(),
            program,
            scenarios: BTreeMap::new(),
        }
    };
    report.scenarios.insert(name, scenario);
    write_json(path, &report)?;
    println!("Written to {}", path.display());
    Ok(())
}

fn print(name: &str, scenario: &Scenario) {
    println!("{name}");
    println!("  {:<30} {:>12} {:>12} {:>12} {:>12}", "", "average", "p50", "p95", "max");
    for (metric, stats) in &scenario.metrics {
        let show = |value| human(metric, value);
        println!(
            "  {metric:<30} {:>12} {:>12} {:>12} {:>12}",
            show(stats.average),
            show(stats.p50),
            show(stats.p95),
            show(stats.max)
        );
    }
}

/// A value for reading. The unit is at the end of the name of the metric.
pub fn human(metric: &str, value: f64) -> String {
    if metric.ends_with("_bytes") {
        format!("{:.2} MB", value / 1_048_576.0)
    } else if metric.ends_with("_percent") {
        format!("{value:.3} %")
    } else if metric.ends_with("_ms") {
        format!("{value:.1} ms")
    } else {
        format!("{value:.1}")
    }
}

pub fn now() -> String {
    Ticks::now().to_iso()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statistics() {
        assert_eq!(Stats::of(&[]), None);
        let values: Vec<f64> = (1..=100).rev().map(f64::from).collect();
        let stats = Stats::of(&values).unwrap();
        assert_eq!((stats.first, stats.last, stats.min, stats.max), (100.0, 1.0, 1.0, 100.0));
        assert_eq!((stats.p50, stats.p95, stats.p99, stats.average), (50.0, 95.0, 99.0, 50.5));
        let one = Stats::of(&[3.0]).unwrap();
        assert_eq!((one.p50, one.p99, one.count), (3.0, 3.0, 1));
    }

    #[test]
    fn reads_the_version_of_a_program() {
        let explorer = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("explorer.exe");
        let program = Program::read(&explorer);
        assert_eq!(program.file, "explorer.exe");
        // For its own files Windows may claim 6.2 instead of 10.0 to programs without a manifest.
        let version = program.version.unwrap();
        assert!(version.starts_with("10.0.") || version.starts_with("6.2."), "{version}");
        assert!(program.bytes.unwrap() > 100_000);
        assert_eq!(Program::read(&std::env::current_exe().unwrap()).version, None);
    }
}
