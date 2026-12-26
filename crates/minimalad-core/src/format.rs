use std::time::{SystemTime, UNIX_EPOCH};

/// Formats byte sizes cleanly (`0 B`, `12.4 KB`, `1.85 MB`, `23.9 GB`, `1.20 TB`).
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Formats throughput in bytes/sec (`0 B/s`, `439 B/s`, `170 KB/s`, `19.2 MB/s`, `1.4 GB/s`).
pub fn format_rate(bytes_per_sec: f64) -> String {
    let v = bytes_per_sec.max(0.0);
    if v >= 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} GB/s", v / (1024.0 * 1024.0 * 1024.0))
    } else if v >= 1024.0 * 1024.0 {
        format!("{:.1} MB/s", v / (1024.0 * 1024.0))
    } else if v >= 1024.0 {
        format!("{:.0} KB/s", v / 1024.0)
    } else {
        format!("{:.0} B/s", v)
    }
}

/// Compact taskbar throughput (`19M`, `420K`, `0B`).
pub fn format_rate_compact(bytes_per_sec: f64) -> String {
    let v = bytes_per_sec.max(0.0);
    if v >= 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1}G", v / (1024.0 * 1024.0 * 1024.0))
    } else if v >= 1024.0 * 1024.0 {
        format!("{:.1}M", v / (1024.0 * 1024.0))
    } else if v >= 1024.0 {
        format!("{:.0}K", v / 1024.0)
    } else {
        format!("{:.0}B", v)
    }
}

/// Formats integer with thousands separators (`11,642`).
pub fn format_int_commas(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

/// Formats a Unix timestamp in seconds as ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SSZ`) without external crates.
pub fn format_unix_iso_utc(unix_secs: i64) -> String {
    let secs_per_day = 86_400i64;
    let days = unix_secs.div_euclid(secs_per_day);
    let rem = unix_secs.rem_euclid(secs_per_day);
    let h = rem / 3600;
    let m = (rem % 3600) / 60;
    let s = rem % 60;
    let (y, mo, d) = civil_from_days(days);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn now_iso_utc() -> String {
    format_unix_iso_utc(now_unix_secs())
}

pub fn format_timestamp_filename() -> String {
    let secs = now_unix_secs();
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, mo, d) = civil_from_days(days);
    let h = rem / 3600;
    let m = (rem % 3600) / 60;
    let s = rem % 60;
    format!("{y:04}{mo:02}{d:02}_{h:02}{m:02}{s:02}")
}

/// Howard Hinnant's civil-from-days algorithm (exact proleptic Gregorian).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting_helpers() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(1024 * 1024 * 12), "12.0 MB");
        assert_eq!(format_int_commas(11642), "11,642");
        assert_eq!(format_unix_iso_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_unix_iso_utc(1_766_361_600), "2025-12-22T00:00:00Z");
    }
}
