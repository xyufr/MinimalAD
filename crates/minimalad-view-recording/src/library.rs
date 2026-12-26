//! The videos this program saved in a folder.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// More would make the list slow to read, and older videos are found in Explorer.
const MOST: usize = 50;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Video {
    pub path: PathBuf,
    pub name: String,
    pub modified: SystemTime,
    pub size: u64,
}

fn is_recording(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with("minimalad_") && name.ends_with(".mp4")
}

/// Newest first. Reads the disk, so call it on another thread.
pub fn list(folder: &Path) -> std::io::Result<Vec<Video>> {
    let mut found: Vec<Video> = std::fs::read_dir(folder)?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !is_recording(&name) {
                return None;
            }
            // On Windows these values come with the listing.
            let data = entry.metadata().ok()?;
            data.is_file().then_some(())?;
            Some(Video { path: entry.path(), name, modified: data.modified().ok()?, size: data.len() })
        })
        .collect();
    found.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| b.name.cmp(&a.name)));
    found.truncate(MOST);
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn lists_only_own_videos_newest_first() {
        let folder = std::env::temp_dir().join(format!("minimalad-rec-list-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("MinimalAD_folder.mp4")).unwrap();
        let begun = SystemTime::now() - Duration::from_secs(1000);
        for (index, name) in ["MinimalAD_1.mp4", "minimalad_2.MP4", "holiday.mp4", "MinimalAD_3.png"].iter().enumerate()
        {
            let file = std::fs::File::create(folder.join(name)).unwrap();
            file.set_len(index as u64 * 10).unwrap();
            file.set_modified(begun + Duration::from_secs(index as u64)).unwrap();
        }
        let names: Vec<_> = list(&folder).unwrap().into_iter().map(|v| (v.name, v.size)).collect();
        assert_eq!(names, [("minimalad_2.MP4".into(), 10), ("MinimalAD_1.mp4".into(), 0)]);
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(list(&folder).is_err());
    }
}
