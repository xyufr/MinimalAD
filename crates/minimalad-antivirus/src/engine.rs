use crate::cache::{FileScanCache, system_time_to_dotnet_ticks};
use crate::dev_filter::DevEnvironmentFilter;
use crate::models::{DirectoryScanSummary, ScanResult, ScanVerdict, SignatureUpdateResult};
use crate::signatures::{SignatureDatabase, SignatureManifest};
use md5::Md5;
use minimalad_core::config::{EngineBackendMode, MinimalAdConfig};
use minimalad_core::format::now_iso_utc;
use parking_lot::RwLock;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

const CHUNK_SIZE: usize = 64 * 1024;

/// Zero-allocation-hot-path streaming ClamAV-compatible antivirus engine.
pub struct BuiltinClamFormatEngine {
    db: RwLock<Arc<SignatureDatabase>>,
    signatures_dir: PathBuf,
}

impl BuiltinClamFormatEngine {
    pub const ENGINE_NAME: &'static str = "MinimalAD Clam-Format Engine";

    pub fn new(signatures_dir: impl AsRef<Path>) -> Self {
        let dir = signatures_dir.as_ref().to_path_buf();
        let db = SignatureDatabase::load_from_dir(&dir);
        Self {
            db: RwLock::new(Arc::new(db)),
            signatures_dir: dir,
        }
    }

    pub fn reload(&self) -> Arc<SignatureDatabase> {
        let db = Arc::new(SignatureDatabase::load_from_dir(&self.signatures_dir));
        *self.db.write() = Arc::clone(&db);
        db
    }

    pub fn database(&self) -> Arc<SignatureDatabase> {
        Arc::clone(&self.db.read())
    }

    pub fn signatures_dir(&self) -> &Path {
        &self.signatures_dir
    }

    pub fn scan_file(&self, file_path: &Path) -> ScanResult {
        let started = Instant::now();
        let path_str = file_path.to_string_lossy().into_owned();
        let Ok(mut file) = File::open(file_path) else {
            return ScanResult {
                file_path: path_str,
                verdict: ScanVerdict::Skipped,
                threat_name: None,
                engine_name: Self::ENGINE_NAME.to_string(),
                elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
                from_cache: false,
                detail: Some("Unable to open file (locked or inaccessible)".to_string()),
                scanned_utc: now_iso_utc(),
            };
        };
        let file_size = file.metadata().map(|m| m.len()).unwrap_or(0);
        self.scan_reader(&mut file, &path_str, file_size, started)
    }

    pub fn scan_bytes(&self, bytes: &[u8], virtual_name: &str) -> ScanResult {
        let started = Instant::now();
        let mut cursor = std::io::Cursor::new(bytes);
        self.scan_reader(&mut cursor, virtual_name, bytes.len() as u64, started)
    }

    fn scan_reader<R: Read>(
        &self,
        reader: &mut R,
        display_path: &str,
        expected_size: u64,
        started: Instant,
    ) -> ScanResult {
        let db = self.database();
        let need_sha256 = db.has_sha256();
        let need_md5 = db.has_md5();
        let need_pat = db.has_patterns();
        let overlap_cap = db.max_pattern_len().saturating_sub(1);

        let mut sha256 = if need_sha256 {
            Some(Sha256::new())
        } else {
            None
        };
        let mut md5 = if need_md5 { Some(Md5::new()) } else { None };

        let mut read_buf = vec![0u8; CHUNK_SIZE];
        let mut window_buf = if need_pat {
            Vec::with_capacity(CHUNK_SIZE + overlap_cap)
        } else {
            Vec::new()
        };

        let mut total_read = 0u64;
        let mut pattern_hit: Option<String> = None;

        loop {
            match reader.read(&mut read_buf) {
                Ok(0) => break,
                Ok(n) => {
                    let chunk = &read_buf[..n];
                    if let Some(h) = sha256.as_mut() {
                        h.update(chunk);
                    }
                    if let Some(h) = md5.as_mut() {
                        h.update(chunk);
                    }
                    if need_pat && pattern_hit.is_none() {
                        let overlap_len = window_buf.len();
                        let window_start = total_read.saturating_sub(overlap_len as u64);
                        window_buf.extend_from_slice(chunk);
                        if let Some(threat) = db.match_patterns(&window_buf, window_start) {
                            pattern_hit = Some(threat.to_string());
                        }
                        if overlap_cap > 0 {
                            let keep = window_buf.len().min(overlap_cap);
                            let drain = window_buf.len() - keep;
                            if drain > 0 {
                                window_buf.copy_within(drain.., 0);
                                window_buf.truncate(keep);
                            }
                        } else {
                            window_buf.clear();
                        }
                    }
                    total_read += n as u64;
                }
                Err(e) => {
                    return ScanResult {
                        file_path: display_path.to_string(),
                        verdict: ScanVerdict::Skipped,
                        threat_name: None,
                        engine_name: Self::ENGINE_NAME.to_string(),
                        elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
                        from_cache: false,
                        detail: Some(format!("Read error: {e}")),
                        scanned_utc: now_iso_utc(),
                    };
                }
            }
        }

        let actual_size = if expected_size > 0 {
            expected_size
        } else {
            total_read
        };

        // Priority 1: SHA-256 (.hsb)
        if let Some(h) = sha256 {
            let digest: [u8; 32] = h.finalize().into();
            if let Some(threat) = db.match_sha256(&digest, actual_size) {
                return ScanResult {
                    file_path: display_path.to_string(),
                    verdict: ScanVerdict::MalwareDetected,
                    threat_name: Some(threat.to_string()),
                    engine_name: Self::ENGINE_NAME.to_string(),
                    elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
                    from_cache: false,
                    detail: Some(format!("SHA-256 match ({}...)", hex_prefix(&digest[..6]))),
                    scanned_utc: now_iso_utc(),
                };
            }
        }

        // Priority 2: MD5 (.hdb)
        if let Some(h) = md5 {
            let digest: [u8; 16] = h.finalize().into();
            if let Some(threat) = db.match_md5(&digest, actual_size) {
                return ScanResult {
                    file_path: display_path.to_string(),
                    verdict: ScanVerdict::MalwareDetected,
                    threat_name: Some(threat.to_string()),
                    engine_name: Self::ENGINE_NAME.to_string(),
                    elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
                    from_cache: false,
                    detail: Some(format!("MD5 match ({}...)", hex_prefix(&digest[..6]))),
                    scanned_utc: now_iso_utc(),
                };
            }
        }

        // Priority 3: NDB byte pattern
        if let Some(threat) = pattern_hit {
            return ScanResult {
                file_path: display_path.to_string(),
                verdict: ScanVerdict::MalwareDetected,
                threat_name: Some(threat),
                engine_name: Self::ENGINE_NAME.to_string(),
                elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
                from_cache: false,
                detail: Some("ClamAV NDB byte pattern match".to_string()),
                scanned_utc: now_iso_utc(),
            };
        }

        ScanResult {
            file_path: display_path.to_string(),
            verdict: ScanVerdict::Clean,
            threat_name: None,
            engine_name: Self::ENGINE_NAME.to_string(),
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
            from_cache: false,
            detail: None,
            scanned_utc: now_iso_utc(),
        }
    }
}

/// On-demand official Cisco Talos ClamAV (`clamscan.exe` / `freshclam.exe`) integration.
/// Zero resident memory when idle.
pub struct ClamAvExternalEngine {
    clamscan_path: Option<PathBuf>,
    freshclam_path: Option<PathBuf>,
    signatures_dir: PathBuf,
}

impl ClamAvExternalEngine {
    pub const ENGINE_NAME: &'static str = "ClamAV Official Engine (clamscan)";

    pub fn discover(configured_dir: &str, signatures_dir: impl AsRef<Path>) -> Self {
        let mut candidates = Vec::<PathBuf>::new();
        if !configured_dir.trim().is_empty() {
            candidates.push(PathBuf::from(configured_dir.trim()));
        }
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            candidates.push(dir.join("clamav"));
        }
        candidates.push(PathBuf::from(r"C:\Program Files\MinimalAD\clamav"));
        candidates.push(PathBuf::from(r"C:\Program Files\ClamAV"));
        candidates.push(PathBuf::from(r"C:\Program Files (x86)\ClamAV"));
        if let Ok(path_env) = std::env::var("PATH") {
            for p in path_env.split(';') {
                if !p.is_empty() {
                    candidates.push(PathBuf::from(p));
                }
            }
        }
        let clamscan_path = candidates
            .iter()
            .map(|d| d.join("clamscan.exe"))
            .find(|p| p.is_file());
        let freshclam_path = candidates
            .iter()
            .map(|d| d.join("freshclam.exe"))
            .find(|p| p.is_file());

        Self {
            clamscan_path,
            freshclam_path,
            signatures_dir: signatures_dir.as_ref().to_path_buf(),
        }
    }

    pub fn is_available(&self) -> bool {
        self.clamscan_path.is_some()
    }

    pub fn freshclam_path(&self) -> Option<&Path> {
        self.freshclam_path.as_deref()
    }

    pub fn scan_file(&self, file_path: &Path) -> ScanResult {
        let started = Instant::now();
        let path_str = file_path.to_string_lossy().into_owned();
        let Some(clamscan) = &self.clamscan_path else {
            return ScanResult {
                file_path: path_str,
                verdict: ScanVerdict::Error,
                threat_name: None,
                engine_name: Self::ENGINE_NAME.to_string(),
                elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
                from_cache: false,
                detail: Some("clamscan.exe not found".to_string()),
                scanned_utc: now_iso_utc(),
            };
        };

        let mut cmd = Command::new(clamscan);
        cmd.arg("--no-summary").arg("--infected");
        if self.signatures_dir.is_dir()
            && fs::read_dir(&self.signatures_dir)
                .ok()
                .and_then(|mut it| it.next())
                .is_some()
        {
            cmd.arg("--database").arg(&self.signatures_dir);
        }
        cmd.arg(file_path);

        match cmd.output() {
            Ok(out) => match out.status.code() {
                Some(0) => ScanResult {
                    file_path: path_str,
                    verdict: ScanVerdict::Clean,
                    threat_name: None,
                    engine_name: Self::ENGINE_NAME.to_string(),
                    elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
                    from_cache: false,
                    detail: None,
                    scanned_utc: now_iso_utc(),
                },
                Some(1) => {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    let threat = stdout
                        .lines()
                        .find_map(|line| {
                            let stripped = line.trim().strip_suffix("FOUND")?.trim();
                            stripped
                                .rsplit_once(':')
                                .map(|(_, name)| name.trim().to_string())
                        })
                        .unwrap_or_else(|| "ClamAV.Malware.Detected".to_string());
                    ScanResult {
                        file_path: path_str,
                        verdict: ScanVerdict::MalwareDetected,
                        threat_name: Some(threat),
                        engine_name: Self::ENGINE_NAME.to_string(),
                        elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
                        from_cache: false,
                        detail: Some("External ClamAV match".to_string()),
                        scanned_utc: now_iso_utc(),
                    }
                }
                code => ScanResult {
                    file_path: path_str,
                    verdict: ScanVerdict::Error,
                    threat_name: None,
                    engine_name: Self::ENGINE_NAME.to_string(),
                    elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
                    from_cache: false,
                    detail: Some(format!("clamscan exit code: {code:?}")),
                    scanned_utc: now_iso_utc(),
                },
            },
            Err(e) => ScanResult {
                file_path: path_str,
                verdict: ScanVerdict::Error,
                threat_name: None,
                engine_name: Self::ENGINE_NAME.to_string(),
                elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
                from_cache: false,
                detail: Some(format!("clamscan launch failed: {e}")),
                scanned_utc: now_iso_utc(),
            },
        }
    }
}

/// Composite scanner matching exact MinimalAD C# pipeline order:
/// DevFilter -> Size/Ext filter -> ScanCache -> Builtin/External Engine -> Cache Update.
pub struct CompositeAntivirusEngine {
    builtin: Arc<BuiltinClamFormatEngine>,
    external: RwLock<ClamAvExternalEngine>,
    cache: Arc<FileScanCache>,
    data_root: PathBuf,
    total_scanned: AtomicU64,
    total_threats: AtomicU64,
    total_dev_skipped: AtomicU64,
}

impl CompositeAntivirusEngine {
    pub fn new(
        builtin: Arc<BuiltinClamFormatEngine>,
        cache: Arc<FileScanCache>,
        data_root: impl AsRef<Path>,
        clam_av_dir: &str,
    ) -> Self {
        let external = ClamAvExternalEngine::discover(clam_av_dir, builtin.signatures_dir());
        Self {
            builtin,
            external: RwLock::new(external),
            cache,
            data_root: data_root.as_ref().to_path_buf(),
            total_scanned: AtomicU64::new(0),
            total_threats: AtomicU64::new(0),
            total_dev_skipped: AtomicU64::new(0),
        }
    }

    pub fn builtin(&self) -> &Arc<BuiltinClamFormatEngine> {
        &self.builtin
    }

    pub fn cache(&self) -> &Arc<FileScanCache> {
        &self.cache
    }

    pub fn refresh_external(&self, clam_av_dir: &str) {
        *self.external.write() =
            ClamAvExternalEngine::discover(clam_av_dir, self.builtin.signatures_dir());
    }

    pub fn external_available(&self) -> bool {
        self.external.read().is_available()
    }

    pub fn active_engine_name(&self, mode: EngineBackendMode) -> &'static str {
        let ext_avail = self.external_available();
        match mode {
            EngineBackendMode::ClamAvExternal if ext_avail => ClamAvExternalEngine::ENGINE_NAME,
            EngineBackendMode::Auto if ext_avail => {
                "Auto (MinimalAD Clam-Format + ClamAV Official)"
            }
            _ => BuiltinClamFormatEngine::ENGINE_NAME,
        }
    }

    pub fn total_scanned(&self) -> u64 {
        self.total_scanned.load(Ordering::Relaxed)
    }

    pub fn total_threats(&self) -> u64 {
        self.total_threats.load(Ordering::Relaxed)
    }

    pub fn total_dev_skipped(&self) -> u64 {
        self.total_dev_skipped.load(Ordering::Relaxed)
    }

    pub fn scan_file(
        &self,
        file_path: &Path,
        config: &MinimalAdConfig,
        is_real_time_scan: bool,
        bypass_cache: bool,
    ) -> ScanResult {
        let started = Instant::now();
        let path_str = file_path.to_string_lossy().into_owned();

        // 1. Developer build-artifact filter
        if let Some(reason) =
            DevEnvironmentFilter::evaluate(&path_str, config, &self.data_root, is_real_time_scan)
        {
            self.total_dev_skipped.fetch_add(1, Ordering::Relaxed);
            return ScanResult {
                file_path: path_str,
                verdict: ScanVerdict::Skipped,
                threat_name: None,
                engine_name: "DevOptimizationFilter".to_string(),
                elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
                from_cache: false,
                detail: Some(reason.to_string()),
                scanned_utc: now_iso_utc(),
            };
        }

        // 2. Metadata & real-time filters
        let Ok(meta) = fs::metadata(file_path) else {
            return ScanResult {
                file_path: path_str,
                verdict: ScanVerdict::Skipped,
                threat_name: None,
                engine_name: BuiltinClamFormatEngine::ENGINE_NAME.to_string(),
                elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
                from_cache: false,
                detail: Some("File not found".to_string()),
                scanned_utc: now_iso_utc(),
            };
        };
        if !meta.is_file() {
            return ScanResult {
                file_path: path_str,
                verdict: ScanVerdict::Skipped,
                threat_name: None,
                engine_name: BuiltinClamFormatEngine::ENGINE_NAME.to_string(),
                elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
                from_cache: false,
                detail: Some("Not a regular file".to_string()),
                scanned_utc: now_iso_utc(),
            };
        }
        let file_size = meta.len();
        if is_real_time_scan {
            if file_size > config.max_real_time_scan_file_size_bytes {
                return ScanResult {
                    file_path: path_str,
                    verdict: ScanVerdict::Skipped,
                    threat_name: None,
                    engine_name: BuiltinClamFormatEngine::ENGINE_NAME.to_string(),
                    elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
                    from_cache: false,
                    detail: Some("Exceeds MaxRealTimeScanFileSizeBytes".to_string()),
                    scanned_utc: now_iso_utc(),
                };
            }
            if !config.priority_real_time_extensions.is_empty()
                && let Some(ext) = file_path.extension().and_then(|e| e.to_str())
            {
                let dotted = format!(".{}", ext.to_ascii_lowercase());
                if !config
                    .priority_real_time_extensions
                    .iter()
                    .any(|e| e.eq_ignore_ascii_case(&dotted))
                {
                    return ScanResult {
                        file_path: path_str,
                        verdict: ScanVerdict::Skipped,
                        threat_name: None,
                        engine_name: BuiltinClamFormatEngine::ENGINE_NAME.to_string(),
                        elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
                        from_cache: false,
                        detail: Some("Non-priority real-time extension".to_string()),
                        scanned_utc: now_iso_utc(),
                    };
                }
            }
        }

        let mtime_ticks = meta
            .modified()
            .map(system_time_to_dotnet_ticks)
            .unwrap_or(0);
        let db_ver = self.builtin.database().info().database_version.clone();

        // 3. Unchanged file scan cache
        if !bypass_cache
            && let Some(hit) = self
                .cache
                .try_get_valid(&path_str, file_size, mtime_ticks, &db_ver)
        {
            self.total_scanned.fetch_add(1, Ordering::Relaxed);
            return ScanResult {
                file_path: path_str,
                verdict: if hit.is_clean {
                    ScanVerdict::Clean
                } else {
                    ScanVerdict::MalwareDetected
                },
                threat_name: hit.threat_name,
                engine_name: "MinimalAD ScanCache".to_string(),
                elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
                from_cache: true,
                detail: Some("Cache hit (unchanged file)".to_string()),
                scanned_utc: now_iso_utc(),
            };
        }

        // 4. Execute scan engine(s)
        let ext_guard = self.external.read();
        let mut result = match config.engine_mode {
            EngineBackendMode::ClamAvExternal if ext_guard.is_available() => {
                ext_guard.scan_file(file_path)
            }
            _ => {
                let res = self.builtin.scan_file(file_path);
                if config.engine_mode == EngineBackendMode::Auto
                    && res.verdict == ScanVerdict::Clean
                    && ext_guard.is_available()
                    && (!is_real_time_scan || is_high_risk_binary(file_path))
                {
                    let ext_res = ext_guard.scan_file(file_path);
                    if ext_res.verdict == ScanVerdict::MalwareDetected {
                        ext_res
                    } else {
                        res
                    }
                } else {
                    res
                }
            }
        };
        drop(ext_guard);

        self.total_scanned.fetch_add(1, Ordering::Relaxed);
        if result.verdict == ScanVerdict::MalwareDetected {
            self.total_threats.fetch_add(1, Ordering::Relaxed);
        }
        if matches!(
            result.verdict,
            ScanVerdict::Clean | ScanVerdict::MalwareDetected
        ) {
            self.cache.put(
                &path_str,
                file_size,
                mtime_ticks,
                &db_ver,
                result.verdict == ScanVerdict::Clean,
                result.threat_name.clone(),
            );
        }
        result.elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        result
    }

    pub fn scan_directory(&self, dir: &Path, config: &MinimalAdConfig) -> DirectoryScanSummary {
        let started = Instant::now();
        let mut summary = DirectoryScanSummary {
            target_path: dir.to_string_lossy().into_owned(),
            total_evaluated: 0,
            clean_count: 0,
            threat_count: 0,
            skipped_count: 0,
            cache_hit_count: 0,
            elapsed_milliseconds: 0.0,
            threats: Vec::new(),
            sample_results: Vec::new(),
        };

        let mut stack = vec![dir.to_path_buf()];
        while let Some(current) = stack.pop() {
            let Ok(entries) = fs::read_dir(&current) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if ft.is_symlink() {
                    continue;
                }
                let path = entry.path();
                if ft.is_dir() {
                    stack.push(path);
                } else if ft.is_file() {
                    let res = self.scan_file(&path, config, false, false);
                    summary.total_evaluated += 1;
                    if res.from_cache {
                        summary.cache_hit_count += 1;
                    }
                    match res.verdict {
                        ScanVerdict::Clean => summary.clean_count += 1,
                        ScanVerdict::MalwareDetected => {
                            summary.threat_count += 1;
                            summary.threats.push(res.clone());
                        }
                        ScanVerdict::Skipped | ScanVerdict::Error => summary.skipped_count += 1,
                    }
                    if summary.sample_results.len() < 100 {
                        summary.sample_results.push(res);
                    }
                }
            }
        }
        let _ = self.cache.save();
        summary.elapsed_milliseconds = started.elapsed().as_secs_f64() * 1000.0;
        summary
    }
}

pub struct SignatureUpdater {
    builtin: Arc<BuiltinClamFormatEngine>,
}

impl SignatureUpdater {
    pub fn new(builtin: Arc<BuiltinClamFormatEngine>) -> Self {
        Self { builtin }
    }

    pub fn import_local_signature_file(&self, src_path: &Path) -> SignatureUpdateResult {
        let ext = src_path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if !matches!(ext.as_str(), "hsb" | "hdb" | "ndb" | "cvd" | "cld") {
            return SignatureUpdateResult {
                succeeded: false,
                source_used: "Local Import".to_string(),
                message: "Unsupported signature format (expected .hsb, .hdb, .ndb, .cvd, .cld)"
                    .to_string(),
                database_info: self.builtin.database().info().clone(),
            };
        }
        let dir = self.builtin.signatures_dir();
        let _ = fs::create_dir_all(dir);
        let Some(fname) = src_path.file_name() else {
            return SignatureUpdateResult {
                succeeded: false,
                source_used: "Local Import".to_string(),
                message: "Invalid filename".to_string(),
                database_info: self.builtin.database().info().clone(),
            };
        };
        let dst = dir.join(fname);
        if let Err(e) = fs::copy(src_path, &dst) {
            return SignatureUpdateResult {
                succeeded: false,
                source_used: "Local Import".to_string(),
                message: format!("Copy failed: {e}"),
                database_info: self.builtin.database().info().clone(),
            };
        }
        self.write_manifest();
        let db = self.builtin.reload();
        SignatureUpdateResult {
            succeeded: true,
            source_used: "Local Import".to_string(),
            message: format!("Imported {}", fname.to_string_lossy()),
            database_info: db.info().clone(),
        }
    }

    pub fn update(&self, config: &MinimalAdConfig) -> SignatureUpdateResult {
        let dir = self.builtin.signatures_dir();
        let _ = fs::create_dir_all(dir);

        // Tier 1: External official freshclam.exe
        let ext = ClamAvExternalEngine::discover(&config.clam_av_directory, dir);
        if let Some(freshclam) = ext.freshclam_path() {
            let conf = dir.join("freshclam.conf");
            let conf_body = format!(
                "DatabaseMirror database.clamav.net\nDatabaseDirectory \"{}\"\nChecks 24\nConnectTimeout 20\nReceiveTimeout 60\n",
                dir.display()
            );
            if fs::write(&conf, conf_body).is_ok()
                && let Ok(out) = Command::new(freshclam)
                    .arg("--config-file")
                    .arg(&conf)
                    .output()
                && out.status.success()
            {
                let db = self.builtin.reload();
                return SignatureUpdateResult {
                    succeeded: true,
                    source_used: "ClamAV freshclam".to_string(),
                    message: "Official ClamAV database updated".to_string(),
                    database_info: db.info().clone(),
                };
            }
        }

        // Tier 2 / Fallback: reload local signature store
        let db = self.builtin.reload();
        SignatureUpdateResult {
            succeeded: true,
            source_used: "Local Signature Store".to_string(),
            message: format!(
                "Loaded {} signatures (v{})",
                db.info().total_signatures,
                db.info().database_version
            ),
            database_info: db.info().clone(),
        }
    }

    fn write_manifest(&self) {
        let dir = self.builtin.signatures_dir();
        let mut files: Vec<String> = fs::read_dir(dir)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.eq_ignore_ascii_case("manifest.json")
                    || name.eq_ignore_ascii_case("freshclam.conf")
                {
                    None
                } else {
                    Some(name)
                }
            })
            .collect();
        files.sort();
        let iso = now_iso_utc();
        let ver = iso
            .replace(['-', ':'], ".")
            .replace('T', ".")
            .trim_end_matches('Z')
            .chars()
            .take(16)
            .collect();
        let manifest = SignatureManifest {
            database_version: ver,
            published_utc: iso,
            engine_format: "ClamAV-Compatible (HDB/HSB/NDB/CVD)".to_string(),
            files,
        };
        if let Ok(json) = serde_json::to_string_pretty(&manifest) {
            let _ = fs::write(dir.join("manifest.json"), json);
        }
    }
}

fn is_high_risk_binary(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "exe" | "dll" | "sys" | "msi" | "scr" | "com"
            )
        })
}

fn hex_prefix(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(s, "{b:02x}");
    }
    s
}
