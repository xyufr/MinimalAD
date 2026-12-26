use crate::models::{HistoryRange, PerfHistoryPoint, PerfSnapshot};
use minimalad_core::format::format_unix_iso_utc;
use minimalad_core::ring_buffer::RingBuffer;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Copy, Default)]
struct BucketAccumulator {
    bucket_start: i64,
    count: u32,
    cpu_sum: f64,
    ram_sum: f64,
    gpu_sum: f64,
    gpu_count: u32,
    def_sum: f64,
    def_peak: f32,
    av_sum: f64,
    disk_r_sum: f64,
    disk_w_sum: f64,
    net_d_sum: f64,
    net_u_sum: f64,
}

impl BucketAccumulator {
    fn reset(&mut self, start: i64) {
        *self = Self {
            bucket_start: start,
            ..Default::default()
        };
    }

    fn add(&mut self, pt: &PerfHistoryPoint) {
        self.count += 1;
        self.cpu_sum += pt.cpu_percent as f64;
        self.ram_sum += pt.ram_percent as f64;
        if pt.gpu_percent >= 0.0 {
            self.gpu_sum += pt.gpu_percent as f64;
            self.gpu_count += 1;
        }
        self.def_sum += pt.defender_cpu_percent as f64;
        if pt.defender_cpu_percent > self.def_peak {
            self.def_peak = pt.defender_cpu_percent;
        }
        self.av_sum += pt.minimalad_cpu_percent as f64;
        self.disk_r_sum += pt.disk_read_mbps as f64;
        self.disk_w_sum += pt.disk_write_mbps as f64;
        self.net_d_sum += pt.net_down_kbps as f64;
        self.net_u_sum += pt.net_up_kbps as f64;
    }

    fn finish(&self, ts: i64) -> (PerfHistoryPoint, f32, f32) {
        let n = self.count.max(1) as f64;
        let def_avg = (self.def_sum / n) as f32;
        let pt = PerfHistoryPoint {
            timestamp_unix_secs: ts,
            cpu_percent: (self.cpu_sum / n) as f32,
            ram_percent: (self.ram_sum / n) as f32,
            gpu_percent: if self.gpu_count > 0 {
                (self.gpu_sum / self.gpu_count as f64) as f32
            } else {
                -1.0
            },
            defender_cpu_percent: def_avg,
            minimalad_cpu_percent: (self.av_sum / n) as f32,
            disk_read_mbps: (self.disk_r_sum / n) as f32,
            disk_write_mbps: (self.disk_w_sum / n) as f32,
            net_down_kbps: (self.net_d_sum / n) as f32,
            net_up_kbps: (self.net_u_sum / n) as f32,
            _pad: 0,
        };
        (pt, def_avg, self.def_peak)
    }
}

/// 3-tier zero-GC circular history store covering 60s / 5m / 30m / 24h (~120 KB total RAM).
pub struct MultiTierHistoryStore {
    tier1: RingBuffer<PerfHistoryPoint>, // 360 x 1s (6 min)
    tier2: RingBuffer<PerfHistoryPoint>, // 180 x 10s (30 min)
    tier3: RingBuffer<PerfHistoryPoint>, // 1440 x 60s (24 h)
    tier3_def_avgs: RingBuffer<f32>,
    tier3_def_peaks: RingBuffer<f32>,
    t2_acc: BucketAccumulator,
    t3_acc: BucketAccumulator,
    retention_hours: u32,
    cached_24h_avg: f64,
    cached_24h_peak: f64,
}

impl MultiTierHistoryStore {
    pub fn new(retention_hours: u32) -> Self {
        Self {
            tier1: RingBuffer::new(360),
            tier2: RingBuffer::new(180),
            tier3: RingBuffer::new(1440),
            tier3_def_avgs: RingBuffer::new(1440),
            tier3_def_peaks: RingBuffer::new(1440),
            t2_acc: BucketAccumulator::default(),
            t3_acc: BucketAccumulator::default(),
            retention_hours: retention_hours.clamp(1, 24),
            cached_24h_avg: 0.0,
            cached_24h_peak: 0.0,
        }
    }

    pub fn set_retention_hours(&mut self, hours: u32) {
        self.retention_hours = hours.clamp(1, 24);
    }

    pub fn push_snapshot(&mut self, snap: &PerfSnapshot) {
        let ts = snap.timestamp_unix_ms / 1000;
        let pt = PerfHistoryPoint {
            timestamp_unix_secs: ts,
            cpu_percent: snap.cpu_percent as f32,
            ram_percent: snap.ram_percent as f32,
            gpu_percent: snap.gpu_percent.map_or(-1.0, |v| v as f32),
            defender_cpu_percent: snap.defender_cpu_percent as f32,
            minimalad_cpu_percent: snap.minimalad_cpu_percent as f32,
            disk_read_mbps: (snap.disk_read_bytes_per_sec / (1024.0 * 1024.0)) as f32,
            disk_write_mbps: (snap.disk_write_bytes_per_sec / (1024.0 * 1024.0)) as f32,
            net_down_kbps: (snap.net_download_bytes_per_sec / 1024.0) as f32,
            net_up_kbps: (snap.net_upload_bytes_per_sec / 1024.0) as f32,
            _pad: 0,
        };
        self.push_point(pt);
    }

    pub fn push_point(&mut self, pt: PerfHistoryPoint) {
        self.tier1.push(pt);

        // Tier 2: 10-second buckets
        if self.t2_acc.count == 0 {
            self.t2_acc.reset(pt.timestamp_unix_secs);
        } else if pt.timestamp_unix_secs - self.t2_acc.bucket_start >= 10 {
            let (avg_pt, _, _) = self.t2_acc.finish(pt.timestamp_unix_secs);
            self.tier2.push(avg_pt);
            self.t2_acc.reset(pt.timestamp_unix_secs);
        }
        self.t2_acc.add(&pt);

        // Tier 3: 60-second buckets
        if self.t3_acc.count == 0 {
            self.t3_acc.reset(pt.timestamp_unix_secs);
        } else if pt.timestamp_unix_secs - self.t3_acc.bucket_start >= 60 {
            let (avg_pt, def_avg, def_peak) = self.t3_acc.finish(pt.timestamp_unix_secs);
            self.tier3.push(avg_pt);
            self.tier3_def_avgs.push(def_avg);
            self.tier3_def_peaks.push(def_peak);
            self.recompute_24h_cache();
            self.t3_acc.reset(pt.timestamp_unix_secs);
        }
        self.t3_acc.add(&pt);
    }

    fn recompute_24h_cache(&mut self) {
        let max_minutes = (self.retention_hours as usize) * 60;
        let n = self.tier3_def_avgs.len().min(max_minutes);
        if n == 0 {
            self.cached_24h_avg = 0.0;
            self.cached_24h_peak = 0.0;
            return;
        }
        let skip = self.tier3_def_avgs.len() - n;
        let sum: f64 = self
            .tier3_def_avgs
            .iter()
            .skip(skip)
            .map(|v| v as f64)
            .sum();
        let peak: f32 = self
            .tier3_def_peaks
            .iter()
            .skip(skip)
            .fold(0.0f32, f32::max);
        self.cached_24h_avg = sum / n as f64;
        self.cached_24h_peak = peak as f64;
    }

    /// Returns rolling 24-hour `(avg_cpu, peak_cpu)` for Microsoft Defender (`MsMpEng.exe`).
    pub fn defender_24h_stats(&self) -> (f64, f64) {
        let live_peak = self.t3_acc.def_peak as f64;
        let peak = self.cached_24h_peak.max(live_peak);
        let completed = self.tier3_def_avgs.len();
        if completed == 0 {
            let avg = if self.t3_acc.count > 0 {
                self.t3_acc.def_sum / self.t3_acc.count as f64
            } else {
                0.0
            };
            (avg, peak)
        } else if self.t3_acc.count > 0 {
            let cur_avg = self.t3_acc.def_sum / self.t3_acc.count as f64;
            let total = (completed as f64) * self.cached_24h_avg + cur_avg;
            (total / (completed + 1) as f64, peak)
        } else {
            (self.cached_24h_avg, peak)
        }
    }

    /// Zero-allocation sparkline extraction from Tier 1.
    pub fn copy_recent_sparkline(&self, dst: &mut [PerfHistoryPoint]) -> usize {
        self.tier1.copy_recent_to(dst)
    }

    pub fn query(&self, range: HistoryRange) -> Vec<PerfHistoryPoint> {
        let mut out = Vec::new();
        match range {
            HistoryRange::Seconds60 => {
                self.tier1.copy_all_to(&mut out);
                if let Some(last) = out.last().map(|p| p.timestamp_unix_secs) {
                    out.retain(|p| last - p.timestamp_unix_secs <= 60);
                }
            }
            HistoryRange::Minutes5 => {
                self.tier1.copy_all_to(&mut out);
                if let Some(last) = out.last().map(|p| p.timestamp_unix_secs) {
                    out.retain(|p| last - p.timestamp_unix_secs <= 300);
                }
            }
            HistoryRange::Minutes30 => {
                if self.tier2.len() >= 2 {
                    self.tier2.copy_all_to(&mut out);
                } else {
                    self.tier1.copy_all_to(&mut out);
                }
            }
            HistoryRange::Hours24 => {
                if self.tier3.len() >= 2 {
                    self.tier3.copy_all_to(&mut out);
                    let limit = (self.retention_hours as usize) * 60;
                    if out.len() > limit {
                        let start = out.len() - limit;
                        out.drain(..start);
                    }
                } else if self.tier2.len() >= 2 {
                    self.tier2.copy_all_to(&mut out);
                } else {
                    self.tier1.copy_all_to(&mut out);
                }
            }
        }
        out
    }

    /// Exports history as UTF-8 with BOM matching exact C# CSV schema.
    pub fn export_csv(&self, path: &Path, range: HistoryRange) -> std::io::Result<usize> {
        let points = self.query(range);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut f = std::fs::File::create(path)?;
        // UTF-8 BOM
        f.write_all(&[0xEF, 0xBB, 0xBF])?;
        writeln!(
            f,
            "TimestampUtc,CpuPercent,RamPercent,GpuPercent,DefenderCpuPercent,MinimalAdCpuPercent,DiskReadMBps,DiskWriteMBps,NetDownKBps,NetUpKBps"
        )?;
        for pt in &points {
            let gpu = if pt.gpu_percent < 0.0 {
                "N/A".to_string()
            } else {
                format!("{:.2}", pt.gpu_percent)
            };
            writeln!(
                f,
                "{},{:.2},{:.2},{},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2}",
                format_unix_iso_utc(pt.timestamp_unix_secs),
                pt.cpu_percent,
                pt.ram_percent,
                gpu,
                pt.defender_cpu_percent,
                pt.minimalad_cpu_percent,
                pt.disk_read_mbps,
                pt.disk_write_mbps,
                pt.net_down_kbps,
                pt.net_up_kbps
            )?;
        }
        Ok(points.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_tracks_24h_defender_stats_and_exports_csv() {
        let mut store = MultiTierHistoryStore::new(24);
        for i in 0..75i64 {
            let def = if i == 30 { 42.5 } else { 1.5 };
            store.push_point(PerfHistoryPoint {
                timestamp_unix_secs: 1_700_000_000 + i,
                cpu_percent: 25.0,
                ram_percent: 50.0,
                gpu_percent: -1.0,
                defender_cpu_percent: def,
                minimalad_cpu_percent: 0.02,
                disk_read_mbps: 1.2,
                disk_write_mbps: 0.4,
                net_down_kbps: 10.0,
                net_up_kbps: 2.0,
                _pad: 0,
            });
        }
        let (avg, peak) = store.defender_24h_stats();
        assert!(avg > 1.0 && avg < 5.0);
        assert!((peak - 42.5).abs() < 0.01);

        let csv_path = std::env::temp_dir().join(format!("mad_hist_{}.csv", std::process::id()));
        let count = store.export_csv(&csv_path, HistoryRange::Minutes5).unwrap();
        assert_eq!(count, 75);
        let text = std::fs::read_to_string(&csv_path).unwrap();
        assert!(text.contains("TimestampUtc,CpuPercent,RamPercent,GpuPercent"));
        assert!(text.contains(",N/A,"));
        let _ = std::fs::remove_file(&csv_path);
    }
}
