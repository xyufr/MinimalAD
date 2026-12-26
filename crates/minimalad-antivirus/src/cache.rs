//! Remembers scanned files, so that an unchanged file is not read again.
//!
//! The file `scan-cache.json` has the format of the C# version, with the full path of every entry. In memory an
//! entry is only 40 bytes: the path is replaced by a hash. A path is kept until it has been written, and when the
//! file is rewritten the paths of older entries are copied over from the previous file.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, UNIX_EPOCH};

use minimalad_core::time::Ticks;
use parking_lot::Mutex;
use serde::de::{SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::access::{is_owned_by_admins, is_privileged};

/// A larger file is not a cache this program wrote.
const FILE_LIMIT: u64 = 256 * 1024 * 1024;
const SAVE_INTERVAL: Duration = Duration::from_secs(30);
/// Bytes of an entry in the file.
const TYPICAL_ENTRY: usize = 250;
const CLEAN: u16 = 0;

type Key = [u8; 16];

#[derive(Clone, Copy)]
struct Entry {
    size: u64,
    modified: i64,
    /// Unix time. Seconds are enough to find the oldest entries.
    scanned: u32,
    version: u16,
    /// 0 for a clean file, otherwise the threat name plus one.
    threat: u16,
}

/// An entry in the file. `S` is `&str` for writing and `String` for reading.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Stored<S> {
    file_path: S,
    file_size: i64,
    last_write_utc_ticks: i64,
    database_version: S,
    is_clean: bool,
    threat_name: Option<S>,
    #[serde(default)]
    scanned_utc: Ticks,
}

#[derive(Default)]
struct Inner {
    entries: HashMap<Key, Entry>,
    /// Paths that are not in the file yet.
    unsaved: HashMap<Key, Box<str>>,
    versions: Vec<Box<str>>,
    threats: Vec<Box<str>>,
    dirty: bool,
}

/// Index of `text`, which is added when it is new. `None` when the table is full.
fn intern(table: &mut Vec<Box<str>>, text: &str) -> Option<u16> {
    // The newest is by far the most likely.
    if let Some(at) = table.iter().rposition(|t| **t == *text) {
        return Some(at as u16);
    }
    if table.len() >= usize::from(u16::MAX) - 1 {
        return None;
    }
    table.push(text.into());
    Some(table.len() as u16 - 1)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedVerdict {
    pub threat: Option<String>,
    pub is_clean: bool,
}

pub struct ScanCache {
    file: Option<PathBuf>,
    max_entries: usize,
    inner: Mutex<Inner>,
    saving: Mutex<Option<Instant>>,
    hits: AtomicU64,
    misses: AtomicU64,
}

fn key_of(path: &str) -> Key {
    let hash = Sha256::digest(path.to_lowercase());
    let mut key = [0; 16];
    key.copy_from_slice(&hash[..16]);
    key
}

impl ScanCache {
    /// `file` is where the cache is kept between runs, if at all.
    pub fn new(file: Option<PathBuf>, max_entries: i32) -> Self {
        let cache = Self {
            file,
            max_entries: max_entries.clamp(100, 500_000) as usize,
            inner: Mutex::default(),
            saving: Mutex::new(None),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        };
        cache.load();
        cache
    }

    pub fn len(&self) -> usize {
        self.inner.lock().entries.len()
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

    /// The verdict for a full path, if size, time of change and signatures are still the same.
    pub fn get(&self, path: &str, size: u64, modified: Ticks, version: &str) -> Option<CachedVerdict> {
        let key = key_of(path);
        let inner = self.inner.lock();
        let found = inner.entries.get(&key).filter(|e| {
            e.size == size && e.modified == modified.0 && *inner.versions[usize::from(e.version)] == *version
        });
        let Some(entry) = found else {
            self.misses.fetch_add(1, Ordering::Relaxed);
            return None;
        };
        self.hits.fetch_add(1, Ordering::Relaxed);
        let threat = entry.threat.checked_sub(1).map(|t| inner.threats[usize::from(t)].to_string());
        Some(CachedVerdict { is_clean: entry.threat == CLEAN, threat: threat.filter(|t| !t.is_empty()) })
    }

    /// `threat` is `None` for a clean file.
    pub fn put(&self, path: &str, size: u64, modified: Ticks, version: &str, threat: Option<&str>) {
        let key = key_of(path);
        let mut inner = self.inner.lock();
        if inner.insert(key, size, modified.0, version, threat, Ticks::now()) {
            inner.unsaved.insert(key, path.into());
            inner.dirty = true;
            if inner.entries.len() > self.max_entries {
                inner.trim(self.max_entries);
            }
        }
    }

    pub fn invalidate(&self, path: &str) {
        let key = key_of(path);
        let mut inner = self.inner.lock();
        inner.unsaved.remove(&key);
        inner.dirty |= inner.entries.remove(&key).is_some();
    }

    pub fn clear(&self) {
        *self.inner.lock() = Inner { dirty: true, ..Inner::default() };
        self.hits.store(0, Ordering::Relaxed);
        self.misses.store(0, Ordering::Relaxed);
    }

    /// Writes the file if anything changed. Failing is fine: files are then scanned again after a restart.
    pub fn save(&self) {
        let Some(file) = &self.file else { return };
        let mut last = self.saving.lock();
        let mut unsaved = {
            let mut inner = self.inner.lock();
            if !inner.dirty {
                return;
            }
            inner.dirty = false;
            std::mem::take(&mut inner.unsaved)
        };
        if self.write(file, &mut unsaved).is_err() {
            let mut inner = self.inner.lock();
            inner.dirty = true;
            for (key, path) in unsaved {
                inner.unsaved.entry(key).or_insert(path);
            }
        }
        *last = Some(Instant::now());
    }

    /// Like [`save`](Self::save), but at most every 30 seconds. Something must call `save` later.
    pub fn save_soon(&self) {
        if self.saving.lock().is_none_or(|last| last.elapsed() >= SAVE_INTERVAL) {
            self.save();
        }
    }

    fn write(&self, file: &Path, unsaved: &mut HashMap<Key, Box<str>>) -> io::Result<()> {
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let mut name = file.file_name().unwrap_or_default().to_os_string();
        name.push(".tmp");
        let temporary = file.with_file_name(name);
        // Never write into a file that somebody else prepared.
        match std::fs::remove_file(&temporary) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let created = OpenOptions::new().write(true).create_new(true).open(&temporary)?;
        let mut out = BufWriter::with_capacity(64 * 1024, created);
        out.write_all(b"[")?;
        let mut first = true;
        let mut result = Ok(());
        let mut write = |key: &Key, path: &str| -> io::Result<()> {
            let inner = self.inner.lock();
            let Some(entry) = inner.entries.get(key) else { return Ok(()) };
            if !std::mem::take(&mut first) {
                out.write_all(b",")?;
            }
            let stored = Stored {
                file_path: path,
                file_size: entry.size as i64,
                last_write_utc_ticks: entry.modified,
                database_version: &*inner.versions[usize::from(entry.version)],
                is_clean: entry.threat == CLEAN,
                threat_name: entry
                    .threat
                    .checked_sub(1)
                    .map(|t| &*inner.threats[usize::from(t)])
                    .filter(|t| !t.is_empty()),
                scanned_utc: Ticks::from_system(UNIX_EPOCH + Duration::from_secs(entry.scanned.into())),
            };
            serde_json::to_writer(&mut out, &stored).map_err(io::Error::from)
        };
        if self.file_is_trusted(file) {
            // Reading stops at the first damaged entry; those after it are scanned again some day.
            let _ = for_each_stored(file, |stored| {
                let key = key_of(&stored.file_path);
                if result.is_ok() {
                    result = write(&key, &stored.file_path);
                    if result.is_ok() {
                        unsaved.remove(&key);
                    }
                }
            });
        }
        result?;
        for (key, path) in unsaved.iter() {
            write(key, path)?;
        }
        out.write_all(b"]")?;
        out.into_inner().map_err(|e| e.into_error())?;
        std::fs::rename(&temporary, file)
    }

    /// The service must not believe a cache that a user could have written: it can call malware clean.
    fn file_is_trusted(&self, file: &Path) -> bool {
        !is_privileged() || is_owned_by_admins(file)
    }

    fn load(&self) {
        let Some(file) = &self.file else { return };
        if !self.file_is_trusted(file) {
            return;
        }
        let mut inner = self.inner.lock();
        let max = self.max_entries;
        // Growing step by step would leave holes of several megabytes behind.
        let length = file.metadata().map_or(0, |m| m.len()) as usize;
        inner.entries.reserve((length / TYPICAL_ENTRY).min(max));
        let _ = for_each_stored(file, |stored| {
            if inner.entries.len() < max && !stored.file_path.trim().is_empty() {
                let threat = (!stored.is_clean).then(|| stored.threat_name.as_deref().unwrap_or_default());
                inner.insert(
                    key_of(&stored.file_path),
                    stored.file_size as u64,
                    stored.last_write_utc_ticks,
                    &stored.database_version,
                    threat,
                    stored.scanned_utc,
                );
            }
        });
    }
}

impl Inner {
    fn insert(
        &mut self,
        key: Key,
        size: u64,
        modified: i64,
        version: &str,
        threat: Option<&str>,
        scanned: Ticks,
    ) -> bool {
        let threat = match threat {
            None => Some(CLEAN),
            Some(name) => intern(&mut self.threats, name).map(|t| t + 1),
        };
        let (Some(version), Some(threat)) = (intern(&mut self.versions, version), threat) else { return false };
        let scanned = scanned.unix_seconds().clamp(0, u32::MAX.into()) as u32;
        self.entries.insert(key, Entry { size, modified, scanned, version, threat });
        true
    }

    /// Drops the oldest entries until the cache is 90 % full.
    fn trim(&mut self, max: usize) {
        let mut ages: Vec<(u32, Key)> = self.entries.iter().map(|(key, e)| (e.scanned, *key)).collect();
        let remove = ages.len().saturating_sub(max * 9 / 10).clamp(1, ages.len());
        ages.select_nth_unstable(remove - 1);
        for (_, key) in &ages[..remove] {
            self.entries.remove(key);
            self.unsaved.remove(key);
        }
    }
}

/// Reads the array entry by entry, without holding the whole file in memory.
fn for_each_stored(file: &Path, found: impl FnMut(Stored<String>)) -> io::Result<()> {
    struct Each<F>(F);

    impl<'de, F: FnMut(Stored<String>)> Visitor<'de> for Each<F> {
        type Value = ();

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a list of scanned files")
        }

        fn visit_seq<A: SeqAccess<'de>>(mut self, mut list: A) -> Result<(), A::Error> {
            while let Some(entry) = list.next_element::<Stored<String>>()? {
                (self.0)(entry);
            }
            Ok(())
        }
    }

    let file = File::open(file)?;
    if file.metadata()?.len() > FILE_LIMIT {
        return Err(io::Error::from(io::ErrorKind::FileTooLarge));
    }
    let mut json = serde_json::Deserializer::from_reader(BufReader::with_capacity(64 * 1024, file));
    serde::Deserializer::deserialize_seq(&mut json, Each(found)).map_err(io::Error::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::test_support::TempFolder;

    #[test]
    fn hits_need_the_same_file_and_signatures() {
        let cache = ScanCache::new(None, 1000);
        cache.put(r"C:\A.txt", 5, Ticks(7), "v1", None);
        cache.put(r"C:\bad.exe", 5, Ticks(7), "v1", Some("Evil"));
        assert!(cache.get(r"c:\a.TXT", 5, Ticks(7), "v1").unwrap().is_clean);
        assert_eq!(cache.get(r"C:\bad.exe", 5, Ticks(7), "v1").unwrap().threat.as_deref(), Some("Evil"));
        assert!(cache.get(r"C:\A.txt", 6, Ticks(7), "v1").is_none());
        assert!(cache.get(r"C:\A.txt", 5, Ticks(8), "v1").is_none());
        assert!(cache.get(r"C:\A.txt", 5, Ticks(7), "v2").is_none());
        cache.invalidate(r"C:\A.txt");
        assert!(cache.get(r"C:\A.txt", 5, Ticks(7), "v1").is_none());
        assert_eq!((cache.hits(), cache.misses(), cache.len()), (2, 4, 1));
        cache.clear();
        assert_eq!((cache.hits(), cache.misses(), cache.len()), (0, 0, 0));
    }

    #[test]
    fn keeps_the_csharp_file_format_over_several_saves() {
        let folder = TempFolder::new("cache");
        let file = folder.path().join("scan-cache.json");
        // Written by System.Text.Json from the C# record.
        std::fs::write(&file, r#"[{"FilePath":"C:\\\u00E9.txt","FileSize":1,"LastWriteUtcTicks":2,"DatabaseVersion":"v","IsClean":true,"ThreatName":null,"ScannedUtc":"2026-12-22T09:23:24.5+00:00"},{"FilePath":"C:\\b","FileSize":3,"LastWriteUtcTicks":4,"DatabaseVersion":"v","IsClean":false,"ThreatName":"T","ScannedUtc":"2026-12-22T09:23:24+00:00"}]"#).unwrap();
        let cache = ScanCache::new(Some(file.clone()), 1000);
        assert!(cache.get("C:\\é.txt", 1, Ticks(2), "v").unwrap().is_clean);
        assert_eq!(cache.get("C:\\b", 3, Ticks(4), "v").unwrap().threat.as_deref(), Some("T"));
        // Nothing changed, so nothing is written.
        let before = std::fs::read(&file).unwrap();
        cache.save();
        assert_eq!(std::fs::read(&file).unwrap(), before);

        cache.put("C:\\c", 9, Ticks(9), "v2", None);
        cache.put("C:\\B", 5, Ticks(6), "v2", None);
        cache.save();
        cache.put("C:\\d", 9, Ticks(9), "v2", None);
        cache.invalidate("C:\\é.txt");
        cache.save();
        let written: Vec<serde_json::Value> = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        let mut paths: Vec<_> = written.iter().map(|e| e["FilePath"].as_str().unwrap()).collect();
        paths.sort();
        assert_eq!(paths, ["C:\\b", "C:\\c", "C:\\d"]);
        let entry = written.iter().find(|e| e["FilePath"] == "C:\\c").unwrap();
        assert_eq!(entry.as_object().unwrap().len(), 7);
        assert!(entry["ThreatName"].is_null() && entry["IsClean"] == true);

        let again = ScanCache::new(Some(file), 1000);
        assert_eq!(again.len(), 3);
        assert!(again.get("C:\\b", 5, Ticks(6), "v2").unwrap().is_clean);
    }

    #[test]
    fn damaged_files_are_ignored_and_old_entries_make_room() {
        let folder = TempFolder::new("cache-bad");
        let file = folder.path().join("scan-cache.json");
        std::fs::write(&file, "[{\"FilePath\":").unwrap();
        let cache = ScanCache::new(Some(file), 100);
        assert!(cache.is_empty());
        for i in 0..=100 {
            cache.put(&format!("C:\\{i}"), 1, Ticks(1), "v", None);
        }
        assert_eq!(cache.len(), 90);
        cache.save();
        assert_eq!(cache.inner.lock().unsaved.len(), 0);
    }

    /// Prints how much memory a full cache needs. Run with `--ignored --nocapture`.
    #[test]
    #[ignore = "measurement"]
    fn memory_of_fifty_thousand_entries() {
        let folder = TempFolder::new("cache-large");
        let file = folder.path().join("scan-cache.json");
        let private = || minimalad_win32::process::own_memory().private_bytes as f64 / 1_048_576.0;
        let started = private();
        let cache = ScanCache::new(Some(file.clone()), 50_000);
        for i in 0..50_000u64 {
            let path =
                format!(r"C:\Users\someone\Documents\Projects\Example\folder-{}\some-longer-file-name-{i}.dll", i / 50);
            cache.put(&path, i, Ticks(i as i64), "2026.12.22.1", None);
        }
        let full = private();
        let time = Instant::now();
        cache.save();
        let saved = time.elapsed();
        drop(cache);
        let empty = private();
        let time = Instant::now();
        let cache = ScanCache::new(Some(file.clone()), 50_000);
        println!(
            "file {:.1} MB; with unsaved paths +{:.1} MB; saved in {saved:?}; loaded in {:?}: +{:.1} MB over {empty:.1}",
            file.metadata().unwrap().len() as f64 / 1_048_576.0,
            full - started,
            time.elapsed(),
            private() - empty,
        );
        assert_eq!(cache.len(), 50_000);
    }
}
