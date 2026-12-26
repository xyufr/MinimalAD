//! Goes through the folders of one category and counts or deletes their files.

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use minimalad_core::time::Ticks;
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT};

use crate::file::{FileOutcome, Mode, check_folder, delete, delete_empty_folder, literal};
use crate::model::{CleanupCategory, CleanupResult, CleanupRoot, CleanupStatus};

/// Programs in low integrity use this folder in Temp and cannot create it again with the right permissions.
const KEPT_FOLDER: &str = "Low";
const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

struct Entry {
    path: PathBuf,
    name: OsString,
    is_folder: bool,
    is_link: bool,
    length: u64,
    /// UTC file time of the creation or the last change, whichever is later.
    changed: i64,
}

struct Cancelled;

pub struct CleanupRun<'a> {
    result: CleanupResult,
    delete: bool,
    now: i64,
    progress: &'a mut dyn FnMut(&CleanupResult),
    cancel: &'a AtomicBool,
    last_progress: Instant,
}

impl<'a> CleanupRun<'a> {
    pub fn new(
        category: CleanupCategory,
        delete: bool,
        now: Ticks,
        progress: &'a mut dyn FnMut(&CleanupResult),
        cancel: &'a AtomicBool,
    ) -> Self {
        Self {
            result: CleanupResult::new(category, CleanupStatus::Done),
            delete,
            now: now.0 - Ticks::from_filetime(0).0,
            progress,
            cancel,
            last_progress: Instant::now(),
        }
    }

    pub fn execute(mut self, roots: &[CleanupRoot]) -> CleanupResult {
        for root in roots {
            if self.visit(root).is_err() {
                self.result.status = CleanupStatus::Cancelled;
                break;
            }
        }
        self.result
    }

    fn visit(&mut self, root: &CleanupRoot) -> Result<(), Cancelled> {
        match check_folder(&root.path) {
            FileOutcome::Done => {}
            FileOutcome::Link => {
                self.result.links += 1;
                return Ok(());
            }
            FileOutcome::Missing => return Ok(()),
            FileOutcome::Denied | FileOutcome::InUse | FileOutcome::Recent => {
                self.result.denied += 1;
                return Ok(());
            }
        }

        let cutoff = self.now - (root.minimum_age.as_nanos() / 100) as i64;
        for entry in self.list(&root.path) {
            self.check()?;
            if entry.is_folder {
                if !root.subfolders || entry.name.eq_ignore_ascii_case(KEPT_FOLDER) {
                    continue;
                }
                if entry.is_link {
                    self.result.links += 1;
                    continue;
                }
                self.visit_folder(root, entry, cutoff)?;
            } else if matches(root.pattern, &entry.name.to_string_lossy()) {
                if entry.is_link {
                    self.result.links += 1;
                    continue;
                }
                self.take(&entry, cutoff)?;
            }
        }
        Ok(())
    }

    fn visit_folder(&mut self, root: &CleanupRoot, top: Entry, cutoff: i64) -> Result<(), Cancelled> {
        let mut files = Vec::new();
        let mut folders = Vec::new();
        let mut recent = false;
        let denied_before = self.result.denied;
        let mut pending = vec![top];
        while let Some(folder) = pending.pop() {
            recent |= folder.changed > cutoff;
            for entry in self.list(&folder.path) {
                self.check()?;
                if entry.is_link {
                    self.result.links += 1;
                } else if entry.is_folder {
                    pending.push(entry);
                } else if root.keep_together || matches(root.pattern, &entry.name.to_string_lossy()) {
                    recent |= entry.changed > cutoff;
                    files.push(entry);
                }
            }
            folders.push(folder.path);
        }

        if !root.keep_together {
            return files.iter().try_for_each(|f| self.take(f, cutoff));
        }
        // An empty folder frees nothing, and a program may be waiting to use it.
        if files.is_empty() {
            return Ok(());
        }
        let count = files.len() as u64;
        if recent {
            self.result.recent += count;
            return Ok(());
        }
        if self.result.denied > denied_before {
            // What we cannot see may be recent.
            self.result.denied += count;
            return Ok(());
        }
        if self.delete {
            for file in &files {
                self.check()?;
                match delete(&file.path, cutoff, Mode::Try) {
                    Err(FileOutcome::InUse) => {
                        self.result.in_use += count;
                        return Ok(());
                    }
                    Err(FileOutcome::Recent) => {
                        self.result.recent += count;
                        return Ok(());
                    }
                    _ => {}
                }
            }
        }
        files.iter().try_for_each(|f| self.take(f, cutoff))?;
        if self.delete {
            // Parents were added before their subfolders.
            folders.iter().rev().for_each(|f| delete_empty_folder(f));
        }
        Ok(())
    }

    fn take(&mut self, file: &Entry, cutoff: i64) -> Result<(), Cancelled> {
        self.check()?;
        let outcome = if file.changed > cutoff {
            Err(FileOutcome::Recent)
        } else if self.delete {
            delete(&file.path, cutoff, Mode::Commit)
        } else {
            Ok(file.length)
        };
        match outcome {
            Ok(bytes) => {
                self.result.files += 1;
                self.result.bytes += bytes;
            }
            Err(FileOutcome::Recent) => self.result.recent += 1,
            Err(FileOutcome::InUse) => self.result.in_use += 1,
            Err(FileOutcome::Link) => self.result.links += 1,
            Err(FileOutcome::Denied) => self.result.denied += 1,
            Err(FileOutcome::Missing | FileOutcome::Done) => {}
        }
        Ok(())
    }

    /// The entries of a folder. None after counting it when it cannot be read completely.
    fn list(&mut self, folder: &Path) -> Vec<Entry> {
        let read = || -> io::Result<Vec<Entry>> {
            std::fs::read_dir(OsString::from_wide(&literal(folder)))?
                .map(|entry| {
                    let entry = entry?;
                    // Comes with the listing and describes a link itself.
                    let metadata = entry.metadata()?;
                    let name = entry.file_name();
                    let mut path = folder.as_os_str().to_owned();
                    path.push("\\");
                    path.push(&name);
                    let is = |attribute: u32| metadata.file_attributes() & attribute != 0;
                    let is_folder = is(FILE_ATTRIBUTE_DIRECTORY.0);
                    Ok(Entry {
                        path: path.into(),
                        name,
                        is_folder,
                        is_link: is(FILE_ATTRIBUTE_REPARSE_POINT.0),
                        length: if is_folder { 0 } else { metadata.file_size() },
                        changed: metadata.creation_time().max(metadata.last_write_time()) as i64,
                    })
                })
                .collect()
        };
        read().unwrap_or_else(|error| {
            if error.kind() != io::ErrorKind::NotFound {
                self.result.denied += 1;
            }
            Vec::new()
        })
    }

    fn check(&mut self) -> Result<(), Cancelled> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(Cancelled);
        }
        if self.last_progress.elapsed() >= PROGRESS_INTERVAL {
            self.last_progress = Instant::now();
            (self.progress)(&self.result);
        }
        Ok(())
    }
}

/// Whether a name fits a pattern in which `*` stands for any text. Case does not matter.
fn matches(pattern: &str, name: &str) -> bool {
    let (pattern, name) = (pattern.to_ascii_lowercase(), name.to_ascii_lowercase());
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = name.strip_prefix(first) else { return false };
    let mut parts: Vec<&str> = parts.collect();
    let Some(last) = parts.pop() else { return rest.is_empty() };
    for part in parts {
        let Some(at) = rest.find(part) else { return false };
        rest = &rest[at + part.len()..];
    }
    rest.ends_with(last)
}

#[test]
fn patterns() {
    for (pattern, name, expected) in [
        ("*", "", true),
        ("*", "any.thing", true),
        ("*.dmp", "A.DMP", true),
        ("*.dmp", "a.dmp.txt", false),
        ("*.dmp", ".dmp", true),
        ("thumbcache_*.db", "thumbcache_96.db", true),
        ("thumbcache_*.db", "thumbcache_.db", true),
        ("thumbcache_*.db", "thumbcache_db", false),
        ("thumbcache_*.db", "iconcache_96.db", false),
        ("MEMORY.DMP", "memory.dmp", true),
        ("MEMORY.DMP", "memory.dmp2", false),
    ] {
        assert_eq!(matches(pattern, name), expected, "{pattern} {name}");
    }
}
