use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CleanupCategory {
    UserTemp,
    Thumbnails,
    WindowsTemp,
    UserCrashReports,
    SystemCrashReports,
    UpdateDownloads,
    RecycleBin,
}

impl CleanupCategory {
    pub const ALL: [CleanupCategory; 7] = [
        CleanupCategory::UserTemp,
        CleanupCategory::Thumbnails,
        CleanupCategory::WindowsTemp,
        CleanupCategory::UserCrashReports,
        CleanupCategory::SystemCrashReports,
        CleanupCategory::UpdateDownloads,
        CleanupCategory::RecycleBin,
    ];

    /// The name in arguments and at the end of translation keys.
    pub fn id(self) -> &'static str {
        match self {
            CleanupCategory::UserTemp => "UserTemp",
            CleanupCategory::Thumbnails => "Thumbnails",
            CleanupCategory::WindowsTemp => "WindowsTemp",
            CleanupCategory::UserCrashReports => "UserCrashReports",
            CleanupCategory::SystemCrashReports => "SystemCrashReports",
            CleanupCategory::UpdateDownloads => "UpdateDownloads",
            CleanupCategory::RecycleBin => "RecycleBin",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.id() == id)
    }

    /// Categories of the whole PC. The others belong to the current user and must not be cleaned from an elevated
    /// process, which may run as someone else.
    pub fn needs_admin(self) -> bool {
        matches!(
            self,
            CleanupCategory::WindowsTemp | CleanupCategory::SystemCrashReports | CleanupCategory::UpdateDownloads
        )
    }

    /// Only what programs and Windows create again by themselves.
    pub fn selected_by_default(self) -> bool {
        matches!(self, CleanupCategory::UserTemp | CleanupCategory::Thumbnails | CleanupCategory::WindowsTemp)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CleanupStatus {
    #[default]
    Done,
    /// Windows only shows the content to administrators, so the numbers are not known yet.
    NeedsAdmin,
    /// An installed update waits for a restart and may still need its files.
    WaitingForRestart,
    Cancelled,
    /// The user did not give administrator approval.
    Declined,
    Failed,
}

/// The outcome of scanning or cleaning one category. All counts after `bytes` are files that are kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanupResult {
    pub category: CleanupCategory,
    pub status: CleanupStatus,
    /// Files that can be deleted, or after cleaning, files that were deleted.
    pub files: u64,
    /// Size of `files`.
    pub bytes: u64,
    /// Changed too recently, or in the same temporary folder as such a file.
    pub recent: u64,
    /// Open in a program, or in the same temporary folder as such a file. Only known after cleaning.
    pub in_use: u64,
    /// Files and folders Windows did not let us read or delete.
    pub denied: u64,
    /// Links to other places, which are never followed.
    pub links: u64,
}

impl CleanupResult {
    pub fn new(category: CleanupCategory, status: CleanupStatus) -> Self {
        Self { category, status, files: 0, bytes: 0, recent: 0, in_use: 0, denied: 0, links: 0 }
    }

    pub fn kept(&self) -> u64 {
        self.recent + self.in_use + self.denied + self.links
    }
}

/// A folder whose content may be deleted. The folder itself always stays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CleanupRoot {
    /// Full path without links; if it leads anywhere else, nothing is touched.
    pub path: PathBuf,
    pub minimum_age: Duration,
    /// Files directly in the folder that count.
    pub pattern: &'static str,
    /// Whether everything below the folder's subfolders counts too.
    pub subfolders: bool,
    /// Treats each direct subfolder as one item: it is kept entirely when anything in it is recent or in use, because a
    /// program may still need the rest. Emptied subfolders are removed.
    pub keep_together: bool,
}

impl CleanupRoot {
    pub fn new(path: PathBuf, minimum_age: Duration) -> Self {
        Self { path, minimum_age, pattern: "*", subfolders: true, keep_together: true }
    }
}
