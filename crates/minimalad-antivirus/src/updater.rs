//! Brings new signatures: from freshclam when ClamAV is installed, from the configured feeds, or from a file.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use minimalad_core::config::ConfigStore;
use minimalad_core::paths::write_atomic;
use minimalad_core::time::Ticks;
use parking_lot::Mutex;
use sha2::{Digest, Sha256};

use crate::access::{Caller, open_to_scan};
use crate::clamav;
use crate::http::{self, Url};
use crate::models::{SignatureDatabaseInfo, SignatureUpdateResult};
use crate::scanner::Scanner;
use crate::signatures::{SignatureDatabase, extension, version_of};

const KINDS: [&str; 5] = ["hsb", "hdb", "ndb", "cvd", "cld"];
const TEXT_LIMIT: u64 = 64 * 1024 * 1024;
const CONTAINER_LIMIT: u64 = 1024 * 1024 * 1024;
const FRESHCLAM_LIMIT: Duration = Duration::from_secs(20 * 60);
const SOURCE_FEED: &str = "HTTPS Signature Feed";
const SOURCE_FRESHCLAM: &str = "ClamAV freshclam";
const SOURCE_LOCAL: &str = "Local Signature Store";
const SOURCE_IMPORT: &str = "Local Import";

pub struct Updater {
    folder: PathBuf,
    config: Arc<ConfigStore>,
    scanner: Arc<Scanner>,
    /// One update or import at a time.
    running: Mutex<()>,
}

fn answer(
    success: bool,
    message: impl Into<String>,
    info: &SignatureDatabaseInfo,
    source: &str,
) -> SignatureUpdateResult {
    SignatureUpdateResult {
        success,
        message: message.into(),
        new_database_version: info.database_version.clone(),
        total_signatures: info.total_signatures(),
        source_used: source.to_owned(),
    }
}

fn limit_for(kind: &str) -> u64 {
    if matches!(kind, "cvd" | "cld") { CONTAINER_LIMIT } else { TEXT_LIMIT }
}

impl Updater {
    pub fn new(folder: PathBuf, config: Arc<ConfigStore>, scanner: Arc<Scanner>) -> Self {
        Self { folder, config, scanner, running: Mutex::new(()) }
    }

    pub fn update(&self, cancel: &AtomicBool) -> SignatureUpdateResult {
        let Some(_running) = self.running.try_lock() else {
            let info = self.scanner.database_info();
            return answer(false, "A signature update is already running.", &info, SOURCE_LOCAL);
        };
        let _ = std::fs::create_dir_all(&self.folder);
        if let Some(program) = &self.scanner.clamav().freshclam {
            let result = self.run_freshclam(program, cancel);
            if result.success {
                return result;
            }
        }

        let config = self.config.load();
        if config.signature_feed_urls.is_empty() {
            let info = self.scanner.reload_signatures();
            return if info.loaded_file_count > 0 {
                answer(
                    true,
                    "Verified and reloaded local ClamAV-format signature database. Install official ClamAV (freshclam.exe) or configure an HTTPS feed URL for online delta updates.",
                    &info,
                    SOURCE_LOCAL,
                )
            } else {
                answer(false, "No signature files found in signatures directory.", &info, SOURCE_LOCAL)
            };
        }
        let mut updated = 0;
        let mut errors = Vec::new();
        for address in &config.signature_feed_urls {
            match self.fetch(address, cancel) {
                Ok(()) => updated += 1,
                Err(e) => errors.push(e),
            }
        }
        let errors = errors.join("; ");
        if updated == 0 {
            let info = self.scanner.reload_signatures();
            return answer(false, format!("Feed update failed: {errors}"), &info, SOURCE_FEED);
        }
        self.write_manifest();
        let info = self.scanner.reload_signatures();
        let warnings = if errors.is_empty() { String::new() } else { format!(" Warnings: {errors}") };
        answer(true, format!("Updated {updated} signature feed file(s).{warnings}"), &info, SOURCE_FEED)
    }

    fn fetch(&self, address: &str, cancel: &AtomicBool) -> Result<(), String> {
        let url = Url::parse(address).filter(Url::is_safe).ok_or_else(|| format!("Invalid feed URL: {address}"))?;
        let mut name = url.file_name().to_owned();
        let kind = extension(Path::new(&name));
        let plain = name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) && !name.starts_with('.');
        if !plain || !KINDS.contains(&kind.as_str()) {
            let hash = Sha256::digest(address);
            name = format!("feed-{:02x}{:02x}{:02x}{:02x}.hsb", hash[0], hash[1], hash[2], hash[3]);
        }
        self.install(&name, &mut |out, limit| http::download(&url, out, limit, cancel))
            .map_err(|e| format!("{address}: {e}"))
    }

    /// Writes a new signature file next to its final place, checks it, and only then replaces the old one.
    fn install(
        &self,
        name: &str,
        write: &mut dyn FnMut(&mut dyn Write, u64) -> Result<u64, String>,
    ) -> Result<(), String> {
        let kind = extension(Path::new(name));
        // The extension decides how it is checked, so it has to stay last.
        let folder = self.folder.join(".incoming");
        let temporary = folder.join(name);
        let result = (|| {
            std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
            let _ = std::fs::remove_file(&temporary);
            let mut out =
                OpenOptions::new().write(true).create_new(true).open(&temporary).map_err(|e| e.to_string())?;
            write(&mut out, limit_for(&kind))?;
            drop(out);
            if SignatureDatabase::load_from_directory(&folder).info().loaded_file_count == 0
                || !has_signatures(&temporary, &kind)
            {
                return Err("The file contains no usable signatures".into());
            }
            std::fs::rename(&temporary, self.folder.join(name)).map_err(|e| e.to_string())
        })();
        let _ = std::fs::remove_file(&temporary);
        let _ = std::fs::remove_dir(&folder);
        result
    }

    /// Adds a signature file chosen by the user. It is read with the rights of `caller`.
    pub fn import(&self, source: &Path, caller: Option<&Caller>) -> SignatureUpdateResult {
        let _running = self.running.lock();
        let failed = |message: String| answer(false, message, &self.scanner.database_info(), SOURCE_IMPORT);
        let kind = extension(source);
        let name = source.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let file = match open_to_scan(source, caller, false) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return failed("Selected signature file does not exist.".into());
            }
            Err(e) => return failed(e.to_string()),
        };
        if !KINDS.contains(&kind.as_str()) {
            return failed(format!("Unsupported signature format '.{kind}'. Supported: .hsb, .hdb, .ndb, .cvd, .cld."));
        }
        let mut file = Some(file);
        let installed = self.install(&name, &mut |out, limit| {
            let mut file: File = file.take().ok_or("read twice")?;
            if file.metadata().map_err(|e| e.to_string())?.len() > limit {
                return Err(format!("The file is larger than {} MB", limit / (1024 * 1024)));
            }
            io::copy(&mut Read::by_ref(&mut file).take(limit), out).map_err(|e| e.to_string())
        });
        if let Err(e) = installed {
            return failed(e);
        }
        self.write_manifest();
        let info = self.scanner.reload_signatures();
        answer(true, format!("Imported '{name}' successfully."), &info, SOURCE_IMPORT)
    }

    fn run_freshclam(&self, program: &Path, cancel: &AtomicBool) -> SignatureUpdateResult {
        let settings = self.folder.join("freshclam.conf");
        let text = format!(
            "DatabaseMirror database.clamav.net\r\nDatabaseDirectory \"{}\"\r\nChecks 24\r\nConnectTimeout 20\r\nReceiveTimeout 60\r\n",
            self.folder.display()
        );
        let output = write_atomic(&settings, text.as_bytes()).map_err(|e| e.to_string()).and_then(|()| {
            let mut command = Command::new(program);
            command.arg("--config-file").arg(&settings);
            clamav::run(command, FRESHCLAM_LIMIT, cancel)
        });
        let info = self.scanner.reload_signatures();
        match output {
            Ok(o) if o.code == 0 && o.stdout.is_empty() => {
                answer(true, "ClamAV signatures are up to date.", &info, SOURCE_FRESHCLAM)
            }
            Ok(o) if o.code == 0 => answer(true, o.stdout, &info, SOURCE_FRESHCLAM),
            Ok(o) => {
                let reason = if o.stderr.is_empty() { o.stdout } else { o.stderr };
                answer(false, format!("freshclam exited with code {}: {reason}", o.code), &info, SOURCE_FRESHCLAM)
            }
            Err(e) => answer(false, e, &info, SOURCE_FRESHCLAM),
        }
    }

    /// The version in the manifest changes with every update, which also makes old cache entries invalid.
    fn write_manifest(&self) {
        let mut files: Vec<String> = std::fs::read_dir(&self.folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().is_file())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| !n.eq_ignore_ascii_case("manifest.json") && !n.eq_ignore_ascii_case("freshclam.conf"))
            .collect();
        files.sort();
        let now = Ticks::now();
        let manifest = serde_json::json!({
            "databaseVersion": version_of(now, true),
            "publishedUtc": now,
            "engineFormat": "ClamAV-Compatible (HDB/HSB/NDB/CVD)",
            "files": files,
        });
        if let Ok(text) = serde_json::to_string_pretty(&manifest) {
            let _ = write_atomic(&self.folder.join("manifest.json"), text.as_bytes());
        }
    }
}

fn has_signatures(file: &Path, kind: &str) -> bool {
    if matches!(kind, "cvd" | "cld") {
        // The header was checked when it was loaded.
        return true;
    }
    let mut database = SignatureDatabase::default();
    let _ = database.load_file(file);
    database.finish();
    database.info().total_signatures() > 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::ScanCache;
    use crate::models::ScanVerdict;
    use crate::runtime::test_support::{TempFolder, copy_signatures, hash_line, plain_config};
    use crate::scanner::ScanOptions;

    fn updater(folder: &TempFolder, feeds: Vec<String>) -> (Updater, Arc<Scanner>) {
        let signatures = copy_signatures(folder);
        let config = Arc::new(ConfigStore::new(folder.path().join("config.json")));
        let mut settings = plain_config();
        settings.signature_feed_urls = feeds;
        config.save(&settings).unwrap();
        let data = folder.path().join("data");
        let scanner = Arc::new(Scanner::new(config.clone(), ScanCache::new(None, 1000), signatures.clone(), data));
        (Updater::new(signatures, config, scanner.clone()), scanner)
    }

    #[test]
    fn imports_a_file_and_uses_it_at_once() {
        let folder = TempFolder::new("import");
        let (updater, scanner) = updater(&folder, Vec::new());
        let sample = b"MINIMALAD-UNIT-TEST-SYNTHETIC-SAMPLE-998877";
        let target = folder.path().join("sample.exe");
        std::fs::write(&target, sample).unwrap();
        let cancel = AtomicBool::new(false);
        let scan = || scanner.scan_file(&target, &ScanOptions::manual(&cancel)).result;
        assert_eq!(scan().verdict, ScanVerdict::Clean);

        let file = folder.path().join("custom-update.hsb");
        std::fs::write(&file, hash_line(sample, "Test.MinimalAD.CustomSample")).unwrap();
        let result = updater.import(&file, None);
        assert!(result.success, "{}", result.message);
        assert_eq!(result.total_signatures, 17);
        // The clean verdict from before must not be served from the cache.
        assert_eq!(scan().threat_name.as_deref(), Some("Test.MinimalAD.CustomSample"));

        std::fs::write(folder.path().join("junk.hsb"), "<html>login</html>").unwrap();
        std::fs::write(folder.path().join("a.txt"), "x").unwrap();
        for bad in ["junk.hsb", "a.txt", "missing.hsb"] {
            assert!(!updater.import(&folder.path().join(bad), None).success, "{bad}");
        }
        assert_eq!(scanner.database_info().loaded_file_count, 4);
        assert!(!updater.folder.join(".incoming").exists());
    }

    /// Answers `count` requests on 127.0.0.1 with the given status and body.
    fn server(answers: Vec<(&'static str, Vec<u8>)>) -> (u16, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let thread = std::thread::spawn(move || {
            for (status, body) in answers {
                let (mut client, _) = listener.accept().unwrap();
                let mut request = [0u8; 4096];
                let _ = client.read(&mut request);
                let head = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = client.write_all(head.as_bytes());
                let _ = client.write_all(&body);
            }
        });
        (port, thread)
    }

    #[test]
    fn downloads_feeds_and_keeps_good_files_when_one_is_bad() {
        let folder = TempFolder::new("feed");
        let good = hash_line(b"abc", "Feed.Sample").into_bytes();
        let (port, thread) = server(vec![("200 OK", good), ("200 OK", b"<html>".to_vec()), ("404 Not Found", vec![])]);
        let base = format!("http://127.0.0.1:{port}");
        let feeds = vec![
            format!("{base}/lists/new.hsb"),
            format!("{base}/minimalad-base.hsb"),
            format!("{base}/gone.hdb"),
            "http://example.org/plain.hsb".into(),
        ];
        let (updater, scanner) = updater(&folder, feeds);
        let result = updater.update(&AtomicBool::new(false));
        thread.join().unwrap();
        assert!(result.success, "{}", result.message);
        assert!(result.message.starts_with("Updated 1 signature feed file(s). Warnings: "), "{}", result.message);
        assert!(result.message.contains("404") && result.message.contains("Invalid feed URL: http://example.org"));
        assert_eq!(scanner.database_info().total_signatures(), 17);
        let manifest = std::fs::read_to_string(updater.folder.join("manifest.json")).unwrap();
        assert!(manifest.contains("new.hsb"));
    }

    #[test]
    fn without_feeds_the_local_files_are_reloaded() {
        let folder = TempFolder::new("reload");
        let (updater, _) = updater(&folder, Vec::new());
        let result = updater.update(&AtomicBool::new(false));
        assert!(result.success && result.source_used == SOURCE_LOCAL);
        assert_eq!(result.new_database_version, "2026.12.22.1");
    }
}
