//! Decides how a file is scanned: developer filter, cache, built-in engine, and the external ClamAV when installed.

use std::io::Read;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use minimalad_core::config::{ConfigStore, EngineBackendMode};
use minimalad_core::text::contains_ignore_case;
use parking_lot::RwLock;
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

use crate::access::{Caller, FileFacts, FileIdentity, open_facts, open_to_scan, run_as};
use crate::cache::ScanCache;
use crate::clamav::{self, ClamAv};
use crate::dev_filter;
use crate::engine::{self, BuiltinEngine};
use crate::models::{ScanResult, ScanVerdict, SignatureDatabaseInfo};
use crate::signatures::SignatureDatabase;

const NAME: &str = "MinimalAD";
const CACHE_NAME: &str = "MinimalAD ScanCache";
/// Files worth a second look by the external engine in real time.
const PROGRAMS: [&str; 6] = [".exe", ".dll", ".sys", ".msi", ".scr", ".com"];

#[derive(Clone, Copy)]
pub struct ScanOptions<'a> {
    pub real_time: bool,
    pub bypass_cache: bool,
    /// Whose rights the file is opened with. `None` is this process.
    pub caller: Option<&'a Caller>,
    pub cancel: &'a AtomicBool,
}

impl<'a> ScanOptions<'a> {
    pub fn manual(cancel: &'a AtomicBool) -> Self {
        Self { real_time: false, bypass_cache: false, caller: None, cancel }
    }
}

/// A result, and the file it is about.
#[derive(Clone, Debug)]
pub struct Scanned {
    pub result: ScanResult,
    pub path: PathBuf,
    pub identity: Option<FileIdentity>,
    /// Another program had the file open. Trying again a little later may work.
    pub was_locked: bool,
}

pub struct Scanner {
    config: Arc<ConfigStore>,
    cache: ScanCache,
    builtin: BuiltinEngine,
    clamav: RwLock<Arc<ClamAv>>,
    signatures: PathBuf,
    data_root: PathBuf,
    scanned: AtomicU64,
    threats: AtomicU64,
    skipped_by_filter: AtomicU64,
}

impl Scanner {
    pub fn new(config: Arc<ConfigStore>, cache: ScanCache, signatures: PathBuf, data_root: PathBuf) -> Self {
        let clamav = ClamAv::find(&config.load().clam_av_directory);
        Self {
            builtin: BuiltinEngine::new(SignatureDatabase::load_from_directory(&signatures)),
            clamav: RwLock::new(Arc::new(clamav)),
            config,
            cache,
            signatures,
            data_root,
            scanned: AtomicU64::new(0),
            threats: AtomicU64::new(0),
            skipped_by_filter: AtomicU64::new(0),
        }
    }

    pub fn cache(&self) -> &ScanCache {
        &self.cache
    }

    pub fn builtin(&self) -> &BuiltinEngine {
        &self.builtin
    }

    pub fn clamav(&self) -> Arc<ClamAv> {
        self.clamav.read().clone()
    }

    pub fn database_info(&self) -> SignatureDatabaseInfo {
        self.builtin.database().info()
    }

    pub fn total_scanned(&self) -> u64 {
        self.scanned.load(Ordering::Relaxed)
    }

    pub fn total_threats(&self) -> u64 {
        self.threats.load(Ordering::Relaxed)
    }

    pub fn total_skipped_by_filter(&self) -> u64 {
        self.skipped_by_filter.load(Ordering::Relaxed)
    }

    pub fn active_engine(&self) -> String {
        let external = self.clamav().clamscan.is_some();
        match self.config.load().engine_mode {
            EngineBackendMode::ClamAvExternal if external => clamav::ENGINE_NAME.into(),
            EngineBackendMode::Auto if external => format!("{} + {}", engine::ENGINE_NAME, clamav::ENGINE_NAME),
            _ => engine::ENGINE_NAME.into(),
        }
    }

    /// Loads the signature folder again and looks for ClamAV again.
    pub fn reload_signatures(&self) -> SignatureDatabaseInfo {
        let database = SignatureDatabase::load_from_directory(&self.signatures);
        let old = self.builtin.database();
        // Verdicts are remembered per version. Files changed by hand can leave the version as it was.
        if old.version() == database.version() && old.fingerprint() != database.fingerprint() {
            self.cache.clear();
        }
        drop(old);
        let info = database.info();
        self.builtin.replace_database(database);
        *self.clamav.write() = Arc::new(ClamAv::find(&self.config.load().clam_av_directory));
        info
    }

    pub fn scan_file(&self, path: &Path, options: &ScanOptions) -> Scanned {
        let started = Instant::now();
        let mut scanned = self.scan(path, options);
        if scanned.result.elapsed.is_zero() {
            scanned.result.elapsed = started.elapsed();
        }
        scanned
    }

    fn scan(&self, path: &Path, options: &ScanOptions) -> Scanned {
        let config = self.config.load();
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        let name = path.to_string_lossy().into_owned();
        let skip = |detail: String| Scanned {
            result: ScanResult::new(&name, ScanVerdict::Skipped, NAME).detail(detail),
            path: path.clone(),
            identity: None,
            was_locked: false,
        };

        if let Some(reason) = dev_filter::skip_reason(&path, &config, &self.data_root, options.real_time) {
            self.skipped_by_filter.fetch_add(1, Ordering::Relaxed);
            let mut scanned = skip(reason);
            scanned.result.engine_name = dev_filter::ENGINE_NAME.into();
            return scanned;
        }
        let facts = match open_facts(&path, options.caller) {
            Ok(facts) => facts,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return skip("File does not exist".into()),
            Err(e) => return skip(e.to_string()),
        };
        let extension = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        if options.real_time {
            let limit = config.max_real_time_scan_file_size_bytes;
            if i64::try_from(facts.length).is_ok_and(|length| length > limit) {
                return skip(format!("Exceeds real-time size limit ({} MB)", limit / (1024 * 1024)));
            }
            let wanted = &config.priority_real_time_extensions;
            if !wanted.is_empty() && !extension.is_empty() && !contains_ignore_case(wanted, &extension) {
                return skip(format!("Non-priority real-time extension '{extension}'"));
            }
            if facts.is_online_only() {
                return skip("Online-only cloud file".into());
            }
        }

        let database = self.builtin.database();
        let version = database.version();
        if !options.bypass_cache
            && let Some(cached) = self.cache.get(&name, facts.length, facts.modified, version)
        {
            self.scanned.fetch_add(1, Ordering::Relaxed);
            let verdict = if cached.is_clean { ScanVerdict::Clean } else { ScanVerdict::MalwareDetected };
            let result = ScanResult {
                threat_name: cached.threat,
                from_cache: true,
                detail: Some("Unchanged file served from cache".into()),
                ..ScanResult::new(&name, verdict, CACHE_NAME)
            };
            return Scanned { result, path, identity: Some(facts.identity), was_locked: false };
        }

        let clamav = self.clamav();
        let external = clamav.clamscan.is_some();
        let external_only = external && config.engine_mode == EngineBackendMode::ClamAvExternal;
        // The handle stays open during the scan, and its facts are the ones the verdict is about.
        let mut file = match open_to_scan(&path, options.caller, false) {
            Ok(file) => file,
            Err(e) => {
                const SHARING_VIOLATION: i32 = 32;
                let was_locked = e.raw_os_error() == Some(SHARING_VIOLATION);
                return Scanned { was_locked, ..skip(format!("File locked or unavailable: {e}")) };
            }
        };
        let facts = FileFacts::of(&file).unwrap_or(facts);
        let mut result = if external_only {
            clamav.scan_file(&path, &self.signatures, options.caller, options.cancel)
        } else {
            self.builtin.scan_reader(&mut file as &mut dyn Read, &name, options.cancel)
        };
        // The external engine also looks into archives and packed programs.
        if result.verdict == ScanVerdict::Clean
            && external
            && config.engine_mode == EngineBackendMode::Auto
            && (!options.real_time || PROGRAMS.iter().any(|p| extension.eq_ignore_ascii_case(p)))
        {
            let second = clamav.scan_file(&path, &self.signatures, options.caller, options.cancel);
            if second.is_threat() {
                result = second;
            }
        }

        self.scanned.fetch_add(1, Ordering::Relaxed);
        if result.is_threat() {
            self.threats.fetch_add(1, Ordering::Relaxed);
        }
        let cancelled = options.cancel.load(Ordering::Relaxed);
        // A file that was written to during the scan has a verdict only for what was read.
        let unchanged =
            FileFacts::of(&file).is_ok_and(|now| now.modified == facts.modified && now.length == facts.length);
        if matches!(result.verdict, ScanVerdict::Clean | ScanVerdict::MalwareDetected) && unchanged && !cancelled {
            let threat = result.is_threat().then(|| result.threat_name.as_deref().unwrap_or_default());
            self.cache.put(&name, facts.length, facts.modified, version, threat);
        }
        Scanned { result, path, identity: Some(facts.identity), was_locked: false }
    }

    /// Scans everything below a folder, one file at a time. Links are not followed.
    /// Returns false when it was cancelled.
    pub fn scan_folder(&self, folder: &Path, options: &ScanOptions, found: &mut dyn FnMut(Scanned)) -> bool {
        let mut folders = vec![folder.to_owned()];
        while let Some(folder) = folders.pop() {
            let entries = run_as(options.caller, || {
                let mut list = Vec::new();
                for entry in std::fs::read_dir(&folder)?.flatten() {
                    // Comes with the listing, so nothing is opened here.
                    let Ok(metadata) = entry.metadata() else { continue };
                    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0 {
                        list.push((entry.path(), metadata.is_dir()));
                    }
                }
                Ok(list)
            });
            for (path, is_folder) in entries.unwrap_or_default() {
                if options.cancel.load(Ordering::Relaxed) {
                    return false;
                }
                if is_folder {
                    folders.push(path);
                } else {
                    found(self.scan_file(&path, options));
                }
            }
        }
        !options.cancel.load(Ordering::Relaxed)
    }
}
