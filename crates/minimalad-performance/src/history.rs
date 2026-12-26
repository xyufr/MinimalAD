//! Ring buffers with three resolutions, for views from one minute to 24 hours in about 110 KB.

use std::fmt::Write;
use std::path::Path;

use minimalad_core::format::{INVARIANT, fill};
use minimalad_core::time::{TICKS_PER_SECOND, Ticks};

use crate::models::{HISTORY_FIELDS, HistoryPoint, HistoryRange};

/// Keeps the newest `capacity` items. Never allocates after construction.
pub struct RingBuffer<T> {
    items: Vec<T>,
    capacity: usize,
    /// Where the next item goes once the buffer is full.
    head: usize,
}

impl<T: Copy> RingBuffer<T> {
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0);
        Self { items: Vec::with_capacity(capacity), capacity, head: 0 }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn push(&mut self, item: T) {
        if self.items.len() < self.capacity {
            self.items.push(item);
        } else {
            self.items[self.head] = item;
            self.head = (self.head + 1) % self.capacity;
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.head = 0;
    }

    /// The newest `count` items, oldest first.
    pub fn recent(&self, count: usize) -> impl Iterator<Item = &T> {
        let (newer, older) = self.items.split_at(self.head);
        older.iter().chain(newer).skip(self.len().saturating_sub(count))
    }

    /// Fills `out` with the newest items, oldest first. Returns how many were copied.
    pub fn copy_recent(&self, out: &mut [T]) -> usize {
        let count = out.len().min(self.len());
        for (slot, item) in out.iter_mut().zip(self.recent(count)) {
            *slot = *item;
        }
        count
    }
}

/// Averages the samples of one bucket, leaving out values that were not measured.
#[derive(Default)]
struct Bucket {
    start: Option<Ticks>,
    sums: [f64; HISTORY_FIELDS],
    counts: [u32; HISTORY_FIELDS],
    defender_peak: f32,
}

impl Bucket {
    fn add(&mut self, point: &HistoryPoint) {
        self.start.get_or_insert(point.time);
        for (i, value) in point.values().into_iter().enumerate() {
            if value >= 0.0 {
                self.sums[i] += f64::from(value);
                self.counts[i] += 1;
            }
        }
        self.defender_peak = self.defender_peak.max(point.defender_cpu);
    }

    fn average(&self, field: usize) -> Option<f64> {
        (self.counts[field] > 0).then(|| self.sums[field] / f64::from(self.counts[field]))
    }

    /// The averages and the Defender peak once the bucket spans `seconds`. The next bucket starts at `now`.
    fn finish(&mut self, now: Ticks, seconds: i64) -> Option<(HistoryPoint, f32)> {
        if now.0 - self.start?.0 < seconds * TICKS_PER_SECOND {
            return None;
        }
        let averages = std::array::from_fn(|i| self.average(i).map_or(-1.0, |v| v as f32));
        let peak = self.defender_peak;
        *self = Bucket { start: Some(now), ..Default::default() };
        Some((HistoryPoint::from_values(now, averages), peak))
    }
}

const DEFENDER_FIELD: usize = 3;

pub struct HistoryStore {
    /// Every sample: 5 minutes at the fastest interval of 500 ms.
    samples: RingBuffer<HistoryPoint>,
    /// 10 s averages for 30 minutes.
    tens: RingBuffer<HistoryPoint>,
    /// 60 s averages for 24 hours, with the Defender peak of each minute.
    minutes: RingBuffer<(HistoryPoint, f32)>,
    ten: Bucket,
    minute: Bucket,
    retention_hours: usize,
    /// Sum, count and peak of Defender CPU over the finished minutes.
    defender: (f64, usize, f32),
}

impl HistoryStore {
    pub fn new(retention_hours: i32) -> Self {
        Self {
            samples: RingBuffer::new(600),
            tens: RingBuffer::new(180),
            minutes: RingBuffer::new(1440),
            ten: Bucket::default(),
            minute: Bucket::default(),
            retention_hours: retention_hours.clamp(1, 24) as usize,
            defender: (0.0, 0, 0.0),
        }
    }

    pub fn set_retention_hours(&mut self, hours: i32) {
        self.retention_hours = hours.clamp(1, 24) as usize;
        self.sum_defender();
    }

    pub fn add(&mut self, point: HistoryPoint) {
        self.samples.push(point);
        self.ten.add(&point);
        if let Some((average, _)) = self.ten.finish(point.time, 10) {
            self.tens.push(average);
        }
        self.minute.add(&point);
        if let Some(minute) = self.minute.finish(point.time, 60) {
            self.minutes.push(minute);
            self.sum_defender();
        }
    }

    fn sum_defender(&mut self) {
        self.defender = self
            .minutes
            .recent(self.retention_hours * 60)
            .fold((0.0, 0, 0f32), |(sum, n, top), (p, peak)| (sum + f64::from(p.defender_cpu), n + 1, top.max(*peak)));
    }

    /// Average and peak Defender CPU within the retention time, including the minute that is still running.
    pub fn defender_stats(&self) -> (f64, f64) {
        let (mut sum, mut count, peak) = self.defender;
        if let Some(current) = self.minute.average(DEFENDER_FIELD) {
            sum += current;
            count += 1;
        }
        let average = if count > 0 { sum / count as f64 } else { 0.0 };
        (average, f64::from(peak.max(self.minute.defender_peak)))
    }

    pub fn range(&self, range: HistoryRange) -> Vec<HistoryPoint> {
        self.range_at(range, Ticks::now())
    }

    fn range_at(&self, range: HistoryRange, now: Ticks) -> Vec<HistoryPoint> {
        let hour = 3600;
        let retention = self.retention_hours as i64 * hour;
        let (seconds, longest_tier) = match range {
            HistoryRange::Seconds60 => (60, 0),
            HistoryRange::Minutes5 => (300, 0),
            HistoryRange::Minutes30 => (1800, 1),
            HistoryRange::Hours24 => (24 * hour, 2),
        };
        let cutoff = Ticks(now.0 - seconds.min(retention) * TICKS_PER_SECOND);
        let kept = |p: &HistoryPoint| p.time >= cutoff;
        // Shortly after the start the coarse buffers are still empty, so a finer one is shown.
        if longest_tier == 2 && self.minutes.len() >= 2 {
            self.minutes.recent(usize::MAX).map(|(p, _)| *p).filter(kept).collect()
        } else if longest_tier >= 1 && self.tens.len() >= 2 {
            self.tens.recent(usize::MAX).copied().filter(kept).collect()
        } else {
            self.samples.recent(usize::MAX).copied().filter(kept).collect()
        }
    }

    /// The newest samples, oldest first, for the small graphs on the taskbar. Does not allocate.
    pub fn copy_recent(&self, out: &mut [HistoryPoint]) -> usize {
        self.samples.copy_recent(out)
    }

    pub fn clear(&mut self) {
        *self = Self::new(self.retention_hours as i32);
    }
}

/// The CSV format of the C# version: UTF-8 with BOM, CRLF, invariant numbers, N/A for missing values.
pub fn write_csv(path: &Path, points: &[HistoryPoint]) -> std::io::Result<()> {
    let mut text = String::with_capacity(points.len() * 96 + 160);
    text.push_str("\u{feff}TimestampUtc,CpuPercent,RamPercent,GpuPercent,DefenderCpuPercent,MinimalAdCpuPercent,");
    text.push_str("DiskReadMBps,DiskWriteMBps,NetDownKBps,NetUpKBps\r\n");
    for point in points {
        let c = point.time.calendar();
        // Writing to a String cannot fail.
        let _ = write!(
            text,
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:07}+00:00",
            c.year, c.month, c.day, c.hour, c.minute, c.second, c.fraction
        );
        for value in point.values() {
            text.push(',');
            if value >= 0.0 {
                text.push_str(&fill("{0:0.00}", &[value.into()], INVARIANT));
            } else {
                text.push_str("N/A");
            }
        }
        text.push_str("\r\n");
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(start: Ticks, second: i32) -> HistoryPoint {
        HistoryPoint {
            time: start.plus_seconds(f64::from(second)),
            cpu: 20.0 + (second % 10) as f32,
            ram: 55.0,
            gpu: -1.0,
            defender_cpu: if second == 30 { 42.5 } else { 2.0 },
            minimalad_cpu: 0.05,
            disk_read_mb: 1.2,
            disk_write_mb: 0.5,
            net_down_kb: 120.0,
            net_up_kb: 15.0,
        }
    }

    #[test]
    fn ring_buffer_drops_the_oldest_and_keeps_the_order() {
        let mut ring = RingBuffer::new(4);
        (1..=6).for_each(|i| ring.push(i));
        assert_eq!(ring.len(), 4);
        assert_eq!(ring.recent(usize::MAX).copied().collect::<Vec<_>>(), [3, 4, 5, 6]);
        let mut last = [0; 2];
        assert_eq!(ring.copy_recent(&mut last), 2);
        assert_eq!(last, [5, 6]);
        ring.clear();
        ring.push(9);
        let mut more = [0; 3];
        assert_eq!(ring.copy_recent(&mut more), 1);
        assert_eq!(more[0], 9);
    }

    #[test]
    fn tracks_defender_and_exports_csv() {
        let mut store = HistoryStore::new(24);
        let start = Ticks::now().plus_seconds(-120.0);
        (0..75).for_each(|i| store.add(sample(start, i)));
        let (average, peak) = store.defender_stats();
        assert!(average > 0.0 && average < 42.5, "{average}");
        assert_eq!(peak, 42.5);

        let dir = std::env::temp_dir().join(format!("minimalad-history-{}", std::process::id()));
        let path = dir.join("history.csv");
        write_csv(&path, &store.range(HistoryRange::Minutes5)).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        let lines: Vec<_> = text.split("\r\n").collect();
        assert_eq!(lines.len(), 77);
        assert!(lines[0].starts_with("\u{feff}TimestampUtc,CpuPercent,RamPercent,GpuPercent,DefenderCpuPercent"));
        let (time, values) = lines[1].split_once(',').unwrap();
        assert_eq!(values, "20.00,55.00,N/A,2.00,0.05,1.20,0.50,120.00,15.00");
        assert_eq!((time.len(), Ticks::parse_iso(time)), (33, Some(start)));
    }

    #[test]
    fn each_range_uses_its_resolution_and_the_retention() {
        let mut store = HistoryStore::new(24);
        let start = Ticks::parse_iso("2026-01-01T00:00:00Z").unwrap();
        let seconds = 3 * 3600;
        (0..=seconds).for_each(|i| store.add(sample(start, i)));
        let now = start.plus_seconds(f64::from(seconds));
        assert_eq!(store.range_at(HistoryRange::Seconds60, now).len(), 61);
        assert_eq!(store.range_at(HistoryRange::Minutes5, now).len(), 301);
        assert_eq!(store.range_at(HistoryRange::Minutes30, now).len(), 180);
        assert_eq!(store.range_at(HistoryRange::Hours24, now).len(), 180);
        assert_eq!(store.defender_stats().1, 42.5);
        store.set_retention_hours(1);
        assert_eq!(store.range_at(HistoryRange::Hours24, now).len(), 61);
        assert_eq!(store.defender_stats().1, 2.0);
    }
}
