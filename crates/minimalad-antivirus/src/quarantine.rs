use crate::models::QuarantineItem;
use minimalad_core::format::now_iso_utc;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const OBFUSCATION_KEY: u8 = 0x5A;
const CHUNK_SIZE: usize = 64 * 1024;
static SEQ: AtomicU64 = AtomicU64::new(1);

/// Wire- and file-compatible with C# `QuarantineManager` (0x5A XOR `.madq` + `.meta.json`).
pub struct QuarantineManager {
    dir: PathBuf,
}

impl QuarantineManager {
    pub fn new(dir: impl AsRef<Path>) -> Self {
        let dir = dir.as_ref().to_path_buf();
        let _ = fs::create_dir_all(&dir);
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn quarantine_file(
        &self,
        file_path: &Path,
        threat_name: &str,
    ) -> std::io::Result<QuarantineItem> {
        fs::create_dir_all(&self.dir)?;
        let abs = fs::canonicalize(file_path).unwrap_or_else(|_| file_path.to_path_buf());
        let orig_path_clean = abs
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_string();
        let original_size = fs::metadata(file_path)?.len();
        let id = generate_id();
        let vault_path = self.dir.join(format!("{id}.madq"));
        let meta_path = self.dir.join(format!("{id}.meta.json"));

        xor_copy(file_path, &vault_path)?;
        fs::remove_file(file_path)?;

        let item = QuarantineItem {
            id,
            original_path: orig_path_clean,
            threat_name: threat_name.to_string(),
            original_size,
            quarantined_utc: now_iso_utc(),
            vault_file_path: vault_path.to_string_lossy().into_owned(),
        };
        let json = serde_json::to_string_pretty(&item)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        fs::write(&meta_path, json)?;
        Ok(item)
    }

    pub fn list_items(&self) -> Vec<QuarantineItem> {
        let mut items = Vec::new();
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return items;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if !name.ends_with(".meta.json") {
                continue;
            }
            if let Ok(raw) = fs::read_to_string(&path)
                && let Ok(item) =
                    serde_json::from_str::<QuarantineItem>(raw.trim_start_matches('\u{feff}'))
                && Path::new(&item.vault_file_path).is_file()
            {
                items.push(item);
            }
        }
        items.sort_by(|a, b| b.quarantined_utc.cmp(&a.quarantined_utc));
        items
    }

    pub fn restore(&self, id: &str, override_destination: Option<&Path>) -> std::io::Result<bool> {
        let meta_path = self.dir.join(format!("{id}.meta.json"));
        let raw = match fs::read_to_string(&meta_path) {
            Ok(s) => s,
            Err(_) => return Ok(false),
        };
        let item: QuarantineItem = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let vault = PathBuf::from(&item.vault_file_path);
        if !vault.is_file() {
            return Ok(false);
        }
        let dest = override_destination
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(&item.original_path));
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        xor_copy(&vault, &dest)?;
        self.delete(id)?;
        Ok(true)
    }

    pub fn delete(&self, id: &str) -> std::io::Result<bool> {
        let vault = self.dir.join(format!("{id}.madq"));
        let meta = self.dir.join(format!("{id}.meta.json"));
        let mut removed = false;
        if vault.is_file() {
            fs::remove_file(&vault)?;
            removed = true;
        }
        if meta.is_file() {
            fs::remove_file(&meta)?;
            removed = true;
        }
        Ok(removed)
    }
}

fn xor_copy(src: &Path, dst: &Path) -> std::io::Result<()> {
    let mut reader = File::open(src)?;
    let mut writer = File::create(dst)?;
    let mut buf = vec![0u8; CHUNK_SIZE];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        for b in &mut buf[..n] {
            *b ^= OBFUSCATION_KEY;
        }
        writer.write_all(&buf[..n])?;
    }
    writer.flush()?;
    Ok(())
}

fn generate_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed) as u128;
    let pid = std::process::id() as u128;
    let val = nanos ^ (seq << 64) ^ (pid << 96);
    format!("{val:032x}")
}
