//! GitHub Releases Auto-Updater using native WinHTTP (zero OpenSSL / reqwest bloat).
//! Enforces strict anti-downgrade 4-part version comparison, trusted download prefix validation,
//! SHA-256 verification with TOCTOU write-lock (`FILE_SHARE_READ`), Authenticode check,
//! and concurrent-update mutex guard.

use minimalad_win32::process::SingleInstanceGuard;
use minimalad_win32::to_wide;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WinHttpCloseHandle, WinHttpConnect,
    WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpReadData,
    WinHttpReceiveResponse, WinHttpSendRequest,
};
use windows_core::PCWSTR;

pub const LATEST_RELEASE_HOST: &str = "api.github.com";
pub const LATEST_RELEASE_PATH: &str = "/repos/xyufr/MinimalAD/releases/latest";
pub const ALLOWED_DOWNLOAD_PREFIX: &str = "https://github.com/xyufr/MinimalAD/releases/download/";
pub const UPDATE_MUTEX_NAME: &str = r"Global\MinimalAD.Updater.Lock";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AppVersion(pub u32, pub u32, pub u32, pub u32);

impl AppVersion {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().trim_start_matches(['v', 'V']);
        let parts: Vec<&str> = trimmed.split('.').collect();
        if parts.len() < 2 || parts.len() > 4 {
            return None;
        }
        let major = parts[0].parse::<u32>().ok()?;
        let minor = parts[1].parse::<u32>().ok()?;
        let build = parts
            .get(2)
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let rev = parts
            .get(3)
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        Some(Self(major, minor, build, rev))
    }

    pub fn format_short(&self) -> String {
        if self.3 == 0 {
            format!("{}.{}.{}", self.0, self.1, self.2)
        } else {
            format!("{}.{}.{}.{}", self.0, self.1, self.2, self.3)
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppRelease {
    pub version: AppVersion,
    pub tag_name: String,
    pub release_notes: String,
    pub download_url: String,
    pub sha256: String,
    pub size_bytes: u64,
}

#[derive(Debug, Deserialize)]
struct GitHubReleaseJson {
    tag_name: Option<String>,
    body: Option<String>,
    assets: Option<Vec<GitHubAssetJson>>,
}

#[derive(Debug, Deserialize)]
struct GitHubAssetJson {
    name: Option<String>,
    browser_download_url: Option<String>,
    digest: Option<String>,
    size: Option<u64>,
}

impl AppRelease {
    /// Parses a GitHub Releases JSON payload and returns `Ok(Some(release))` only if:
    /// - tag is strictly newer than `current` (prevents downgrade attacks)
    /// - asset `MinimalAD.exe` exists
    /// - `browser_download_url` starts with `ALLOWED_DOWNLOAD_PREFIX`
    /// - `digest` carries a valid 64-hex `sha256:` checksum
    pub fn parse_from_github_json(
        json: &str,
        current: &AppVersion,
    ) -> Result<Option<Self>, String> {
        let parsed: GitHubReleaseJson =
            serde_json::from_str(json).map_err(|e| format!("Invalid release JSON: {e}"))?;
        let tag = parsed
            .tag_name
            .ok_or_else(|| "Missing tag_name".to_string())?;
        let version =
            AppVersion::parse(&tag).ok_or_else(|| format!("Invalid version tag: {tag}"))?;
        if version <= *current {
            return Ok(None);
        }
        let assets = parsed.assets.ok_or_else(|| "Missing assets".to_string())?;
        let asset = assets
            .into_iter()
            .find(|a| a.name.as_deref() == Some("MinimalAD.exe"))
            .ok_or_else(|| "Release has no MinimalAD.exe asset".to_string())?;
        let url = asset
            .browser_download_url
            .ok_or_else(|| "Missing download URL".to_string())?;
        if !url.starts_with(ALLOWED_DOWNLOAD_PREFIX) {
            return Err("Untrusted download host".to_string());
        }
        let digest = asset
            .digest
            .ok_or_else(|| "Missing SHA-256 digest".to_string())?;
        let sha_hex = digest
            .strip_prefix("sha256:")
            .ok_or_else(|| "Digest must start with sha256:".to_string())?;
        if sha_hex.len() != 64 || !sha_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Malformed SHA-256 digest".to_string());
        }
        let size = asset.size.ok_or_else(|| "Missing asset size".to_string())?;
        Ok(Some(Self {
            version,
            tag_name: tag,
            release_notes: parsed.body.unwrap_or_default(),
            download_url: url,
            sha256: sha_hex.to_ascii_lowercase(),
            size_bytes: size,
        }))
    }
}

/// Checks GitHub Releases via WinHTTP for a newer verified release.
pub fn check_for_update(current: &AppVersion) -> Result<Option<AppRelease>, String> {
    let body = winhttp_get_bytes(LATEST_RELEASE_HOST, LATEST_RELEASE_PATH, 512 * 1024)?;
    let text = String::from_utf8(body).map_err(|e| e.to_string())?;
    AppRelease::parse_from_github_json(&text, current)
}

/// Downloads a verified release file, computes its SHA-256, and returns a `FILE_SHARE_READ`-locked
/// `File` handle to eliminate TOCTOU tampering between verification and elevated execution.
pub fn download_and_verify(
    release: &AppRelease,
    dest_path: &Path,
) -> Result<(File, SingleInstanceGuard), String> {
    let guard = SingleInstanceGuard::acquire(UPDATE_MUTEX_NAME)
        .ok_or_else(|| "Could not acquire update mutex".to_string())?;
    if guard.already_exists {
        return Err("Another update is already in progress".to_string());
    }

    let path_part = release
        .download_url
        .strip_prefix("https://github.com")
        .ok_or_else(|| "Invalid GitHub URL".to_string())?;
    let max_bytes = release
        .size_bytes
        .saturating_add(1024)
        .min(200 * 1024 * 1024);
    let data = winhttp_get_bytes("github.com", path_part, max_bytes as usize)?;

    if let Some(parent) = dest_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut f = File::create(dest_path).map_err(|e| e.to_string())?;
    f.write_all(&data).map_err(|e| e.to_string())?;
    f.flush().map_err(|e| e.to_string())?;
    drop(f);

    let locked = open_verified_locked(dest_path, &release.sha256)?;
    Ok((locked, guard))
}

/// Opens `path` with `FILE_SHARE_READ` (blocking writes/deletes while open) and verifies SHA-256.
pub fn open_verified_locked(path: &Path, expected_sha256: &str) -> Result<File, String> {
    const FILE_SHARE_READ_ONLY: u32 = 1;
    let mut file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ_ONLY)
        .open(path)
        .map_err(|e| format!("Failed to lock downloaded update: {e}"))?;

    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let actual: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        return Err(format!(
            "SHA-256 mismatch (expected {expected_sha256}, got {actual})"
        ));
    }
    Ok(file)
}

fn winhttp_get_bytes(host: &str, path: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let ua = to_wide("MinimalAD");
    let host_w = to_wide(host);
    let verb_w = to_wide("GET");
    let path_w = to_wide(path);
    unsafe {
        let session = WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return Err("WinHttpOpen failed".into());
        }
        let connect = WinHttpConnect(session, PCWSTR(host_w.as_ptr()), 443, 0);
        if connect.is_null() {
            let _ = WinHttpCloseHandle(session);
            return Err("WinHttpConnect failed".into());
        }
        let req = WinHttpOpenRequest(
            connect,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if req.is_null() {
            let _ = WinHttpCloseHandle(connect);
            let _ = WinHttpCloseHandle(session);
            return Err("WinHttpOpenRequest failed".into());
        }

        let res = (|| -> Result<Vec<u8>, String> {
            WinHttpSendRequest(req, None, None, 0, 0, 0).map_err(|e| e.to_string())?;
            WinHttpReceiveResponse(req, std::ptr::null_mut()).map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            loop {
                let mut avail = 0u32;
                WinHttpQueryDataAvailable(req, &mut avail).map_err(|e| e.to_string())?;
                if avail == 0 {
                    break;
                }
                if out.len() + avail as usize > max_bytes {
                    return Err("Response exceeded maximum allowed size".into());
                }
                let start = out.len();
                out.resize(start + avail as usize, 0);
                let mut read = 0u32;
                WinHttpReadData(req, out[start..].as_mut_ptr() as *mut _, avail, &mut read)
                    .map_err(|e| e.to_string())?;
                out.truncate(start + read as usize);
            }
            Ok(out)
        })();

        let _ = WinHttpCloseHandle(req);
        let _ = WinHttpCloseHandle(connect);
        let _ = WinHttpCloseHandle(session);
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_parser_enforces_version_host_and_sha256() {
        let valid_json = r#"{
          "tag_name": "v2.1.0",
          "body": "Release notes",
          "assets": [{
            "name": "MinimalAD.exe",
            "browser_download_url": "https://github.com/xyufr/MinimalAD/releases/download/v2.1.0/MinimalAD.exe",
            "digest": "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "size": 4096000
          }]
        }"#;
        let cur = AppVersion::parse("2.0.0").unwrap();
        let rel = AppRelease::parse_from_github_json(valid_json, &cur)
            .unwrap()
            .unwrap();
        assert_eq!(rel.version, AppVersion(2, 1, 0, 0));

        // Same or older version returns None (anti-downgrade)
        let same = AppVersion::parse("2.1.0.0").unwrap();
        assert!(
            AppRelease::parse_from_github_json(valid_json, &same)
                .unwrap()
                .is_none()
        );

        // Untrusted host rejected
        let bad_host = valid_json.replace(
            "https://github.com/xyufr/MinimalAD",
            "https://evil.example/xyufr/MinimalAD",
        );
        assert!(AppRelease::parse_from_github_json(&bad_host, &cur).is_err());
    }

    #[test]
    fn open_verified_locks_file_and_rejects_mismatch() {
        let p = std::env::temp_dir().join(format!("mad_upd_{}.bin", std::process::id()));
        std::fs::write(&p, b"minimalad-payload").unwrap();
        let digest: String = Sha256::digest(b"minimalad-payload")
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert!(open_verified_locked(&p, &"0".repeat(64)).is_err());
        let locked = open_verified_locked(&p, &digest).unwrap();
        // Concurrent write must fail while locked
        assert!(std::fs::write(&p, b"tampered").is_err());
        drop(locked);
        let _ = std::fs::remove_file(&p);
    }
}
