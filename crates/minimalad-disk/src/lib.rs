//! Disk usage scanner, node arena, treemap layout and deletion rules.
//!
//! # Counting
//!
//! - The size of a file is its logical length; `allocated` is the space it takes on the drive. Folders list both, so a
//!   file is opened only when the folder cannot know the space: compressed and sparse files, and larger files that
//!   seem to take none, which are usually in the cloud or compressed by Windows. Opening is without data access, so
//!   nothing is downloaded.
//! - A file with several hard links counts once, at the name that was found first. The others are listed with 0 bytes.
//! - Symbolic links, junctions and mounted folders are listed with 0 bytes and never followed, except for the folder
//!   that was chosen itself. OneDrive files and folders are no links and are read like all others.
//! - A folder that cannot be read counts as a folder and becomes an issue.
//!
//! # Why not read the NTFS file table directly
//!
//! With administrator rights, a whole NTFS drive can be read faster through `FSCTL_ENUM_USN_DATA` or the raw `$MFT`.
//! It is not used, because it cannot give the same result:
//!
//! - It sees every folder, also those the user has no right to read. The totals would be different from a normal
//!   scan, and the list of unreadable folders would always be empty.
//! - The table has the exact numbers of a file, while folders have a copy that Windows only brings up to date for the
//!   name that a file was opened with. Hard-linked and open files would be counted differently.
//! - The journal records have no sizes, so the raw table would have to be parsed, with attribute lists, compression and
//!   the formats of Windows features that are not documented. It exists on NTFS only, not on ReFS, exFAT or the network.
//! - It always reads the whole drive, also to measure one folder, and would need the program to run elevated.

mod deletion;
mod directory;
mod scanner;
mod store;
mod tree;
mod treemap;
mod volume;

pub use deletion::{DiskDeleteResult, DiskDeleteStatus, delete, is_protected, recycle};
pub use directory::{normalize, resolve};
pub use scanner::{ScanControl, ScanError, ScanProgress, scan, scan_with};
pub use tree::{
    ChildPage, DiskFileType, DiskMarks, DiskNode, DiskScanIssue, DiskScanTree, DiskSort, Measure, NodeId, ROOT,
    SearchMask, TreeFull, extension_color, extension_from,
};
pub use treemap::{Rect, TreemapOptions, TreemapRect, layout};
pub use volume::{DiskVolume, DriveKind, drive_kind, worker_count};

#[cfg(test)]
mod tests;
