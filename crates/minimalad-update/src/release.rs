//! Reads the release list of the GitHub API.

use serde::Deserialize;

use crate::{Result, UpdateError, Version};

const ASSET_NAME: &str = "MinimalAD.exe";
pub(crate) const DOWNLOAD_ROOT: &str = "https://github.com/xyufr/MinimalAD/releases/download/";
// The whole list and not "latest": that can be a release of the older C# edition, which shares this repository.
pub(crate) const RELEASES_URL: &str = "https://api.github.com/repos/xyufr/MinimalAD/releases?per_page=30";
/// Far above the real size. Protects against filling the disk.
pub const MAX_DOWNLOAD_BYTES: u64 = 256 * 1024 * 1024;
const MAX_NOTES_BYTES: usize = 64 * 1024;

/// A published MinimalAD.exe that is newer than the running one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppRelease {
    pub version: Version,
    pub url: String,
    pub size: u64,
    /// Lowercase hex, as published by GitHub.
    pub sha256: String,
    /// The release notes, in Markdown. May be empty. Written by whoever published the release: show it as plain text.
    pub notes: String,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    body: Option<String>,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
    #[serde(default)]
    browser_download_url: Option<String>,
}

fn invalid(text: impl Into<String>) -> UpdateError {
    UpdateError::Invalid(text.into())
}

impl AppRelease {
    /// Reads one release. `None` when it is not newer than `current`.
    pub fn parse(json: &str, current: Version) -> Result<Option<Self>> {
        let release: Release = serde_json::from_str(json).map_err(|_| invalid("Unexpected answer from GitHub."))?;
        let version = Version::parse(&release.tag_name)
            .ok_or_else(|| invalid(format!("Unknown version: {}", release.tag_name)))?;
        if version <= current { Ok(None) } else { Self::from_release(release, version).map(Some) }
    }

    /// Picks the highest version above `current`. Drafts, previews and tags that are no versions are skipped.
    pub fn parse_list(json: &str, current: Version) -> Result<Option<Self>> {
        let releases: Vec<Release> =
            serde_json::from_str(json).map_err(|_| invalid("Unexpected answer from GitHub."))?;
        let newest = releases
            .into_iter()
            .filter(|r| !r.draft && !r.prerelease)
            .filter_map(|r| Version::parse(&r.tag_name).map(|v| (v, r)))
            .filter(|(v, _)| *v > current)
            .max_by_key(|(v, _)| *v);
        newest.map(|(version, release)| Self::from_release(release, version)).transpose()
    }

    fn from_release(release: Release, version: Version) -> Result<Self> {
        let unverifiable = || invalid(format!("Release {} has no verifiable {ASSET_NAME}.", release.tag_name));
        let asset = release.assets.iter().find(|a| a.name == ASSET_NAME).ok_or_else(unverifiable)?;
        let url = asset.browser_download_url.as_deref().ok_or_else(unverifiable)?;
        let digest = asset.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")).ok_or_else(unverifiable)?;
        if !url.starts_with(DOWNLOAD_ROOT) || digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(unverifiable());
        }
        if asset.size == 0 || asset.size > MAX_DOWNLOAD_BYTES {
            return Err(invalid(format!("Release {} has an unexpected size.", release.tag_name)));
        }
        let mut notes = release.body.unwrap_or_default();
        if notes.len() > MAX_NOTES_BYTES {
            let end = (0..=MAX_NOTES_BYTES).rev().find(|i| notes.is_char_boundary(*i)).unwrap_or(0);
            notes.truncate(end);
        }
        Ok(Self { version, url: url.into(), size: asset.size, sha256: digest.to_ascii_lowercase(), notes })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const URL: &str = "https://github.com/xyufr/MinimalAD/releases/download/v1.0.10/MinimalAD.exe";

    fn hash() -> String {
        "a".repeat(64)
    }

    pub fn json(tag: &str, url: &str, digest: &str, name: &str) -> String {
        serde_json::json!({
            "tag_name": tag,
            "body": "Notes",
            "assets": [{ "name": name, "size": 5, "digest": digest, "browser_download_url": url }]
        })
        .to_string()
    }

    fn valid(tag: &str) -> String {
        json(tag, URL, &format!("sha256:{}", hash()), ASSET_NAME)
    }

    #[test]
    fn returns_newer_release() {
        let release = AppRelease::parse(&valid("v1.0.10"), Version::new(1, 0, 9)).unwrap().unwrap();
        let expected = AppRelease {
            version: Version::new(1, 0, 10),
            url: URL.into(),
            size: 5,
            sha256: hash(),
            notes: "Notes".into(),
        };
        assert_eq!(release, expected);
    }

    #[test]
    fn ignores_same_or_older_release() {
        for tag in ["v1.0.2", "v1.0.1", "1.0.2.0"] {
            assert_eq!(AppRelease::parse(&valid(tag), Version::new(1, 0, 2)).unwrap(), None);
        }
    }

    #[test]
    fn rejects_releases_that_cannot_be_verified() {
        let good = format!("sha256:{}", hash());
        let cases = [
            json("v1.0.10", "https://example.com/MinimalAD.exe", &good, ASSET_NAME),
            json("v1.0.10", "http://github.com/xyufr/MinimalAD/releases/download/v1/MinimalAD.exe", &good, ASSET_NAME),
            json("v1.0.10", URL, "", ASSET_NAME),
            json("v1.0.10", URL, "md5:abc", ASSET_NAME),
            json("v1.0.10", URL, &format!("sha256:{}", "z".repeat(64)), ASSET_NAME),
            json("v1.0.10", URL, &good, "Other.exe"),
            valid("latest"),
            "{}".into(),
            "[]".into(),
            "not json".into(),
            valid("v1.0.10").replace(&format!("\"{good}\""), "null"),
            valid("v1.0.10").replace("\"size\":5", "\"size\":0"),
            valid("v1.0.10").replace("\"size\":5", "\"size\":99999999999"),
        ];
        for case in cases {
            let result = AppRelease::parse(&case, Version::new(1, 0, 2));
            assert!(matches!(result, Err(UpdateError::Invalid(_))), "{case}");
        }
    }

    #[test]
    fn never_offers_the_older_edition() {
        // The C# edition continues with 1.0.x in the same repository.
        let list = format!("[{},{}]", valid("v1.0.12"), valid("v1.0.11"));
        assert_eq!(AppRelease::parse_list(&list, Version::new(2, 0, 0)).unwrap(), None);
        let list = format!("[{},{},{}]", valid("v1.0.12"), valid("v2.0.1"), valid("v2.0.0"));
        let found = AppRelease::parse_list(&list, Version::new(2, 0, 0)).unwrap().unwrap();
        assert_eq!(found.version, Version::new(2, 0, 1));
    }

    #[test]
    fn list_skips_drafts_previews_and_other_tags() {
        let with = |tag: &str, key: &str| {
            let mut value: serde_json::Value = serde_json::from_str(&valid(tag)).unwrap();
            value[key] = true.into();
            value.to_string()
        };
        let list = format!("[{},{},{}]", with("v3.0.0", "draft"), with("v4.0.0", "prerelease"), valid("nightly"));
        assert_eq!(AppRelease::parse_list(&list, Version::new(2, 0, 0)).unwrap(), None);
        assert!(AppRelease::parse_list("{}", Version::new(2, 0, 0)).is_err());
        assert_eq!(AppRelease::parse_list("[]", Version::new(2, 0, 0)).unwrap(), None);
    }

    #[test]
    fn long_notes_are_cut_at_a_character() {
        let long = valid("v3.0.0").replace("Notes", &"é".repeat(MAX_NOTES_BYTES));
        let notes = AppRelease::parse(&long, Version::new(2, 0, 0)).unwrap().unwrap().notes;
        assert!(notes.len() <= MAX_NOTES_BYTES && notes.ends_with('é'));
    }
}
