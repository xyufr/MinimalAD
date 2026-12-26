//! ClamAV signature files, indexed for scanning:
//! - `.hsb`: SHA-256 and size
//! - `.hdb`: MD5 and size
//! - `.ndb`: byte patterns with `??` wildcards at any or a fixed offset
//! - `.cvd` / `.cld`: containers. Small ones are read; of the large official ones only the header, because the
//!   external ClamAV engine uses those and loading them would take more than a gigabyte.

use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use aho_corasick::{AhoCorasick, Span, packed};
use minimalad_core::text::eq_ignore_case;
use minimalad_core::time::Ticks;

use crate::inflate;
use crate::models::SignatureDatabaseInfo;

/// Larger containers are not unpacked.
const COMPACT_CONTAINER: u64 = 4 * 1024 * 1024;
const UNPACKED_LIMIT: usize = 64 * 1024 * 1024;
/// Longer lines are damaged or hostile files, not signatures.
const LINE_LIMIT: u64 = 1024 * 1024;
const ANY_SIZE: i64 = i64::MIN;

/// Threat names, one after the other in a single allocation.
#[derive(Default)]
struct Names(String);

#[derive(Clone, Copy)]
struct Name(u32, u32);

impl Names {
    fn add(&mut self, name: &str) -> Name {
        let start = self.0.len() as u32;
        self.0.push_str(name);
        Name(start, name.len() as u32)
    }

    fn get(&self, name: Name) -> &str {
        self.0.get(name.0 as usize..(name.0 + name.1) as usize).unwrap_or_default()
    }
}

struct Hash<const N: usize> {
    hash: [u8; N],
    size: i64,
    name: Name,
}

/// Sorted by hash. Signatures with the same hash keep the order of the files.
type Hashes<const N: usize> = Vec<Hash<N>>;

fn find<'a, const N: usize>(hashes: &Hashes<N>, names: &'a Names, hash: &[u8; N], size: u64) -> Option<&'a str> {
    let first = hashes.partition_point(|h| h.hash < *hash);
    hashes[first..]
        .iter()
        .take_while(|h| h.hash == *hash)
        .find(|h| h.size == ANY_SIZE || h.size == size as i64)
        .map(|h| names.get(h.name))
}

fn distinct<const N: usize>(hashes: &Hashes<N>) -> usize {
    hashes.chunk_by(|a, b| a.hash == b.hash).count()
}

struct Pattern {
    name: Name,
    offset: Option<u64>,
    bytes: Box<[u8]>,
    /// 0xFF for a byte that must match and 0 for a wildcard. Empty when every byte must match.
    mask: Box<[u8]>,
}

impl Pattern {
    fn matches(&self, window: &[u8], at: usize) -> bool {
        let Some(part) = window.get(at..at + self.bytes.len()) else { return false };
        if self.mask.is_empty() {
            return part == &*self.bytes;
        }
        part.iter().zip(&*self.bytes).zip(&*self.mask).all(|((a, b), m)| a & m == b & m)
    }

    /// The longest part without wildcards, as position and length.
    fn literal(&self) -> (usize, usize) {
        if self.mask.is_empty() {
            return (0, self.bytes.len());
        }
        let (mut best, mut start) = ((0, 0), 0);
        for i in 0..=self.mask.len() {
            if self.mask.get(i).copied().unwrap_or(0) == 0 {
                if i - start > best.1 {
                    best = (start, i - start);
                }
                start = i + 1;
            }
        }
        best
    }
}

#[derive(Default)]
pub struct SignatureDatabase {
    sha256: Hashes<32>,
    md5: Hashes<16>,
    names: Names,
    patterns: Vec<Pattern>,
    max_pattern: usize,
    /// Patterns bound to an offset, and the end of the last place one of them can be.
    fixed: Vec<u32>,
    fixed_end: u64,
    /// Finds the literal part of all other patterns in one pass.
    literals: Literals,
    /// For each literal its pattern, and where the literal is inside it.
    literal_of: Vec<(u32, u32)>,
    declared: i32,
    version: String,
    loaded_utc: Ticks,
    files: Vec<String>,
    fingerprint: u64,
}

impl SignatureDatabase {
    pub fn load_from_directory(folder: &Path) -> Self {
        let mut db = Self { version: "0.0.0".into(), ..Self::default() };
        let mut files: Vec<PathBuf> = match std::fs::read_dir(folder) {
            Ok(entries) => entries.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect(),
            Err(_) => Vec::new(),
        };
        files.sort_by_cached_key(|p| p.to_string_lossy().to_uppercase());

        let mut versions: Vec<String> = Vec::new();
        let mut add_version = |version: String| {
            if !version.trim().is_empty() && !versions.iter().any(|v| eq_ignore_case(v, &version)) {
                versions.push(version);
            }
        };
        if let Some(version) = manifest_version(&folder.join("manifest.json")) {
            add_version(version);
        }
        let mut newest = None;
        for file in &files {
            let loaded = match extension(file).as_str() {
                "hsb" | "hdb" | "ndb" => db.load_file(file).is_ok(),
                "cvd" | "cld" => match db.load_container(file) {
                    Some(version) => {
                        add_version(version);
                        true
                    }
                    None => false,
                },
                _ => false,
            };
            if loaded && let Ok(metadata) = file.metadata() {
                let modified = metadata.modified().map(Ticks::from_system).unwrap_or_default();
                newest = newest.max(Some(modified));
                for part in [metadata.len(), modified.0 as u64, text_hash(&file.to_string_lossy())] {
                    db.fingerprint = (db.fingerprint ^ part).wrapping_mul(0x0100_0000_01b3).rotate_left(23);
                }
            }
        }
        if !versions.is_empty() {
            db.version = versions.join("+");
        } else if let Some(newest) = newest {
            db.version = version_of(newest, false);
        }
        db.finish();
        db
    }

    /// Loads one `.hsb`, `.hdb` or `.ndb` file. Call [`finish`](Self::finish) after the last one.
    pub fn load_file(&mut self, file: &Path) -> std::io::Result<()> {
        let kind = extension(file);
        let reader = BufReader::with_capacity(64 * 1024, File::open(file)?);
        self.load_lines(reader, &kind)?;
        self.files.push(file.to_string_lossy().into_owned());
        Ok(())
    }

    pub fn load_lines(&mut self, mut reader: impl BufRead, kind: &str) -> std::io::Result<()> {
        let mut line = Vec::new();
        loop {
            line.clear();
            if (&mut reader).take(LINE_LIMIT).read_until(b'\n', &mut line)? == 0 {
                return Ok(());
            }
            let text = String::from_utf8_lossy(&line);
            let text = text.trim_start_matches('\u{feff}').trim();
            if text.is_empty() || text.starts_with('#') {
                continue;
            }
            if kind == "ndb" { self.add_pattern(text) } else { self.add_hash(text, kind == "hsb") }
        }
    }

    /// `Hash:Size:Name`, where the size may be `*`.
    fn add_hash(&mut self, line: &str, sha256: bool) {
        let mut parts = line.split(':');
        let (Some(hash), Some(size), Some(name)) = (parts.next(), parts.next(), parts.next()) else { return };
        let (hash, name) = (hash.trim(), name.trim());
        let size = size.trim().parse().unwrap_or(ANY_SIZE);
        if name.is_empty() {
            return;
        }
        // The length tells the kind of hash, so files that mix both work too.
        if sha256 && let Some(hash) = hex::<32>(hash) {
            self.sha256.push(Hash { hash, size, name: self.names.add(name) });
        } else if let Some(hash) = hex::<16>(hash) {
            self.md5.push(Hash { hash, size, name: self.names.add(name) });
        }
    }

    /// `Name:TargetType:Offset:HexSignature[:MinFL[:MaxFL]]`
    fn add_pattern(&mut self, line: &str) {
        let parts: Vec<&str> = line.split(':').map(str::trim).collect();
        let [name, _target, offset, signature, ..] = parts[..] else { return };
        let Some((bytes, mask)) = parse_pattern(signature) else { return };
        // A signature of wildcards alone would call every file malware.
        if bytes.len() < 4 || mask.iter().all(|m| *m == 0) {
            return;
        }
        let exact = mask.iter().all(|m| *m == 0xff);
        self.max_pattern = self.max_pattern.max(bytes.len());
        let name = self.names.add(name);
        self.patterns.push(Pattern {
            name,
            offset: offset.parse::<i64>().ok().and_then(|o| u64::try_from(o).ok()),
            bytes: bytes.into(),
            mask: if exact { Box::default() } else { mask.into() },
        });
    }

    /// Reads the 512-byte header, and the content of small containers.
    fn load_container(&mut self, file: &Path) -> Option<String> {
        let mut reader = File::open(file).ok()?;
        let length = reader.metadata().ok()?.len();
        let mut header = [0u8; 512];
        reader.read_exact(&mut header).ok()?;
        let header = String::from_utf8_lossy(&header);
        let header = header.trim_end_matches(['\0', ' ']);
        // ClamAV-VDB:build time:version:signatures:level:md5:signature:builder:time
        let fields: Vec<&str> = header.strip_prefix("ClamAV-VDB:")?.split(':').collect();
        let version = fields.get(1).map_or("CVD".to_owned(), |v| format!("CVD-{v}"));
        if let Some(count) = fields.get(2).and_then(|c| c.trim().parse::<i32>().ok()) {
            self.declared = self.declared.saturating_add(count);
        }
        if length <= COMPACT_CONTAINER {
            let mut content = Vec::new();
            if reader.take(COMPACT_CONTAINER).read_to_end(&mut content).is_ok() {
                if inflate::is_gzip(&content) {
                    content = inflate::gunzip(&content, UNPACKED_LIMIT).unwrap_or_default();
                }
                inflate::untar(&content, |name, data| {
                    let kind = extension(Path::new(name));
                    if matches!(kind.as_str(), "hsb" | "hdb" | "ndb") {
                        let _ = self.load_lines(data, &kind);
                    }
                });
            }
        }
        self.files.push(file.to_string_lossy().into_owned());
        Some(format!("{}:{version}", file.file_stem()?.to_string_lossy()))
    }

    /// Sorts the hashes and builds the pattern search.
    pub fn finish(&mut self) {
        self.sha256.sort_by_key(|entry| entry.hash);
        self.md5.sort_by_key(|entry| entry.hash);
        self.sha256.shrink_to_fit();
        self.md5.shrink_to_fit();
        self.patterns.shrink_to_fit();
        self.names.0.shrink_to_fit();
        self.fixed.clear();
        self.literal_of.clear();
        let mut literals = Vec::new();
        for (index, pattern) in self.patterns.iter().enumerate() {
            match pattern.offset {
                Some(offset) => {
                    self.fixed.push(index as u32);
                    self.fixed_end = self.fixed_end.max(offset.saturating_add(pattern.bytes.len() as u64));
                }
                None => {
                    let (start, length) = pattern.literal();
                    literals.push(&pattern.bytes[start..start + length]);
                    self.literal_of.push((index as u32, start as u32));
                }
            }
        }
        self.literals = Literals::new(&literals);
        self.loaded_utc = Ticks::now();
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    /// Changes when any loaded file changed, even if the version text did not.
    pub fn fingerprint(&self) -> u64 {
        self.fingerprint
    }

    pub fn info(&self) -> SignatureDatabaseInfo {
        let count = |n: usize| i32::try_from(n).unwrap_or(i32::MAX);
        SignatureDatabaseInfo {
            database_version: self.version.clone(),
            hash_signature_count: count(distinct(&self.sha256) + distinct(&self.md5)),
            pattern_signature_count: count(self.patterns.len()),
            cvd_signature_count: self.declared,
            loaded_file_count: count(self.files.len()),
            loaded_utc: self.loaded_utc,
            loaded_files: self.files.clone(),
        }
    }

    pub(crate) fn needs_sha256(&self) -> bool {
        !self.sha256.is_empty()
    }

    pub(crate) fn needs_md5(&self) -> bool {
        !self.md5.is_empty()
    }

    pub(crate) fn needs_patterns(&self) -> bool {
        !self.patterns.is_empty()
    }

    /// How much of the previous window must be kept so that no match is cut in two.
    pub(crate) fn overlap(&self) -> usize {
        self.max_pattern.saturating_sub(1)
    }

    pub(crate) fn find_sha256(&self, hash: &[u8; 32], size: u64) -> Option<&str> {
        find(&self.sha256, &self.names, hash, size)
    }

    pub(crate) fn find_md5(&self, hash: &[u8; 16], size: u64) -> Option<&str> {
        find(&self.md5, &self.names, hash, size)
    }

    /// The first signature, in file order, that matches inside this part of a file.
    pub(crate) fn find_pattern(&self, window: &[u8], window_start: u64) -> Option<&str> {
        let mut best: Option<u32> = None;
        if window_start < self.fixed_end {
            best = self.fixed.iter().copied().find(|index| {
                let pattern = &self.patterns[*index as usize];
                pattern.offset.and_then(|o| o.checked_sub(window_start)).is_some_and(|at| {
                    usize::try_from(at).is_ok_and(|at| at < window.len() && pattern.matches(window, at))
                })
            });
        }
        self.literals.find_all(window, |literal, start| {
            let (index, inside) = self.literal_of[literal];
            if best.is_none_or(|b| index < b)
                && let Some(at) = start.checked_sub(inside as usize)
                && self.patterns[index as usize].matches(window, at)
            {
                best = Some(index);
            }
        });
        best.map(|index| self.names.get(self.patterns[index as usize].name))
    }
}

/// Finds the fixed parts of patterns, also where they overlap.
#[derive(Default)]
enum Literals {
    #[default]
    None,
    /// Compares many bytes at once, several times as fast. Only possible with few literals.
    Few(packed::Searcher, Vec<Box<[u8]>>),
    Many(AhoCorasick),
}

impl Literals {
    fn new(literals: &[&[u8]]) -> Self {
        if literals.is_empty() {
            return Self::None;
        }
        // Without the processor instructions for it, or with too many literals, there is no such search.
        match packed::Searcher::new(literals) {
            Some(search) => Self::Few(search, literals.iter().map(|l| Box::from(*l)).collect()),
            None => AhoCorasick::new(literals).map_or(Self::None, Self::Many),
        }
    }

    /// Calls `found` with the number of the literal and its place.
    fn find_all(&self, window: &[u8], mut found: impl FnMut(usize, usize)) {
        match self {
            Self::None => {}
            Self::Few(search, literals) => {
                let mut from = 0;
                while let Some(place) = search.find_in(window, Span { start: from, end: window.len() }) {
                    // The search only reports one literal per place.
                    let rest = &window[place.start()..];
                    for (index, _) in literals.iter().enumerate().filter(|(_, literal)| rest.starts_with(literal)) {
                        found(index, place.start());
                    }
                    from = place.start() + 1;
                }
            }
            Self::Many(search) => {
                search.find_overlapping_iter(window).for_each(|m| found(m.pattern().as_usize(), m.start()));
            }
        }
    }
}

/// `2026.12.22.0923`, with seconds when two updates in one minute must differ.
pub(crate) fn version_of(time: Ticks, seconds: bool) -> String {
    let c = time.calendar();
    let mut text = format!("{:04}.{:02}.{:02}.{:02}{:02}", c.year, c.month, c.day, c.hour, c.minute);
    if seconds {
        text.push_str(&format!("{:02}", c.second));
    }
    text
}

pub(crate) fn extension(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

fn text_hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, b| (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

fn manifest_version(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let manifest: serde_json::Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    manifest.get("databaseVersion")?.as_str().map(str::to_owned)
}

fn nibble(c: u8) -> Option<u8> {
    char::from(c).to_digit(16).map(|d| d as u8)
}

fn hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let text = text.as_bytes();
    if text.len() != N * 2 {
        return None;
    }
    let mut out = [0; N];
    for (byte, pair) in out.iter_mut().zip(text.as_chunks::<2>().0) {
        *byte = nibble(pair[0])? << 4 | nibble(pair[1])?;
    }
    Some(out)
}

/// Bytes and mask of a pattern. The advanced syntax (`*`, `{n-m}`, `(a|b)`, `[]`, half-byte wildcards) is left to
/// the external engine.
fn parse_pattern(text: &str) -> Option<(Vec<u8>, Vec<u8>)> {
    let text = text.as_bytes();
    if text.is_empty() || !text.len().is_multiple_of(2) {
        return None;
    }
    text.as_chunks::<2>()
        .0
        .iter()
        .map(|pair| match pair {
            b"??" => Some((0, 0)),
            _ => Some((nibble(pair[0])? << 4 | nibble(pair[1])?, 0xff)),
        })
        .collect::<Option<Vec<_>>>()
        .map(|pairs| pairs.into_iter().unzip())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::test_support::{TempFolder, repo_signatures};

    fn database(ndb: &str) -> SignatureDatabase {
        let mut db = SignatureDatabase::default();
        db.load_lines(ndb.as_bytes(), "ndb").unwrap();
        db.finish();
        db
    }

    #[test]
    fn both_searches_find_the_same() {
        let literals: [&[u8]; 5] = [b"abab", b"ab", b"ba", b"xyz", b"abab-long literal"];
        let few = Literals::new(&literals);
        let many = Literals::Many(AhoCorasick::new(literals).unwrap());
        let text = [&b"ababab-abab-long literal xy xyzxyz ".repeat(9)[..], b"ab"].concat();
        for end in [0, 1, 2, 5, 40, text.len()] {
            let all = |search: &Literals| {
                let mut places = Vec::new();
                search.find_all(&text[..end], |literal, at| places.push((at, literal)));
                places.sort_unstable();
                places
            };
            assert_eq!(all(&few), all(&many), "{end}");
        }
    }

    #[test]
    fn loads_the_shipped_signatures_like_the_csharp_version() {
        let db = SignatureDatabase::load_from_directory(&repo_signatures());
        let info = db.info();
        // Numbers reported by the C# service for the same files.
        assert_eq!((info.hash_signature_count, info.pattern_signature_count, info.loaded_file_count), (13, 3, 3));
        assert_eq!(info.database_version, "2026.12.22.1");
        assert_eq!(info.total_signatures(), 16);
    }

    #[test]
    fn patterns_match_at_offsets_and_with_wildcards() {
        let db = database(
            "Fixed:0:2:41424344\nWild:0:*:61??63646566\nOnlyWildcards:0:*:????????\nShort:0:*:4142\nBad:0:*:4142{2}4344\n",
        );
        assert_eq!(db.patterns.len(), 2);
        assert_eq!(db.find_pattern(b"xxABCD", 0), Some("Fixed"));
        assert_eq!(db.find_pattern(b"xABCD", 0), None);
        assert_eq!(db.find_pattern(b"ABCD", 2), Some("Fixed"));
        assert_eq!(db.find_pattern(b"..aXcdef", 0), Some("Wild"));
        assert_eq!(db.find_pattern(b"cdef", 0), None);
        assert_eq!(db.find_pattern(b"xxABCDaXcdef", 0), Some("Fixed"));
    }

    #[test]
    fn sizes_and_duplicate_hashes() {
        let hash = "00112233445566778899aabbccddeeff";
        let mut db = SignatureDatabase::default();
        db.load_lines(format!("{hash}:5:Five\r\n{hash}:*:Any\n# c\nzz:1:Bad\n{hash}:1:\n").as_bytes(), "hdb").unwrap();
        db.finish();
        let bytes = hex::<16>(hash).unwrap();
        assert_eq!(db.find_md5(&bytes, 5), Some("Five"));
        assert_eq!(db.find_md5(&bytes, 6), Some("Any"));
        assert_eq!(db.find_md5(&[0; 16], 6), None);
        assert_eq!(db.info().hash_signature_count, 1);
    }

    /// A container as ClamAV builds it: header, then a tar archive (here in a stored gzip block).
    fn container(gzip: bool) -> Vec<u8> {
        let content = b"00112233445566778899aabbccddeeff:*:From.Container\n";
        let mut tar = vec![0u8; 512];
        tar[..9].copy_from_slice(b"daily.hdb");
        tar[124..135].copy_from_slice(format!("{:011o}", content.len()).as_bytes());
        tar[156] = b'0';
        tar.extend_from_slice(content);
        tar.resize(512 * 4, 0);
        let mut file = b"ClamAV-VDB:22 Dec 2026 09-00 +0000:27000:12:90:x:y:builder:1".to_vec();
        file.resize(512, b' ');
        if gzip {
            file.extend_from_slice(&[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0, 1]);
            file.extend_from_slice(&(tar.len() as u16).to_le_bytes());
            file.extend_from_slice(&(!(tar.len() as u16)).to_le_bytes());
        }
        file.extend_from_slice(&tar);
        file
    }

    #[test]
    fn reads_small_containers() {
        let folder = TempFolder::new("container");
        std::fs::write(folder.path().join("daily.cvd"), container(true)).unwrap();
        std::fs::write(folder.path().join("local.cld"), container(false)).unwrap();
        std::fs::write(folder.path().join("broken.cvd"), b"not a container").unwrap();
        let db = SignatureDatabase::load_from_directory(folder.path());
        let info = db.info();
        assert_eq!(info.database_version, "daily:CVD-27000+local:CVD-27000");
        assert_eq!((info.cvd_signature_count, info.hash_signature_count, info.loaded_file_count), (24, 1, 2));
        assert_eq!(db.find_md5(&hex("00112233445566778899aabbccddeeff").unwrap(), 9), Some("From.Container"));
    }

    #[test]
    fn a_folder_without_signatures_is_version_zero() {
        let folder = TempFolder::new("empty");
        let db = SignatureDatabase::load_from_directory(&folder.path().join("missing"));
        assert_eq!(db.version(), "0.0.0");
        std::fs::write(folder.path().join("a.hdb"), b"").unwrap();
        assert!(SignatureDatabase::load_from_directory(folder.path()).version().starts_with("20"));
    }
}
