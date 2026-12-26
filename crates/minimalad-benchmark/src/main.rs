//! Real-hardware benchmark suite for MinimalAD Rust Native.
//! Measures real Windows process memory (`GetProcessMemoryInfo` / `PROCESS_MEMORY_COUNTERS_EX2`),
//! CPU%, handles, GDI/USER objects, antivirus cold/warm/dev-skip throughput, disk scan speed,
//! SIMD image processing (1080p & 4K), and outputs JSON comparison reports.

use minimalad_antivirus::{
    BuiltinClamFormatEngine, CompositeAntivirusEngine, FileScanCache, ScanVerdict,
};
use minimalad_capture::{
    ScrollStitcher, apply_blur_rect, apply_mosaic_rect, detect_simd_capability, row_abs_diff,
    row_abs_diff_scalar,
};
use minimalad_core::config::{DevOptimizationPolicy, MinimalAdConfig};
use minimalad_core::format::now_iso_utc;
use minimalad_disk::{DiskScanProgress, DiskUsageScanner, ScanControl};
use minimalad_performance::{MultiTierHistoryStore, SystemMetricsCollector};
use minimalad_win32::process::sample_self_process;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Serialize, Deserialize)]
pub struct RustBenchmarkReport {
    pub captured_utc: String,
    pub simd_capability: String,
    pub logical_cpus: usize,
    pub perf_monitor_duration_secs: u64,
    pub perf_monitor_avg_cpu_percent: f64,
    pub perf_monitor_avg_sample_us: f64,
    pub private_bytes_mb: f64,
    pub working_set_mb: f64,
    pub private_working_set_mb: f64,
    pub peak_working_set_mb: f64,
    pub handle_count: u32,
    pub thread_count: u32,
    pub gdi_objects: u32,
    pub user_objects: u32,
    pub eicar_detect_ms: f64,
    pub cold_scan_200_files_ms: f64,
    pub warm_cached_scan_200_files_ms: f64,
    pub cache_speedup_factor: f64,
    pub dev_skip_200_pdb_ms: f64,
    pub dev_skipped_count: usize,
    pub disk_scan_files: u32,
    pub disk_scan_ms: f64,
    pub disk_files_per_sec: f64,
    pub simd_4k_diff_us: f64,
    pub scalar_4k_diff_us: f64,
    pub simd_speedup_factor: f64,
    pub mosaic_1080p_ms: f64,
    pub blur_1080p_ms: f64,
    pub scroll_stitch_10_frames_ms: f64,
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut out_path: Option<PathBuf> = None;
    let mut perf_secs = 15u64;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--out" if i + 1 < args.len() => {
                out_path = Some(PathBuf::from(&args[i + 1]));
                i += 1;
            }
            "--seconds" if i + 1 < args.len() => {
                perf_secs = args[i + 1].parse().unwrap_or(15);
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }

    let logical_cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);

    // 1. Performance Monitor steady-state CPU & memory (matching C# perf-benchmark)
    let mut collector = SystemMetricsCollector::new();
    let mut history = MultiTierHistoryStore::new(24);
    // 2s warmup
    for _ in 0..2 {
        let s = collector.sample(false, false, false, false, false);
        history.push_snapshot(&s);
        std::thread::sleep(Duration::from_secs(1));
    }
    let start_proc = sample_self_process();
    let perf_start = Instant::now();
    let mut sample_us_sum = 0u64;
    let mut sample_count = 0u64;
    for _ in 0..perf_secs {
        let s = collector.sample(false, false, false, false, false);
        sample_us_sum += s.sampling_duration_us;
        sample_count += 1;
        history.push_snapshot(&s);
        std::thread::sleep(Duration::from_secs(1));
    }
    let perf_elapsed = perf_start.elapsed().as_secs_f64();
    let end_proc = sample_self_process();
    let dcpu_secs = end_proc
        .cpu_time_100ns
        .saturating_sub(start_proc.cpu_time_100ns) as f64
        * 1e-7;
    let avg_cpu_pct =
        ((dcpu_secs / (perf_elapsed * logical_cpus as f64)) * 100.0).clamp(0.0, 100.0);
    let mb = 1024.0 * 1024.0;

    // 2. Antivirus EICAR + 200-file Cold/Warm/Dev-Skip Benchmark (identical to C# MinimalAD.Setup benchmark)
    let sig_dir = find_signatures_dir();
    let tmp = std::env::temp_dir().join(format!("mad_rust_bench_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let files_dir = tmp.join("files");
    let dev_obj_dir = tmp.join("devrepo\\obj\\Debug\\net8.0");
    fs::create_dir_all(&files_dir).unwrap();
    fs::create_dir_all(&dev_obj_dir).unwrap();

    let payload = vec![0x41u8; 16 * 1024];
    let mut test_files = Vec::with_capacity(200);
    for idx in 0..200 {
        let p = files_dir.join(format!("sample_{idx:03}.bin"));
        fs::write(&p, &payload).unwrap();
        test_files.push(p);
    }
    let mut dev_pdbs = Vec::with_capacity(200);
    for idx in 0..200 {
        let p = dev_obj_dir.join(format!("mod_{idx:03}.pdb"));
        fs::write(&p, b"pdb-symbol-placeholder").unwrap();
        dev_pdbs.push(p);
    }

    let builtin = Arc::new(BuiltinClamFormatEngine::new(&sig_dir));
    let eicar = [
        "X5O!P%@AP[4\\PZX54(P^)",
        "7CC)7}$EICAR-STANDARD",
        "-ANTIVIRUS-TEST-FILE!",
        "$H+H*",
    ]
    .concat();
    let t_eicar = Instant::now();
    let eicar_res = builtin.scan_bytes(eicar.as_bytes(), "eicar.com");
    assert_eq!(eicar_res.verdict, ScanVerdict::MalwareDetected);
    let eicar_ms = t_eicar.elapsed().as_secs_f64() * 1000.0;

    let cache = Arc::new(FileScanCache::load_or_new(tmp.join("cache.json"), 50_000));
    let comp = CompositeAntivirusEngine::new(builtin, cache, tmp.join("data"), "");
    let cfg = MinimalAdConfig {
        trusted_dev_directories: vec![tmp.join("devrepo").to_string_lossy().into_owned()],
        dev_policy: DevOptimizationPolicy::SkipBuildArtifacts,
        ..Default::default()
    };

    let t_cold = Instant::now();
    for p in &test_files {
        let r = comp.scan_file(p, &cfg, false, false);
        assert_eq!(r.verdict, ScanVerdict::Clean);
    }
    let cold_ms = t_cold.elapsed().as_secs_f64() * 1000.0;

    let t_warm = Instant::now();
    for p in &test_files {
        let r = comp.scan_file(p, &cfg, false, false);
        assert!(r.from_cache);
    }
    let warm_ms = t_warm.elapsed().as_secs_f64() * 1000.0;

    let t_dev = Instant::now();
    let mut dev_skipped = 0usize;
    for p in &dev_pdbs {
        let r = comp.scan_file(p, &cfg, false, false);
        if r.verdict == ScanVerdict::Skipped {
            dev_skipped += 1;
        }
    }
    let dev_ms = t_dev.elapsed().as_secs_f64() * 1000.0;

    // 3. Disk Usage Scanner Benchmark (scan real repo / workspace tree)
    let scan_target = std::env::current_dir().unwrap_or_else(|_| tmp.clone());
    let tree = DiskUsageScanner::scan::<fn(DiskScanProgress)>(
        &scan_target.to_string_lossy(),
        Arc::new(ScanControl::default()),
        None,
    );
    let disk_files = tree.nodes[0].files;
    let disk_ms = tree.elapsed_ms.max(0.01);
    let disk_fps = (disk_files as f64) / (disk_ms / 1000.0);

    // 4. SIMD vs Scalar 4K Image Diff + 1080p Mosaic/Blur + Scroll Stitch
    let buf_4k_a = vec![0x55u8; 3840 * 2160 * 4];
    let buf_4k_b = vec![0x63u8; 3840 * 2160 * 4];
    let t_simd = Instant::now();
    let s1 = row_abs_diff(&buf_4k_a, &buf_4k_b);
    let simd_4k_us = t_simd.elapsed().as_secs_f64() * 1_000_000.0;

    let t_scalar = Instant::now();
    let s2 = row_abs_diff_scalar(&buf_4k_a, &buf_4k_b);
    let scalar_4k_us = t_scalar.elapsed().as_secs_f64() * 1_000_000.0;
    assert_eq!(s1, s2);

    let mut frame_1080 = vec![0x80u8; 1920 * 1080 * 4];
    let t_mos = Instant::now();
    apply_mosaic_rect(&mut frame_1080, 1920, 1080, 100, 100, 800, 600, 12);
    let mosaic_ms = t_mos.elapsed().as_secs_f64() * 1000.0;

    let t_blur = Instant::now();
    apply_blur_rect(&mut frame_1080, 1920, 1080, 100, 100, 800, 600, 8);
    let blur_ms = t_blur.elapsed().as_secs_f64() * 1000.0;

    // Scroll stitch 10 frames (800x600)
    let sw = 800u32;
    let sh = 600u32;
    let total_h = sh + 10 * 120;
    let stride = (sw * 4) as usize;
    let mut tall = vec![0u8; total_h as usize * stride];
    for y in 0..total_h {
        for x in 0..sw {
            let off = y as usize * stride + x as usize * 4;
            tall[off] = ((y * 5 + x * 3) & 0xFF) as u8;
            tall[off + 1] = ((y * 11 + x * 7) & 0xFF) as u8;
            tall[off + 2] = ((y * 17 + x * 13) & 0xFF) as u8;
            tall[off + 3] = 255;
        }
    }
    let t_scroll = Instant::now();
    let mut stitcher = ScrollStitcher::new(sw, sh, tall[0..sh as usize * stride].to_vec());
    for step in 1..=10 {
        let start = (step * 120) as usize * stride;
        let _ = stitcher.add_frame(&tall[start..start + sh as usize * stride]);
    }
    let scroll_ms = t_scroll.elapsed().as_secs_f64() * 1000.0;

    let _ = fs::remove_dir_all(&tmp);

    let report = RustBenchmarkReport {
        captured_utc: now_iso_utc(),
        simd_capability: format!("{:?}", detect_simd_capability()),
        logical_cpus,
        perf_monitor_duration_secs: perf_secs,
        perf_monitor_avg_cpu_percent: avg_cpu_pct,
        perf_monitor_avg_sample_us: sample_us_sum as f64 / sample_count.max(1) as f64,
        private_bytes_mb: end_proc.private_bytes as f64 / mb,
        working_set_mb: end_proc.working_set_bytes as f64 / mb,
        private_working_set_mb: end_proc.private_working_set_bytes as f64 / mb,
        peak_working_set_mb: end_proc.peak_working_set_bytes as f64 / mb,
        handle_count: end_proc.handle_count,
        thread_count: end_proc.thread_count,
        gdi_objects: end_proc.gdi_objects,
        user_objects: end_proc.user_objects,
        eicar_detect_ms: eicar_ms,
        cold_scan_200_files_ms: cold_ms,
        warm_cached_scan_200_files_ms: warm_ms,
        cache_speedup_factor: (cold_ms / warm_ms.max(0.01)),
        dev_skip_200_pdb_ms: dev_ms,
        dev_skipped_count: dev_skipped,
        disk_scan_files: disk_files,
        disk_scan_ms: disk_ms,
        disk_files_per_sec: disk_fps,
        simd_4k_diff_us: simd_4k_us,
        scalar_4k_diff_us: scalar_4k_us,
        simd_speedup_factor: scalar_4k_us / simd_4k_us.max(0.1),
        mosaic_1080p_ms: mosaic_ms,
        blur_1080p_ms: blur_ms,
        scroll_stitch_10_frames_ms: scroll_ms,
    };

    let json = serde_json::to_string_pretty(&report).unwrap();
    println!("{json}");
    if let Some(p) = out_path {
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(p, json);
    }
}

fn find_signatures_dir() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_default();
    let local = cwd.join("signatures");
    if local.is_dir() {
        return local;
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("signatures")
}
