//! `compare`: two reports side by side. Lower is better for every metric.

use std::fmt::Write;

use serde::Serialize;

use crate::Failure;
use crate::options::Options;
use crate::report::{Report, Stats, human, now, read, write_json};

#[derive(Debug, Serialize)]
struct Comparison {
    schema: u32,
    captured_utc: String,
    a: Side,
    b: Side,
    /// Differences between the PCs. The numbers can only be compared when this is empty.
    machine_differences: Vec<String>,
    /// Scenarios that only one report has, or that were measured differently.
    not_compared: Vec<String>,
    rows: Vec<Row>,
}

#[derive(Debug, Serialize)]
struct Side {
    label: String,
    version: Option<String>,
    bytes: Option<u64>,
    captured_utc: String,
}

#[derive(Debug, PartialEq, Serialize)]
struct Row {
    scenario: String,
    metric: String,
    /// "p50" for start times and cycles, because single slow ones happen, otherwise "average".
    statistic: &'static str,
    a: f64,
    b: f64,
    a_p95: f64,
    b_p95: f64,
    /// How much lower (negative) or higher B is. Missing when A is zero.
    change_percent: Option<f64>,
}

pub fn run(options: &Options) -> Result<(), Failure> {
    let [a, b] = options.files.as_slice() else { return Err("Two reports are needed.".into()) };
    let comparison = compare(&read(a)?, &read(b)?);
    let text = markdown(&comparison);
    println!("{text}");
    if let Some(path) = &options.json {
        write_json(path, &comparison)?;
    }
    if let Some(path) = &options.markdown {
        std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    if comparison.rows.is_empty() { Err("The reports have nothing in common.".into()) } else { Ok(()) }
}

fn side(report: &Report) -> Side {
    Side {
        label: report.label.clone(),
        version: report.program.version.clone(),
        bytes: report.program.bytes,
        captured_utc: report.captured_utc.clone(),
    }
}

fn compare(a: &Report, b: &Report) -> Comparison {
    let (ma, mb) = (&a.machine, &b.machine);
    let mut machine_differences = Vec::new();
    for (name, same) in [
        ("Windows version", ma.windows == mb.windows),
        ("CPU", ma.cpu == mb.cpu && ma.logical_cores == mb.logical_cores),
        ("memory", ma.memory_bytes == mb.memory_bytes),
        ("GPU", ma.gpus == mb.gpus),
        ("screens", ma.screens == mb.screens),
        ("power plan", ma.power_plan == mb.power_plan && ma.on_battery == mb.on_battery),
    ] {
        if !same {
            machine_differences.push(name.to_owned());
        }
    }
    let (mut rows, mut not_compared) = (Vec::new(), Vec::new());
    for (name, sa) in &a.scenarios {
        let Some(sb) = b.scenarios.get(name).filter(|sb| sb.kind == sa.kind) else {
            not_compared.push(name.clone());
            continue;
        };
        for (metric, va) in &sa.metrics {
            let Some(vb) = sb.metrics.get(metric) else { continue };
            let startup = sa.kind != "process";
            let pick = |s: &Stats| if startup { s.p50 } else { s.average };
            rows.push(Row {
                scenario: name.clone(),
                metric: metric.clone(),
                statistic: if startup { "p50" } else { "average" },
                a: pick(va),
                b: pick(vb),
                a_p95: va.p95,
                b_p95: vb.p95,
                change_percent: (pick(va) != 0.0).then(|| (pick(vb) / pick(va) - 1.0) * 100.0),
            });
        }
    }
    not_compared.extend(b.scenarios.keys().filter(|name| !a.scenarios.contains_key(*name)).cloned());
    Comparison {
        schema: crate::report::SCHEMA,
        captured_utc: now(),
        a: side(a),
        b: side(b),
        machine_differences,
        not_compared,
        rows,
    }
}

fn markdown(comparison: &Comparison) -> String {
    let (a, b) = (&comparison.a, &comparison.b);
    let mut text = String::new();
    // Writing to a string cannot fail.
    let describe = |s: &Side| {
        let size = s.bytes.map_or("size unknown".into(), |v| human("_bytes", v as f64));
        format!(
            "{} {} ({size}, measured {})",
            s.label,
            s.version.as_deref().unwrap_or("without version"),
            s.captured_utc
        )
    };
    let _ = writeln!(text, "- A: {}\n- B: {}", describe(a), describe(b));
    if !comparison.machine_differences.is_empty() {
        let _ = writeln!(
            text,
            "- **Not measured under the same conditions:** {}",
            comparison.machine_differences.join(", ")
        );
    }
    if !comparison.not_compared.is_empty() {
        let _ = writeln!(text, "- Not compared: {}", comparison.not_compared.join(", "));
    }
    let mut scenario = "";
    for row in &comparison.rows {
        if row.scenario != scenario {
            scenario = &row.scenario;
            let _ = writeln!(
                text,
                "\n### {scenario}\n\n| Metric ({}) | {} | {} | Change |\n|---|---:|---:|---:|",
                row.statistic, a.label, b.label
            );
        }
        let change = row.change_percent.map_or("n/a".into(), |c| format!("{c:+.1} %"));
        let _ = writeln!(
            text,
            "| {} | {} | {} | {change} |",
            row.metric,
            human(&row.metric, row.a),
            human(&row.metric, row.b)
        );
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::Machine;
    use crate::report::{Program, Scenario};

    fn report(label: &str, values: &[(&str, &str, &str, f64)]) -> Report {
        let mut report = Report {
            schema: 1,
            tool: String::new(),
            label: label.into(),
            captured_utc: String::new(),
            machine: Machine {
                windows: None,
                cpu: None,
                logical_cores: 4,
                memory_bytes: None,
                gpus: vec![],
                screens: vec![],
                power_plan: None,
                on_battery: None,
            },
            program: Program { file: "a.exe".into(), version: None, bytes: None },
            scenarios: Default::default(),
        };
        for (scenario, kind, metric, value) in values {
            let entry = report.scenarios.entry((*scenario).into()).or_insert_with(|| Scenario {
                kind: (*kind).into(),
                captured_utc: String::new(),
                arguments: String::new(),
                seconds: None,
                warmup_seconds: None,
                runs: None,
                metrics: Default::default(),
                samples: vec![],
            });
            entry.metrics.insert((*metric).into(), Stats::of(&[*value, *value * 2.0, *value * 6.0]).unwrap());
        }
        report
    }

    #[test]
    fn compares_what_both_have() {
        let a = report(
            "csharp",
            &[
                ("idle", "process", "private_bytes", 100.0),
                ("idle", "process", "gpu_percent", 0.0),
                ("start", "startup", "window_visible_ms", 400.0),
                ("only-a", "process", "threads", 1.0),
            ],
        );
        let mut b = report(
            "rust",
            &[
                ("idle", "process", "private_bytes", 25.0),
                ("idle", "process", "gpu_percent", 1.0),
                ("idle", "process", "extra", 1.0),
                ("start", "startup", "window_visible_ms", 100.0),
            ],
        );
        b.machine.logical_cores = 8;
        let result = compare(&a, &b);
        assert_eq!(result.not_compared, ["only-a"]);
        assert_eq!(result.machine_differences, ["CPU"]);
        let rows: Vec<_> =
            result.rows.iter().map(|r| (r.metric.as_str(), r.statistic, r.a, r.change_percent)).collect();
        assert_eq!(
            rows,
            [
                ("gpu_percent", "average", 0.0, None),
                ("private_bytes", "average", 300.0, Some(-75.0)),
                ("window_visible_ms", "p50", 800.0, Some(-75.0)),
            ]
        );
        let text = markdown(&result);
        assert!(text.contains("### idle") && text.contains("| -75.0 % |") && text.contains("**Not measured"));
    }
}
