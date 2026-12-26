//! Moves malware into a vault folder where it cannot be started, and back.
//!
//! On disk, as in the C# version: `<id>.madq` is the file with every byte XOR 0x5A, `<id>.meta.json` describes it.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use minimalad_core::paths::write_atomic;
use minimalad_core::time::Ticks;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::access::{
    Caller, FileFacts, FileIdentity, belongs_to_windows, delete_by_handle, final_path, open_to_remove, run_as,
};

const KEY: u8 = 0x5a;
const META_LIMIT: u64 = 256 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct QuarantineItem {
    pub id: String,
    pub original_path: String,
    pub threat_name: String,
    pub original_size: i64,
    pub quarantined_utc: Ticks,
    pub vault_file_path: String,
}

pub struct Quarantine {
    folder: PathBuf,
}

/// 32 hex digits, as .NET writes a GUID. Everything else could lead out of the vault.
fn is_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn new_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    // Only has to be unique: the vault files are created with "must not exist".
    let seed = format!("{:?}{}{}", Ticks::now(), std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed));
    Sha256::digest(seed)[..16].iter().map(|b| format!("{b:02x}")).collect()
}

fn copy_masked(from: &mut File, to: &mut File) -> io::Result<u64> {
    let mut buffer = vec![0u8; 64 * 1024];
    let mut total = 0;
    loop {
        let read = match from.read(&mut buffer) {
            Ok(0) => return Ok(total),
            Ok(read) => read,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        for byte in &mut buffer[..read] {
            *byte ^= KEY;
        }
        to.write_all(&buffer[..read])?;
        total += read as u64;
    }
}

impl Quarantine {
    pub fn new(folder: PathBuf) -> Self {
        Self { folder }
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    fn vault_file(&self, id: &str) -> PathBuf {
        self.folder.join(format!("{id}.madq"))
    }

    fn meta_file(&self, id: &str) -> PathBuf {
        self.folder.join(format!("{id}.meta.json"))
    }

    /// Moves a file into the vault. `scanned` is the file the verdict is about: when something else is at this path
    /// by now, nothing happens. The file is opened with the rights of `caller`, or of this process without one.
    pub fn add(
        &self,
        path: &Path,
        threat: &str,
        scanned: Option<FileIdentity>,
        caller: Option<&Caller>,
    ) -> io::Result<QuarantineItem> {
        let mut source = match open_to_remove(path, caller) {
            // A window of an administrator account runs without the administrator rights. The file was identified as
            // malware and is locked below, so the service may remove it for that account.
            Err(e)
                if e.kind() == io::ErrorKind::PermissionDenied
                    && scanned.is_some()
                    && caller.is_some_and(Caller::is_administrator) =>
            {
                open_to_remove(path, None)?
            }
            opened => opened?,
        };
        let facts = FileFacts::of(&source)?;
        if scanned.is_some_and(|identity| identity != facts.identity) {
            return Err(io::Error::other("the file was replaced after the scan"));
        }
        if belongs_to_windows(&final_path(&source).unwrap_or_else(|| path.to_owned())) {
            return Err(io::Error::other("the file is part of Windows"));
        }

        std::fs::create_dir_all(&self.folder)?;
        let id = new_id();
        let (vault, meta) = (self.vault_file(&id), self.meta_file(&id));
        let item = QuarantineItem {
            id,
            original_path: path.to_string_lossy().into_owned(),
            threat_name: threat.to_owned(),
            original_size: facts.length as i64,
            quarantined_utc: Ticks::now(),
            vault_file_path: vault.to_string_lossy().into_owned(),
        };
        let moved = (|| {
            let mut target = OpenOptions::new().write(true).create_new(true).share_mode(0).open(&vault)?;
            copy_masked(&mut source, &mut target)?;
            drop(target);
            // Everything needed for restoring is safe before the original goes.
            write_atomic(&meta, serde_json::to_string_pretty(&item)?.as_bytes())?;
            delete_by_handle(source)
        })();
        if let Err(e) = moved {
            let _ = std::fs::remove_file(&vault);
            let _ = std::fs::remove_file(&meta);
            return Err(e);
        }
        Ok(item)
    }

    /// Newest first.
    pub fn list(&self) -> Vec<QuarantineItem> {
        let mut items: Vec<_> = self.ids().filter_map(|id| self.item(&id)).collect();
        items.sort_by_key(|item| std::cmp::Reverse(item.quarantined_utc));
        items
    }

    /// Number of items, without reading them.
    pub fn count(&self) -> usize {
        self.ids().filter(|id| self.vault_file(id).is_file()).count()
    }

    fn ids(&self) -> impl Iterator<Item = String> {
        std::fs::read_dir(&self.folder).into_iter().flatten().flatten().filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            name.strip_suffix(".meta.json").filter(|id| is_id(id)).map(str::to_owned)
        })
    }

    fn item(&self, id: &str) -> Option<QuarantineItem> {
        let mut text = String::new();
        File::open(self.meta_file(id)).ok()?.take(META_LIMIT).read_to_string(&mut text).ok()?;
        let mut item: QuarantineItem = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
        // The names on disk count, not what the description claims.
        let vault = self.vault_file(id);
        if !vault.is_file() {
            return None;
        }
        item.id = id.to_owned();
        item.vault_file_path = vault.to_string_lossy().into_owned();
        Some(item)
    }

    /// Puts a file back to where it was, or to `destination`. `Ok(false)` when there is no such item.
    ///
    /// The target is only ever touched with the rights of `caller`. Otherwise somebody could replace the original
    /// folder with a link and have the service write into a system folder.
    pub fn restore(&self, id: &str, destination: Option<&Path>, caller: Option<&Caller>) -> io::Result<bool> {
        if !is_id(id) {
            return Ok(false);
        }
        let Some(item) = self.item(id) else { return Ok(false) };
        let target = destination.map_or_else(|| PathBuf::from(&item.original_path), Path::to_path_buf);
        let text = target.to_string_lossy();
        crate::access::checked_path(&text).map_err(io::Error::other)?;
        let mut source = File::open(self.vault_file(id))?;
        let mut name = target.file_name().ok_or(io::ErrorKind::InvalidFilename)?.to_os_string();
        name.push(format!(".{}.tmp", &id[..8]));
        let temporary = target.with_file_name(name);

        let mut out = run_as(caller, || {
            if let Some(folder) = target.parent() {
                std::fs::create_dir_all(folder)?;
            }
            OpenOptions::new().write(true).create_new(true).share_mode(0).open(&temporary)
        })?;
        let copied = copy_masked(&mut source, &mut out);
        drop((source, out));
        let finished = run_as(caller, || {
            copied.and_then(|_| std::fs::rename(&temporary, &target)).inspect_err(|_| {
                let _ = std::fs::remove_file(&temporary);
            })
        });
        finished?;
        self.delete(id)?;
        Ok(true)
    }

    /// Deletes an item for good. `Ok(false)` when there is no such item.
    pub fn delete(&self, id: &str) -> io::Result<bool> {
        if !is_id(id) {
            return Ok(false);
        }
        let mut removed = false;
        for file in [self.vault_file(id), self.meta_file(id)] {
            match std::fs::remove_file(file) {
                Ok(()) => removed = true,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::open_facts;
    use crate::runtime::test_support::{TempFolder, junction};

    const DATA: &[u8] = b"MINIMALAD_SYNTHETIC_MALWARE_TEST_PAYLOAD_12345";

    #[test]
    fn hides_restores_and_deletes_a_file() {
        let folder = TempFolder::new("quarantine");
        let quarantine = Quarantine::new(folder.path().join("vault"));
        let file = folder.path().join("suspicious.bin");
        std::fs::write(&file, DATA).unwrap();
        let mut permissions = file.metadata().unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&file, permissions).unwrap();

        let item = quarantine.add(&file, "Test.Synthetic.Malware", None, None).unwrap();
        assert!(!file.exists());
        let hidden = std::fs::read(&item.vault_file_path).unwrap();
        assert!(hidden.iter().zip(DATA).all(|(a, b)| a ^ KEY == *b) && hidden.len() == DATA.len());
        assert_eq!(quarantine.list(), std::slice::from_ref(&item));
        assert_eq!(quarantine.count(), 1);

        assert!(quarantine.restore(&item.id, None, None).unwrap());
        assert_eq!(std::fs::read(&file).unwrap(), DATA);
        assert!(quarantine.list().is_empty());

        let item = quarantine.add(&file, "T", None, None).unwrap();
        assert!(quarantine.delete(&item.id).unwrap());
        assert!(!quarantine.delete(&item.id).unwrap());
        assert!(!quarantine.restore(&item.id, None, None).unwrap());
    }

    #[test]
    fn reads_items_of_the_csharp_version() {
        let folder = TempFolder::new("quarantine-cs");
        let id = "0123456789abcdef0123456789abcdef";
        let target = folder.path().join("back").join("a.txt");
        let hidden: Vec<u8> = DATA.iter().map(|b| b ^ KEY).collect();
        std::fs::write(folder.path().join(format!("{id}.madq")), hidden).unwrap();
        // The vault path is from another folder on purpose: it must not be used.
        let meta = format!(
            "{{\r\n  \"Id\": \"{id}\",\r\n  \"OriginalPath\": {},\r\n  \"ThreatName\": \"T\\u002Bx\",\r\n  \"OriginalSize\": 46,\r\n  \"QuarantinedUtc\": \"2026-12-22T09:23:24.5\\u002B00:00\",\r\n  \"VaultFilePath\": \"C:\\\\Windows\\\\win.ini\"\r\n}}",
            serde_json::to_string(&target.to_string_lossy()).unwrap()
        );
        std::fs::write(folder.path().join(format!("{id}.meta.json")), meta).unwrap();
        std::fs::write(folder.path().join("broken.meta.json"), "{").unwrap();
        let quarantine = Quarantine::new(folder.path().to_owned());
        let items = quarantine.list();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].threat_name, "T+x");
        assert!(items[0].vault_file_path.ends_with(&format!("{id}.madq")));
        assert!(quarantine.restore(id, None, None).unwrap());
        assert_eq!(std::fs::read(target).unwrap(), DATA);
    }

    #[test]
    fn ids_cannot_leave_the_vault() {
        let folder = TempFolder::new("quarantine-id");
        let quarantine = Quarantine::new(folder.path().join("vault"));
        std::fs::create_dir(quarantine.folder()).unwrap();
        std::fs::write(folder.path().join("x.madq"), b"x").unwrap();
        for id in [r"..\x", "", "*", r"..\..\0123456789abcdef0123456789ab"] {
            assert!(!quarantine.delete(id).unwrap());
            assert!(!quarantine.restore(id, None, None).unwrap());
        }
        assert!(folder.path().join("x.madq").exists());
    }

    /// The classic attack: swap the folder of a detected file for a link to another place before it is removed.
    #[test]
    fn a_swapped_folder_does_not_redirect_the_removal() {
        let folder = TempFolder::new("quarantine-swap");
        let quarantine = Quarantine::new(folder.path().join("vault"));
        let (own, victim) = (folder.path().join("own"), folder.path().join("victim"));
        for dir in [&own, &victim] {
            std::fs::create_dir(dir).unwrap();
            std::fs::write(dir.join("a.dll"), DATA).unwrap();
        }
        let path = own.join("a.dll");
        let scanned = open_facts(&path, None).unwrap().identity;
        std::fs::rename(&own, folder.path().join("moved")).unwrap();
        junction(&own, &victim);
        assert!(quarantine.add(&path, "T", Some(scanned), None).is_err());
        assert!(victim.join("a.dll").exists());
        assert!(quarantine.list().is_empty());
    }

    #[test]
    fn files_of_windows_are_never_taken() {
        let folder = TempFolder::new("quarantine-win");
        let quarantine = Quarantine::new(folder.path().join("vault"));
        // Without elevation this already fails to open, so nothing is at risk here.
        let file = Path::new(r"C:\Windows\System32\win32k.sys");
        assert!(quarantine.add(file, "T", None, None).is_err());
        assert!(file.exists() && quarantine.list().is_empty());
    }
}
