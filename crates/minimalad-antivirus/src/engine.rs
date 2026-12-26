//! The built-in engine: one pass over a file computes both hashes and searches all patterns.

use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use parking_lot::{Mutex, RwLock};

use crate::access::{Caller, open_to_scan};
use crate::hash::Hash;
use crate::models::{ScanResult, ScanVerdict};
use crate::signatures::SignatureDatabase;

pub const ENGINE_NAME: &str = "MinimalAD Clam-Format Engine";
const CHUNK: usize = 128 * 1024;
/// Buffers kept between scans: one for the monitor and one for a manual scan.
const KEPT_BUFFERS: usize = 2;

pub struct BuiltinEngine {
    database: RwLock<Arc<SignatureDatabase>>,
    buffers: Mutex<Vec<Vec<u8>>>,
}

impl BuiltinEngine {
    pub fn new(database: SignatureDatabase) -> Self {
        Self { database: RwLock::new(Arc::new(database)), buffers: Mutex::default() }
    }

    pub fn database(&self) -> Arc<SignatureDatabase> {
        self.database.read().clone()
    }

    /// Scans that are already running finish with the old signatures.
    pub fn replace_database(&self, database: SignatureDatabase) {
        *self.database.write() = Arc::new(database);
    }

    pub fn scan_file(&self, path: &Path, caller: Option<&Caller>, cancel: &AtomicBool) -> ScanResult {
        let name = path.to_string_lossy();
        match open_to_scan(path, caller, false) {
            Ok(mut file) => self.scan_reader(&mut file, &name, cancel),
            Err(e) => skipped(&name, &e),
        }
    }

    pub fn scan_reader(&self, reader: &mut dyn Read, name: &str, cancel: &AtomicBool) -> ScanResult {
        let started = Instant::now();
        let mut buffer = self.buffers.lock().pop().unwrap_or_default();
        let mut result = self.scan_with(reader, name, cancel, &mut buffer);
        let mut buffers = self.buffers.lock();
        if buffers.len() < KEPT_BUFFERS {
            buffers.push(buffer);
        }
        result.elapsed = started.elapsed();
        result
    }

    /// Frees the scan buffers. Called when the service has been idle for a while.
    pub fn release_buffers(&self) {
        *self.buffers.lock() = Vec::new();
    }

    fn scan_with(&self, reader: &mut dyn Read, name: &str, cancel: &AtomicBool, buffer: &mut Vec<u8>) -> ScanResult {
        let db = self.database();
        let mut sha256 = db.needs_sha256().then(Hash::sha256);
        let mut md5 = db.needs_md5().then(Hash::md5);
        let overlap = if db.needs_patterns() { db.overlap() } else { 0 };
        buffer.resize(CHUNK + overlap, 0);

        let (mut total, mut kept) = (0u64, 0usize);
        let mut pattern = None;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return ScanResult::new(name, ScanVerdict::Skipped, ENGINE_NAME).detail("Scan cancelled");
            }
            let read = match reader.read(&mut buffer[kept..kept + CHUNK]) {
                Ok(0) => break,
                Ok(read) => read,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return skipped(name, &e),
            };
            let new = &buffer[kept..kept + read];
            if let Some(hash) = &mut sha256 {
                hash.update(new);
            }
            if let Some(hash) = &mut md5 {
                hash.update(new);
            }
            if db.needs_patterns() && pattern.is_none() {
                let window = kept + read;
                pattern = db.find_pattern(&buffer[..window], total - kept as u64);
                let keep = overlap.min(window);
                buffer.copy_within(window - keep..window, 0);
                kept = keep;
            }
            total += read as u64;
        }

        let found = |threat: &str, detail: String| ScanResult {
            threat_name: Some(threat.to_owned()),
            detail: Some(detail),
            ..ScanResult::new(name, ScanVerdict::MalwareDetected, ENGINE_NAME)
        };
        // Exact matches first: their names are more precise than those of patterns.
        if let Some(hash) = sha256 {
            let Some(hash) = hash.finish() else {
                return ScanResult::new(name, ScanVerdict::Error, ENGINE_NAME).detail("Hash failed");
            };
            if let Some(threat) = db.find_sha256(&hash, total) {
                return found(threat, format!("SHA-256 match ({}...)", short_hex(&hash)));
            }
        }
        if let Some(hash) = md5 {
            let Some(hash) = hash.finish() else {
                return ScanResult::new(name, ScanVerdict::Error, ENGINE_NAME).detail("Hash failed");
            };
            if let Some(threat) = db.find_md5(&hash, total) {
                return found(threat, format!("MD5 match ({}...)", short_hex(&hash)));
            }
        }
        match pattern {
            Some(threat) => found(threat, "ClamAV NDB pattern match".into()),
            None => ScanResult::new(name, ScanVerdict::Clean, ENGINE_NAME),
        }
    }
}

/// The first 12 hex digits.
fn short_hex(hash: &[u8]) -> String {
    hash.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

fn skipped(name: &str, error: &std::io::Error) -> ScanResult {
    let detail = match error.kind() {
        std::io::ErrorKind::NotFound => "File not found".into(),
        std::io::ErrorKind::PermissionDenied => format!("Access denied: {error}"),
        _ => format!("File locked or unavailable: {error}"),
    };
    ScanResult::new(name, ScanVerdict::Skipped, ENGINE_NAME).detail(detail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::test_support::{eicar, repo_signatures};

    static GO_ON: AtomicBool = AtomicBool::new(false);

    fn engine(files: &[&str]) -> BuiltinEngine {
        let mut db = SignatureDatabase::default();
        for file in files {
            db.load_file(&repo_signatures().join(file)).unwrap();
        }
        db.finish();
        BuiltinEngine::new(db)
    }

    #[test]
    fn eicar_is_found_by_each_kind_of_signature() {
        let data = eicar();
        assert_eq!(data.len(), 68);
        let all = ["minimalad-base.hdb", "minimalad-base.hsb", "minimalad-base.ndb"];
        for (files, threat) in [
            (&all[..], "Eicar-Test-Signature"),
            (&all[..1], "Eicar-Test-Signature.MD5"),
            (&all[2..], "Eicar-Test-Signature.NDB"),
        ] {
            let result = engine(files).scan_reader(&mut &data[..], "eicar.com", &GO_ON);
            assert!(result.is_threat());
            assert_eq!(result.threat_name.as_deref(), Some(threat));
        }
        assert_eq!(engine(&all).scan_reader(&mut &b"hello"[..], "a", &GO_ON).verdict, ScanVerdict::Clean);
    }

    /// Hands out the data in pieces of odd sizes, as pipes and network drives do.
    struct Pieces<'a>(&'a [u8], usize);

    impl Read for Pieces<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let n = self.1.min(self.0.len()).min(buffer.len());
            buffer[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }

    #[test]
    fn patterns_across_chunks_are_found() {
        let mut db = SignatureDatabase::default();
        db.load_lines(&b"Any:0:*:41424344??464748\nAt:0:131070:313233343536\n"[..], "ndb").unwrap();
        db.finish();
        let engine = BuiltinEngine::new(db);
        for at in [0, 1, CHUNK - 7, CHUNK - 3, CHUNK, CHUNK * 2 - 1] {
            let mut data = vec![b'.'; CHUNK * 2 + 50];
            data[at..at + 8].copy_from_slice(b"ABCDxFGH");
            for piece in [usize::MAX, 4093, 5] {
                let result = engine.scan_reader(&mut Pieces(&data, piece), "x", &GO_ON);
                assert_eq!(result.threat_name.as_deref(), Some("Any"), "at {at}, pieces of {piece}");
            }
        }
        let mut data = vec![b'.'; CHUNK * 2];
        data[131_070..131_076].copy_from_slice(b"123456");
        assert_eq!(engine.scan_reader(&mut &data[..], "x", &GO_ON).threat_name.as_deref(), Some("At"));
        data.insert(0, b'.');
        assert_eq!(engine.scan_reader(&mut &data[..], "x", &GO_ON).verdict, ScanVerdict::Clean);
    }

    #[test]
    fn a_cancelled_scan_is_not_clean() {
        let result = engine(&[]).scan_reader(&mut &b"abc"[..], "x", &AtomicBool::new(true));
        assert_eq!(result.verdict, ScanVerdict::Skipped);
    }
}
