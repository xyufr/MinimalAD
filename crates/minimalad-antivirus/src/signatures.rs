use crate::models::SignatureDatabaseInfo;
use aho_corasick::AhoCorasick;
use flate2::read::GzDecoder;
use minimalad_core::format::now_iso_utc;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

#[derive(Debug, Clone)]
pub struct HashSignature {
    pub expected_file_size: Option<u64>,
    pub malware_name: String,
}

#[derive(Debug, Clone)]
pub struct PatternSignature {
    pub malware_name: String,
    pub target_type: u32,
    pub fixed_offset: Option<u64>,
    pub bytes: Vec<u8>,
    pub mask: Vec<u8>,
    pub has_wildcards: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignatureManifest {
    pub database_version: String,
    pub published_utc: String,
    pub engine_format: String,
    pub files: Vec<String>,
}

/// High-performance ClamAV-compatible signature store (`.hsb`, `.hdb`, `.ndb`, `.cvd`, `.cld`)
/// with Aho-Corasick multi-pattern prefilter for exact wildcard-offset `.ndb` rules.
pub struct SignatureDatabase {
    sha256_index: HashMap<[u8; 32], Vec<HashSignature>>,
    md5_index: HashMap<[u8; 16], Vec<HashSignature>>,
    fixed_patterns: Vec<PatternSignature>,
    wildcard_patterns: Vec<PatternSignature>,
    exact_patterns: Vec<PatternSignature>,
    exact_ac: Option<AhoCorasick>,
    max_pattern_len: usize,
    info: SignatureDatabaseInfo,
}

impl SignatureDatabase {
    pub fn empty() -> Self {
        Self {
            sha256_index: HashMap::new(),
            md5_index: HashMap::new(),
            fixed_patterns: Vec::new(),
            wildcard_patterns: Vec::new(),
            exact_patterns: Vec::new(),
            exact_ac: None,
            max_pattern_len: 0,
            info: SignatureDatabaseInfo {
                database_version: "0.0.0".to_string(),
                loaded_utc: now_iso_utc(),
                ..Default::default()
            },
        }
    }

    pub fn load_from_dir(dir: &Path) -> Self {
        let mut db = Self::empty();
        if !dir.is_dir() {
            return db;
        }
        let mut versions = Vec::<String>::new();
        let manifest_path = dir.join("manifest.json");
        if let Ok(raw) = fs::read_to_string(&manifest_path)
            && let Ok(m) =
                serde_json::from_str::<SignatureManifest>(raw.trim_start_matches('\u{feff}'))
            && !m.database_version.is_empty()
        {
            versions.push(m.database_version);
        }

        let mut entries: Vec<_> = fs::read_dir(dir)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .collect();
        entries.sort_by_key(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase())
        });

        let mut cvd_declared = 0usize;
        let mut loaded_files = Vec::new();
        for path in entries {
            let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
                continue;
            };
            let ext_lower = ext.to_ascii_lowercase();
            let file_name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            match ext_lower.as_str() {
                "hsb" => {
                    if let Ok(f) = File::open(&path) {
                        db.parse_hash_stream(BufReader::new(f), true);
                        loaded_files.push(file_name);
                    }
                }
                "hdb" => {
                    if let Ok(f) = File::open(&path) {
                        db.parse_hash_stream(BufReader::new(f), false);
                        loaded_files.push(file_name);
                    }
                }
                "ndb" => {
                    if let Ok(f) = File::open(&path) {
                        db.parse_ndb_stream(BufReader::new(f));
                        loaded_files.push(file_name);
                    }
                }
                "cvd" | "cld" => {
                    if let Some((cvd_ver, sigs)) = db.load_cvd_or_cld(&path, ext_lower == "cvd") {
                        cvd_declared += sigs;
                        versions.push(format!("{file_name}:{cvd_ver}"));
                        loaded_files.push(file_name);
                    }
                }
                _ => {}
            }
        }

        db.rebuild_ac();
        let hash_count: usize = db.sha256_index.values().map(Vec::len).sum::<usize>()
            + db.md5_index.values().map(Vec::len).sum::<usize>();
        let pattern_count =
            db.fixed_patterns.len() + db.wildcard_patterns.len() + db.exact_patterns.len();
        versions.dedup();
        let db_version = if versions.is_empty() {
            "0.0.0".to_string()
        } else {
            versions.join("+")
        };

        db.info = SignatureDatabaseInfo {
            database_version: db_version,
            hash_signature_count: hash_count,
            pattern_signature_count: pattern_count,
            cvd_signature_count: cvd_declared,
            loaded_file_count: loaded_files.len(),
            loaded_utc: now_iso_utc(),
            loaded_files,
            total_signatures: hash_count + pattern_count + cvd_declared,
        };
        db
    }

    pub fn info(&self) -> &SignatureDatabaseInfo {
        &self.info
    }

    pub fn has_sha256(&self) -> bool {
        !self.sha256_index.is_empty()
    }

    pub fn has_md5(&self) -> bool {
        !self.md5_index.is_empty()
    }

    pub fn has_patterns(&self) -> bool {
        !self.fixed_patterns.is_empty()
            || !self.wildcard_patterns.is_empty()
            || !self.exact_patterns.is_empty()
    }

    pub fn max_pattern_len(&self) -> usize {
        self.max_pattern_len
    }

    pub fn match_sha256(&self, digest: &[u8; 32], file_size: u64) -> Option<&str> {
        let list = self.sha256_index.get(digest)?;
        list.iter()
            .find(|s| s.expected_file_size.is_none_or(|sz| sz == file_size))
            .map(|s| s.malware_name.as_str())
    }

    pub fn match_md5(&self, digest: &[u8; 16], file_size: u64) -> Option<&str> {
        let list = self.md5_index.get(digest)?;
        list.iter()
            .find(|s| s.expected_file_size.is_none_or(|sz| sz == file_size))
            .map(|s| s.malware_name.as_str())
    }

    /// Scans a sliding byte window starting at `window_file_offset` for `.ndb` patterns.
    pub fn match_patterns(&self, window: &[u8], window_file_offset: u64) -> Option<&str> {
        // 1. Fixed-offset rules
        for p in &self.fixed_patterns {
            let off = p.fixed_offset.unwrap_or(0);
            if off >= window_file_offset {
                let rel = (off - window_file_offset) as usize;
                if rel + p.bytes.len() <= window.len()
                    && masked_eq(&window[rel..rel + p.bytes.len()], &p.bytes, &p.mask)
                {
                    return Some(&p.malware_name);
                }
            }
        }
        // 2. Multi-pattern SIMD Aho-Corasick for exact wildcard-offset rules
        if let Some(ac) = &self.exact_ac
            && let Some(m) = ac.find(window)
        {
            return Some(&self.exact_patterns[m.pattern().as_usize()].malware_name);
        }
        // 3. Wildcard-masked floating rules
        for p in &self.wildcard_patterns {
            let plen = p.bytes.len();
            if plen > window.len() {
                continue;
            }
            if p.mask[0] == 0xFF {
                let anchor = p.bytes[0];
                let mut pos = 0;
                while pos + plen <= window.len() {
                    if let Some(rel) = window[pos..window.len() - plen + 1]
                        .iter()
                        .position(|&b| b == anchor)
                    {
                        let idx = pos + rel;
                        if masked_eq(&window[idx..idx + plen], &p.bytes, &p.mask) {
                            return Some(&p.malware_name);
                        }
                        pos = idx + 1;
                    } else {
                        break;
                    }
                }
            } else {
                for idx in 0..=window.len() - plen {
                    if masked_eq(&window[idx..idx + plen], &p.bytes, &p.mask) {
                        return Some(&p.malware_name);
                    }
                }
            }
        }
        None
    }

    fn parse_hash_stream<R: BufRead>(&mut self, reader: R, is_sha256: bool) {
        for line in reader.lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let mut parts = trimmed.splitn(3, ':');
            let Some(hash_hex) = parts.next() else {
                continue;
            };
            let Some(size_str) = parts.next() else {
                continue;
            };
            let Some(name) = parts.next() else {
                continue;
            };
            let expected_file_size = if size_str == "*" {
                None
            } else {
                match size_str.parse::<u64>() {
                    Ok(v) => Some(v),
                    Err(_) => continue,
                }
            };
            let sig = HashSignature {
                expected_file_size,
                malware_name: name.trim().to_string(),
            };
            if is_sha256 && hash_hex.len() == 64 {
                if let Some(arr) = decode_hex_fixed::<32>(hash_hex) {
                    self.sha256_index.entry(arr).or_default().push(sig);
                }
            } else if hash_hex.len() == 32
                && let Some(arr) = decode_hex_fixed::<16>(hash_hex)
            {
                self.md5_index.entry(arr).or_default().push(sig);
            }
        }
    }

    fn parse_ndb_stream<R: BufRead>(&mut self, reader: R) {
        for line in reader.lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let parts: Vec<&str> = trimmed.split(':').collect();
            if parts.len() < 4 {
                continue;
            }
            let malware_name = parts[0].trim().to_string();
            let target_type = parts[1].trim().parse::<u32>().unwrap_or(0);
            let fixed_offset = if parts[2].trim() == "*" {
                None
            } else {
                match parts[2].trim().parse::<u64>() {
                    Ok(v) => Some(v),
                    Err(_) => continue,
                }
            };
            let hex = parts[3].trim();
            if hex.len() < 8
                || !hex.len().is_multiple_of(2)
                || hex.contains(['*', '{', '}', '(', ')', '[', ']', '|'])
            {
                continue;
            }
            let mut bytes = Vec::with_capacity(hex.len() / 2);
            let mut mask = Vec::with_capacity(hex.len() / 2);
            let mut has_wildcards = false;
            let mut valid = true;
            let hb = hex.as_bytes();
            for chunk in hb.as_chunks::<2>().0 {
                if chunk == b"??" {
                    bytes.push(0);
                    mask.push(0);
                    has_wildcards = true;
                } else if let (Some(hi), Some(lo)) = (hex_nibble(chunk[0]), hex_nibble(chunk[1])) {
                    bytes.push((hi << 4) | lo);
                    mask.push(0xFF);
                } else {
                    valid = false;
                    break;
                }
            }
            if !valid || bytes.len() < 4 {
                continue;
            }
            self.max_pattern_len = self.max_pattern_len.max(bytes.len());
            let rule = PatternSignature {
                malware_name,
                target_type,
                fixed_offset,
                bytes,
                mask,
                has_wildcards,
            };
            if rule.fixed_offset.is_some() {
                self.fixed_patterns.push(rule);
            } else if rule.has_wildcards {
                self.wildcard_patterns.push(rule);
            } else {
                self.exact_patterns.push(rule);
            }
        }
    }

    fn load_cvd_or_cld(&mut self, path: &Path, is_gzip: bool) -> Option<(String, usize)> {
        let meta = fs::metadata(path).ok()?;
        let mut f = File::open(path).ok()?;
        let mut header = [0u8; 512];
        f.read_exact(&mut header).ok()?;
        let header_str = std::str::from_utf8(&header).ok()?;
        if !header_str.starts_with("ClamAV-VDB:") {
            return None;
        }
        let fields: Vec<&str> = header_str.split(':').collect();
        let ver = format!("CVD-{}", fields.get(2).copied().unwrap_or("0").trim());
        let sigs = fields
            .get(3)
            .and_then(|s| s.trim().parse::<usize>().ok())
            .unwrap_or(0);

        // Only unpack small containers (<= 4 MB) into RAM, matching C# behavior
        if meta.len() <= 4 * 1024 * 1024 {
            if is_gzip {
                let gz = GzDecoder::new(f);
                self.parse_tar_archive(gz);
            } else {
                self.parse_tar_archive(f);
            }
        }
        Some((ver, sigs))
    }

    fn parse_tar_archive<R: Read>(&mut self, reader: R) {
        let mut archive = tar::Archive::new(reader);
        let Ok(entries) = archive.entries() else {
            return;
        };
        for entry in entries.flatten() {
            let ext = entry
                .path()
                .ok()
                .and_then(|p| {
                    p.extension()
                        .map(|e| e.to_string_lossy().to_ascii_lowercase())
                })
                .unwrap_or_default();
            match ext.as_str() {
                "hsb" => self.parse_hash_stream(BufReader::new(entry), true),
                "hdb" => self.parse_hash_stream(BufReader::new(entry), false),
                "ndb" => self.parse_ndb_stream(BufReader::new(entry)),
                _ => {}
            }
        }
    }

    fn rebuild_ac(&mut self) {
        if self.exact_patterns.is_empty() {
            self.exact_ac = None;
            return;
        }
        let needles: Vec<&[u8]> = self
            .exact_patterns
            .iter()
            .map(|p| p.bytes.as_slice())
            .collect();
        self.exact_ac = AhoCorasick::new(needles).ok();
    }
}

#[inline]
fn masked_eq(slice: &[u8], pattern: &[u8], mask: &[u8]) -> bool {
    for i in 0..pattern.len() {
        if (slice[i] & mask[i]) != pattern[i] {
            return false;
        }
    }
    true
}

#[inline]
fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode_hex_fixed<const N: usize>(hex: &str) -> Option<[u8; N]> {
    if hex.len() != N * 2 {
        return None;
    }
    let mut out = [0u8; N];
    let bytes = hex.as_bytes();
    for i in 0..N {
        let hi = hex_nibble(bytes[i * 2])?;
        let lo = hex_nibble(bytes[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}
