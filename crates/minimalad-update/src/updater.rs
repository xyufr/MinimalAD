//! Finds, downloads and verifies a new version.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

use crate::release::RELEASES_URL;
use crate::{
    AppRelease, Body, Result, Signature, Transport, UpdateError, UpdateLock, Version, WinHttp, check_signature,
    require_same_signer,
};

/// The first automatic check after the program started, and the time between two checks.
pub const FIRST_CHECK_DELAY: Duration = Duration::from_secs(15);
pub const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

const CHECK_TIMEOUT: Duration = Duration::from_secs(20);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const MAX_LIST_BYTES: u64 = 8 * 1024 * 1024;

/// Finds and downloads new versions from the GitHub releases of this project.
pub struct Updater {
    transport: Box<dyn Transport>,
    current: Version,
    folder: PathBuf,
    lock_name: String,
    known: Mutex<Option<AppRelease>>,
}

impl Default for Updater {
    fn default() -> Self {
        Self::new()
    }
}

impl Updater {
    pub fn new() -> Self {
        let folder = std::env::temp_dir().join("MinimalAD-Update");
        Self::with(Box::new(WinHttp), Version::current(), folder, UpdateLock::NAME)
    }

    /// For tests: another network, version, download folder and lock.
    pub fn with(transport: Box<dyn Transport>, current: Version, folder: PathBuf, lock_name: &str) -> Self {
        Self { transport, current, folder, lock_name: lock_name.into(), known: Mutex::new(None) }
    }

    /// The newest version found so far.
    pub fn known(&self) -> Option<AppRelease> {
        self.known.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Asks GitHub. A version found earlier is kept when the answer has none.
    pub fn find(&self) -> Result<Option<AppRelease>> {
        let mut body = self.transport.get(RELEASES_URL)?;
        let mut json = Vec::new();
        read_all(&mut *body, MAX_LIST_BYTES, CHECK_TIMEOUT, &AtomicBool::new(false), |piece, _| {
            json.extend_from_slice(piece);
            Ok(())
        })?;
        let json =
            String::from_utf8(json).map_err(|_| UpdateError::Invalid("Unexpected answer from GitHub.".into()))?;
        let found = AppRelease::parse_list(&json, self.current)?;
        let mut known = self.known.lock().unwrap_or_else(|e| e.into_inner());
        if found.is_some() {
            *known = found;
        }
        Ok(known.clone())
    }

    /// Quiet check in the background, which also removes what the previous update left behind.
    /// Returns the new version the first time it is seen. Being offline is no error.
    pub fn check_quietly(&self, automatic: bool) -> Option<Version> {
        self.remove_leftovers();
        if !automatic {
            return None;
        }
        let before = self.known().map(|r| r.version);
        let found = self.find().ok()??.version;
        (Some(found) != before).then_some(found)
    }

    /// Deletes old downloads, unless an update is running.
    pub fn remove_leftovers(&self) {
        if self.folder.exists()
            && let Ok(_lock) = UpdateLock::acquire(&self.lock_name)
        {
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }

    /// Downloads and verifies the program. `progress` gets whole percents, each once.
    ///
    /// `cancel` is looked at between network reads. When the network hangs, that can take up to 15 seconds.
    pub fn download(
        &self,
        release: &AppRelease,
        progress: &mut dyn FnMut(u8),
        cancel: &AtomicBool,
    ) -> Result<VerifiedUpdate> {
        // Checked again here, so that no caller can install an older version by mistake.
        if release.version <= self.current {
            return Err(UpdateError::Invalid("This version is not newer than the running one.".into()));
        }
        if release.size == 0 || release.size > crate::MAX_DOWNLOAD_BYTES {
            return Err(UpdateError::Invalid("The new version has an unexpected size.".into()));
        }
        let lock = UpdateLock::acquire(&self.lock_name)?;
        let folder = self.new_folder()?;
        let path = folder.join(format!("MinimalAD-{}.exe", release.version));
        let result = self.download_to(release, &path, progress, cancel).and_then(|()| {
            let (file, signature) = self.verify(&path, &release.sha256)?;
            Ok(VerifiedUpdate {
                version: release.version,
                sha256: release.sha256.clone(),
                path,
                signature,
                _file: file,
                _lock: lock,
            })
        });
        if result.is_err() {
            let _ = std::fs::remove_dir_all(&folder);
        }
        result
    }

    /// A folder that did not exist before. Otherwise a DLL placed there earlier would be loaded by the new program,
    /// which runs with administrator rights.
    fn new_folder(&self) -> Result<PathBuf> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        std::fs::create_dir_all(&self.folder)?;
        let time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let folder = self.folder.join(format!("{:x}-{time:x}-{id:x}", std::process::id()));
        std::fs::create_dir(&folder)?;
        Ok(folder)
    }

    fn download_to(
        &self,
        release: &AppRelease,
        path: &Path,
        progress: &mut dyn FnMut(u8),
        cancel: &AtomicBool,
    ) -> Result<()> {
        progress(0);
        let mut body = self.transport.get(&release.url)?;
        let mut file = OpenOptions::new().write(true).create_new(true).share_mode(0).open(path)?;
        let mut shown = 0;
        let total = read_all(&mut *body, release.size, DOWNLOAD_TIMEOUT, cancel, |piece, total| {
            file.write_all(piece)?;
            let percent = (total * 100 / release.size) as u8;
            if percent != shown {
                shown = percent;
                progress(percent);
            }
            Ok(())
        })?;
        if total != release.size {
            return Err(UpdateError::Network("The download is incomplete.".into()));
        }
        file.sync_all()?;
        Ok(())
    }

    fn verify(&self, path: &Path, sha256: &str) -> Result<(File, Signature)> {
        let file = open_verified(path, sha256)?;
        let signature = check_signature(path, &file);
        let own = std::env::current_exe()?;
        require_same_signer(&check_signature(&own, &File::open(&own)?), &signature)?;
        Ok((file, signature))
    }
}

/// Reads until the end, but never more than `limit` bytes and never longer than `timeout`.
fn read_all(
    body: &mut dyn Body,
    limit: u64,
    timeout: Duration,
    cancel: &AtomicBool,
    mut use_piece: impl FnMut(&[u8], u64) -> Result<()>,
) -> Result<u64> {
    let start = Instant::now();
    let mut buffer = vec![0u8; 81_920];
    let mut total = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(UpdateError::Cancelled);
        }
        if start.elapsed() > timeout {
            return Err(UpdateError::Network("The connection to GitHub is too slow.".into()));
        }
        let read = body.read(&mut buffer)?;
        if read == 0 {
            return Ok(total);
        }
        total += read as u64;
        if total > limit {
            return Err(UpdateError::Invalid("GitHub sent more data than expected.".into()));
        }
        use_piece(&buffer[..read], total)?;
    }
}

/// Opens the file for reading, blocks changes to it and checks its content.
pub fn open_verified(path: &Path, sha256: &str) -> Result<File> {
    let mut file = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 81_920];
    loop {
        match file.read(&mut buffer)? {
            0 => break,
            read => hash.update(&buffer[..read]),
        }
    }
    file.rewind()?;
    let actual: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if actual.eq_ignore_ascii_case(sha256) {
        Ok(file)
    } else {
        Err(UpdateError::Invalid("The downloaded file does not match the published SHA-256.".into()))
    }
}

/// A checked download. While this lives, nobody can change, rename or delete the file, and no other update can
/// start. Keep it until the process ends.
#[derive(Debug)]
pub struct VerifiedUpdate {
    pub version: Version,
    pub path: PathBuf,
    pub sha256: String,
    /// `Unsigned` must be shown as such and not as an error.
    pub signature: Signature,
    _file: File,
    _lock: UpdateLock,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestDir;
    use std::sync::Arc;

    struct FakeBody(Vec<u8>, usize);

    impl Body for FakeBody {
        fn read(&mut self, buffer: &mut [u8]) -> Result<usize> {
            let count = self.0.len().min(self.1).min(buffer.len());
            buffer[..count].copy_from_slice(&self.0[..count]);
            self.0.drain(..count);
            Ok(count)
        }
    }

    /// Answers the list address with `list` and everything else with `file`.
    struct FakeNetwork {
        list: Mutex<Option<String>>,
        file: Vec<u8>,
    }

    impl Transport for Arc<FakeNetwork> {
        fn get(&self, url: &str) -> Result<Box<dyn Body>> {
            let bytes = if url == RELEASES_URL {
                let list = self.list.lock().unwrap().clone();
                list.ok_or_else(|| UpdateError::Network("offline".into()))?.into_bytes()
            } else {
                self.file.clone()
            };
            Ok(Box::new(FakeBody(bytes, 1000)))
        }
    }

    fn hex(bytes: &[u8]) -> String {
        Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
    }

    fn list(version: &str, content: &[u8]) -> String {
        serde_json::json!([{
            "tag_name": format!("v{version}"),
            "assets": [{
                "name": "MinimalAD.exe",
                "size": content.len(),
                "digest": format!("sha256:{}", hex(content)),
                "browser_download_url": format!("{}v{version}/MinimalAD.exe", crate::release::DOWNLOAD_ROOT),
            }]
        }])
        .to_string()
    }

    fn updater(dir: &TestDir, network: &Arc<FakeNetwork>) -> Updater {
        let lock = format!(r"Local\{}", dir.path().file_name().unwrap().to_string_lossy());
        Updater::with(Box::new(network.clone()), Version::new(2, 0, 0), dir.path().join("update"), &lock)
    }

    fn network(list: Option<String>, file: &[u8]) -> Arc<FakeNetwork> {
        Arc::new(FakeNetwork { list: Mutex::new(list), file: file.to_vec() })
    }

    #[test]
    fn downloads_verifies_and_locks() {
        let (dir, content) = (TestDir::new(), vec![7u8; 250_000]);
        let network = network(Some(list("2.0.1", &content)), &content);
        let updater = updater(&dir, &network);
        let release = updater.find().unwrap().unwrap();
        let mut seen = Vec::new();
        let update = updater.download(&release, &mut |p| seen.push(p), &AtomicBool::new(false)).unwrap();
        assert_eq!(seen, (0..=100).collect::<Vec<u8>>());
        assert_eq!(update.signature, Signature::Unsigned);
        assert_eq!(std::fs::read(&update.path).unwrap(), content);
        assert!(std::fs::write(&update.path, "changed").is_err());
        assert!(std::fs::remove_file(&update.path).is_err());
        assert!(std::fs::rename(&update.path, update.path.with_extension("old")).is_err());

        // Neither a second update nor the clean-up may touch it.
        let again = updater.download(&release, &mut |_| {}, &AtomicBool::new(false));
        assert!(matches!(again, Err(UpdateError::Busy)));
        updater.remove_leftovers();
        assert!(update.path.exists());
        drop(update);
        updater.remove_leftovers();
        assert!(!dir.path().join("update").exists());
    }

    #[test]
    fn a_failed_download_leaves_nothing() {
        let (dir, content) = (TestDir::new(), vec![7u8; 5000]);
        let cases = [
            (vec![8u8; 5000], false), // other content
            (vec![7u8; 5001], false), // too long
            (vec![7u8; 4999], false), // too short
            (content.clone(), true),  // cancelled
        ];
        for (sent, cancelled) in cases {
            let network = network(Some(list("2.0.1", &content)), &sent);
            let updater = updater(&dir, &network);
            let release = updater.find().unwrap().unwrap();
            let result = updater.download(&release, &mut |_| {}, &AtomicBool::new(cancelled));
            assert_eq!(matches!(result, Err(UpdateError::Cancelled)), cancelled);
            assert!(result.is_err());
            assert_eq!(std::fs::read_dir(dir.path().join("update")).unwrap().count(), 0);
        }
    }

    #[test]
    fn never_downgrades() {
        let (dir, content) = (TestDir::new(), b"x".to_vec());
        let network = network(Some(list("1.0.12", &content)), &content);
        let updater = updater(&dir, &network);
        assert_eq!(updater.find().unwrap(), None);
        for version in [Version::new(1, 0, 12), Version::new(2, 0, 0)] {
            let release = AppRelease { version, url: "x".into(), size: 1, sha256: hex(&content), notes: String::new() };
            assert!(updater.download(&release, &mut |_| {}, &AtomicBool::new(false)).is_err());
        }
    }

    #[test]
    fn background_check_reports_each_version_once() {
        let (dir, content) = (TestDir::new(), b"x".to_vec());
        let network = network(None, &content);
        let updater = updater(&dir, &network);
        assert_eq!(updater.check_quietly(true), None, "offline");
        *network.list.lock().unwrap() = Some(list("2.0.1", &content));
        assert_eq!(updater.check_quietly(false), None, "turned off");
        assert_eq!(updater.check_quietly(true), Some(Version::new(2, 0, 1)));
        assert_eq!(updater.check_quietly(true), None);
        *network.list.lock().unwrap() = Some("[]".into());
        assert_eq!(updater.find().unwrap().unwrap().version, Version::new(2, 0, 1), "a known version is kept");
        *network.list.lock().unwrap() = Some(list("2.0.2", &content));
        assert_eq!(updater.check_quietly(true), Some(Version::new(2, 0, 2)));
    }

    #[test]
    fn open_verified_rejects_wrong_content_and_locks_the_file() {
        let dir = TestDir::new();
        let path = dir.path().join("file");
        std::fs::write(&path, "hello").unwrap();
        assert!(matches!(open_verified(&path, &"a".repeat(64)), Err(UpdateError::Invalid(_))));
        {
            let _file = open_verified(&path, &hex(b"hello").to_uppercase()).unwrap();
            assert!(std::fs::write(&path, "changed").is_err());
            assert!(std::fs::remove_file(&path).is_err());
        }
        std::fs::remove_file(&path).unwrap();
    }
}
