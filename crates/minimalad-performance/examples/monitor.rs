//! Runs the monitor and prints what it costs and measures.
//!
//! `cargo run --release -p minimalad-performance --example monitor -- [seconds] [--detail | --gpu] [--csv=file]`

use std::time::Duration;

use minimalad_core::config::{PerfMetricKind, PerformanceMonitorConfig};
use minimalad_core::time::Ticks;
use minimalad_performance::self_metrics::{SelfRecord, SelfSampler};
use minimalad_performance::{HistoryPoint, HistoryRange, Monitor};
use serde_json::{Value, json};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let has = |name: &str| arguments.iter().any(|a| a == name);
    let seconds = arguments.iter().find_map(|a| a.parse().ok()).unwrap_or(30);

    // Never the log of an installed copy.
    let log = std::env::temp_dir().join(format!("minimalad-example-{}.jsonl", std::process::id()));
    let mut config = PerformanceMonitorConfig::default();
    if has("--gpu") {
        config.enabled_metrics.extend([PerfMetricKind::Gpu, PerfMetricKind::Ssd, PerfMetricKind::Net]);
    }

    let mut own = SelfSampler::new();
    let before = own.sample(None);
    let monitor = Monitor::new(config, log.clone())?;
    monitor.set_detail_open(has("--detail"));
    monitor.start()?;
    // The start loads libraries and grows buffers, which is not the steady state.
    std::thread::sleep(Duration::from_secs(3));
    let start = own.sample(monitor.sampling_cost());
    std::thread::sleep(Duration::from_secs(seconds));
    let end = own.sample(monitor.sampling_cost());
    let snapshot = monitor.latest();
    let averages = averages(&monitor.history(HistoryRange::Minutes5), start.time);
    if let Some(path) = arguments.iter().find_map(|a| a.strip_prefix("--csv=")) {
        monitor.export_history(path.as_ref(), HistoryRange::Minutes5)?;
    }
    let samples = monitor.sampling_cost().map(|c| c.samples);

    let mut after_close = None;
    if has("--detail") {
        monitor.set_detail_open(false);
        // On-demand libraries are kept for 20 s.
        std::thread::sleep(Duration::from_secs(24));
        after_close = Some(own.sample(monitor.sampling_cost()));
    }
    monitor.stop();
    let _ = std::fs::remove_file(log);

    let memory = |r: &SelfRecord| {
        json!({ "private_kb": r.private_bytes.map(|b| b / 1024), "private_working_set_kb": r.private_working_set.map(|b| b / 1024),
            "handles": r.handles, "threads": r.threads })
    };
    let report = json!({
        "seconds": seconds,
        "samples": samples,
        "process_cpu_percent": end.cpu_percent,
        "collector_cpu_percent": end.collector_cpu_percent,
        "before_monitor": memory(&before),
        "steady_start": memory(&start),
        "steady_end": memory(&end),
        "after_closing_the_panel": after_close.as_ref().map(memory),
        "averages": averages,
        "last_snapshot": snapshot,
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

/// Averages over the measured time, to compare with other tools.
fn averages(points: &[HistoryPoint], start: Ticks) -> Value {
    let average = |field: fn(&HistoryPoint) -> f32| {
        let values: Vec<f64> =
            points.iter().filter(|p| p.time >= start).map(field).filter(|v| *v >= 0.0).map(f64::from).collect();
        (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
    };
    json!({
        "cpu_percent": average(|p| p.cpu),
        "ram_percent": average(|p| p.ram),
        "gpu_percent": average(|p| p.gpu),
        "defender_cpu_percent": average(|p| p.defender_cpu),
        "disk_read_mb_per_second": average(|p| p.disk_read_mb),
        "disk_write_mb_per_second": average(|p| p.disk_write_mb),
        "net_down_kb_per_second": average(|p| p.net_down_kb),
        "net_up_kb_per_second": average(|p| p.net_up_kb),
    })
}
