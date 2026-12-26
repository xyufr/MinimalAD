//! `process`: watches a program over time.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use minimalad_win32::OwnedHandle;
use minimalad_win32::process::image_path;

use crate::Failure;
use crate::gpu::Gpu;
use crate::launch::{Launched, Usage, arguments, program};
use crate::options::Options;
use crate::report::{Program, Scenario, Stats, now, save};
use crate::sample::{Peaks, Sample, cpu_ms, open, take};

enum Target {
    /// Started here and closed at the end.
    Own(Launched),
    /// Was running before. It is only looked at.
    Other(u32, OwnedHandle),
}

impl Target {
    fn ids(&self) -> Vec<u32> {
        match self {
            Self::Own(launched) => launched.processes(),
            Self::Other(id, _) => vec![*id],
        }
    }

    fn usage(&self) -> Option<Usage> {
        match self {
            Self::Own(launched) => launched.usage(),
            Self::Other(_, process) => Some(Usage { cpu_ms: cpu_ms(process.raw())?, ..Default::default() }),
        }
    }
}

pub fn run(options: &Options) -> Result<(), Failure> {
    let (target, program, arguments) = match options.pid {
        Some(id) => {
            let process = open(id).ok_or("This process does not exist or may not be read.")?;
            let path = image_path(id).ok_or("The program of this process cannot be found.")?;
            (Target::Other(id, process), Program::read(&path), String::new())
        }
        None => {
            let path = program(options)?;
            let arguments = arguments(options);
            println!("Starting {} {arguments}", path.display());
            (Target::Own(Launched::start(&path, &arguments, options.data.as_deref())?), Program::read(&path), arguments)
        }
    };
    std::thread::sleep(Duration::from_secs(options.warmup.into()));
    let measured = measure(&target, Duration::from_secs(options.seconds.into()), options.interval)?;
    drop(target);
    let scenario = Scenario {
        kind: "process".into(),
        captured_utc: now(),
        arguments,
        seconds: Some(measured.seconds),
        warmup_seconds: Some(options.warmup),
        runs: None,
        metrics: metrics(&measured),
        samples: measured.samples,
    };
    save(options, program, scenario)
}

struct Measured {
    seconds: f64,
    samples: Vec<Sample>,
    peaks: Peaks,
    /// Use during the measurement, without the warm-up.
    usage: Usage,
    started_here: bool,
}

fn cores() -> f64 {
    std::thread::available_parallelism().map_or(1.0, |n| n.get() as f64)
}

fn measure(target: &Target, duration: Duration, interval: Duration) -> Result<Measured, Failure> {
    let ended = "The program ended during the measurement.";
    let mut gpu = Gpu::new();
    let begin = Instant::now();
    let first = target.usage().ok_or(ended)?;
    let (mut before, mut before_time) = (first, begin);
    let (mut samples, mut peaks) = (Vec::new(), Peaks::default());
    loop {
        // Sleeping until fixed times, so that the time spent here does not add up.
        let next = begin + interval * (samples.len() as u32 + 1);
        std::thread::sleep(next.min(begin + duration).saturating_duration_since(Instant::now()));
        if matches!(target, Target::Own(launched) if launched.has_ended()) {
            return Err(ended.into());
        }
        let ids = target.ids();
        let (mut sample, peak) = take(&ids).ok_or(ended)?;
        let (usage, time) = (target.usage().ok_or(ended)?, Instant::now());
        let elapsed_ms = (time - before_time).as_secs_f64() * 1000.0;
        sample.seconds = (time - begin).as_secs_f64();
        sample.cpu_percent = Some((usage.cpu_ms - before.cpu_ms) / elapsed_ms / cores() * 100.0);
        if let Some(gpu) = gpu.as_mut().and_then(|g| g.read(&ids)) {
            sample.gpu_percent = Some(gpu.percent);
            sample.gpu_dedicated_bytes = Some(gpu.dedicated_bytes);
            sample.gpu_shared_bytes = Some(gpu.shared_bytes);
        }
        samples.push(sample);
        peaks.private_bytes = peaks.private_bytes.max(peak.private_bytes);
        peaks.working_set_bytes = peaks.working_set_bytes.max(peak.working_set_bytes);
        (before, before_time) = (usage, time);
        if time >= begin + duration {
            return Ok(Measured {
                seconds: (time - begin).as_secs_f64(),
                samples,
                peaks,
                usage: Usage {
                    cpu_ms: usage.cpu_ms - first.cpu_ms,
                    read_bytes: usage.read_bytes - first.read_bytes,
                    write_bytes: usage.write_bytes - first.write_bytes,
                },
                started_here: matches!(target, Target::Own(_)),
            });
        }
    }
}

fn metrics(measured: &Measured) -> BTreeMap<String, Stats> {
    let mut metrics = BTreeMap::new();
    let mut add = |name: &str, values: Vec<f64>| {
        if let Some(stats) = Stats::of(&values) {
            metrics.insert(name.to_owned(), stats);
        }
    };
    let all = |value: fn(&Sample) -> Option<f64>| measured.samples.iter().filter_map(value).collect::<Vec<f64>>();
    add("processes", all(|s| Some(s.processes.into())));
    add("private_bytes", all(|s| Some(s.private_bytes as f64)));
    add("working_set_bytes", all(|s| Some(s.working_set_bytes as f64)));
    add("private_working_set_bytes", all(|s| s.private_working_set_bytes.map(|v| v as f64)));
    add("threads", all(|s| s.threads.map(f64::from)));
    add("handles", all(|s| Some(s.handles.into())));
    add("gdi_objects", all(|s| Some(s.gdi_objects.into())));
    add("user_objects", all(|s| Some(s.user_objects.into())));
    add("cpu_percent", all(|s| s.cpu_percent));
    add("gpu_percent", all(|s| s.gpu_percent));
    add("gpu_dedicated_bytes", all(|s| s.gpu_dedicated_bytes));
    add("gpu_shared_bytes", all(|s| s.gpu_shared_bytes));
    // Single values for the whole time.
    add("peak_private_bytes", vec![measured.peaks.private_bytes as f64]);
    add("peak_working_set_bytes", vec![measured.peaks.working_set_bytes as f64]);
    add("cpu_time_ms", vec![measured.usage.cpu_ms]);
    if measured.started_here {
        add("io_read_bytes", vec![measured.usage.read_bytes as f64]);
        add("io_write_bytes", vec![measured.usage.write_bytes as f64]);
    }
    metrics
}
