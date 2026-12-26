use minimalad_core::format::now_iso_utc;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Wire-compatible with C# `scan-cache.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct CachedScanEntry {
    pub file_path: String,
    pub file_size: u64,
    pub last_write_utc_ticks: i64,
    pub database_version: String,
    pub is_clean: bool,
    pub threat_name: Option<String>,
    pub scanned_utc: String,
}

pub struct FileScanCache {
    path: PathBuf,
    max_entries: usize,
    entries: RwLock<HashMap<String, CachedScanEntry>>,
    hits: AtomicU64,
    misses: AtomicU64,
}

impl FileScanCache {
    pub fn load_or_new(path: impl AsRef<Path>, max_entries: usize) -> Self {
        let path = path.as_ref().to_path_buf();
        let max_entries = max_entries.max(100);
        let mut map = HashMap::new();
        if let Ok(raw) = fs::read_to_string(&path)
            && let Ok(list) =
                serde_json::from_str::<Vec<CachedScanEntry>>(raw.trim_start_matches('\u{feff}'))
        {
            for e in list {
                map.insert(normalize_key(&e.file_path), e);
            }
        }
        Self {
            path,
            max_entries,
            entries: RwLock::new(map),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        }
    }

    pub fn try_get_valid(
        &self,
        file_path: &str,
        file_size: u64,
        last_write_utc_ticks: i64,
        db_version: &str,
    ) -> Option<CachedScanEntry> {
        let key = normalize_key(file_path);
        let guard = self.entries.read();
        if let Some(entry) = guard.get(&key)
            && entry.file_size == file_size
            && entry.last_write_utc_ticks == last_write_utc_ticks
            && entry.database_version == db_version
        {
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Some(entry.clone());
        }
        self.misses.fetch_add(1, Ordering::Relaxed);
        None
    }

    pub fn put(
        &self,
        file_path: &str,
        file_size: u64,
        last_write_utc_ticks: i64,
        db_version: &str,
        is_clean: bool,
        threat_name: Option<String>,
    ) {
        let key = normalize_key(file_path);
        let entry = CachedScanEntry {
            file_path: file_path.to_string(),
            file_size,
            last_write_utc_ticks,
            database_version: db_version.to_string(),
            is_clean,
            threat_name,
            scanned_utc: now_iso_utc(),
        };
        let mut guard = self.entries.write();
        guard.insert(key, entry);
        if guard.len() > self.max_entries {
            let target = (self.max_entries * 9) / 10;
            let mut items: Vec<(String, String)> = guard
                .iter()
                .map(|(k, v)| (k.clone(), v.scanned_utc.clone()))
                .collect();
            items.sort_by(|a, b| a.1.cmp(&b.1));
            let to_remove = guard.len().saturating_sub(target);
            for (k, _) in items.into_iter().take(to_remove) {
                guard.remove(&k);
            }
        }
    }

    pub fn invalidate(&self, file_path: &str) {
        self.entries.write().remove(&normalize_key(file_path));
    }

    pub fn clear(&self) {
        self.entries.write().clear();
        self.hits.store(0, Ordering::Relaxed);
        self.misses.store(0, Ordering::Relaxed);
    }

    pub fn len(&self) -> usize {
        self.entries.read().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn hits(&self) -> u64 {
        self.hits.load(Ordering::Relaxed)
    }

    pub fn misses(&self) -> u64 {
        self.misses.load(Ordering::Relaxed)
    }

    pub fn save(&self) -> std::io::Result<()> {
        let list: Vec<CachedScanEntry> = self.entries.read().values().cloned().collect();
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string(&list)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, json.as_bytes())?;
        fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}

fn normalize_key(path: &str) -> String {
    path.replace('/', "\\").to_ascii_lowercase()
}

/// Converts a `SystemTime` to .NET UTC ticks (100-ns intervals since 0001-01-01) for C# cache compatibility.
pub fn system_time_to_dotnet_ticks(t: std::time::SystemTime) -> i64 {
    const EPOCH_DIFF_SECS: i64 = 62_135_596_800; // 1970-01-01 - 0001-01-01
    match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => {
            (d.as_secs() as i64 + EPOCH_DIFF_SECS) * 10_000_000 + (d.subsec_nanos() as i64 / 100)
        }
        Err(_) => 0,
    }
}
