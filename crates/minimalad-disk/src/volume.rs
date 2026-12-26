//! Local drives, and how many threads are good for them.

use std::path::{Path, PathBuf};

use minimalad_win32::{OwnedHandle, from_wide, wide};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetThreadErrorMode, THREAD_ERROR_MODE};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::*;
use windows::Win32::System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOTE, DRIVE_REMOVABLE};
use windows::core::PCWSTR;

/// A local drive with its capacity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskVolume {
    /// Such as `C:\`.
    pub path: PathBuf,
    pub label: String,
    pub total: u64,
    pub free: u64,
    pub is_removable: bool,
}

/// Keeps Windows from asking for a disk when a card reader is empty.
struct QuietErrors(THREAD_ERROR_MODE);

impl QuietErrors {
    fn new() -> Self {
        let mut old = THREAD_ERROR_MODE::default();
        // SAFETY: changes only the calling thread, and is undone on drop.
        let _ = unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, Some(&mut old)) };
        Self(old)
    }
}

impl Drop for QuietErrors {
    fn drop(&mut self) {
        // SAFETY: as above.
        let _ = unsafe { SetThreadErrorMode(self.0, None) };
    }
}

impl DiskVolume {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.free)
    }

    pub fn used_percent(&self) -> f64 {
        if self.total > 0 { 100.0 * self.used() as f64 / self.total as f64 } else { 0.0 }
    }

    /// All local drives that are ready. This can take a moment when a drive has to wake up.
    pub fn read_all() -> Vec<DiskVolume> {
        let _quiet = QuietErrors::new();
        // SAFETY: takes no arguments.
        let drives = unsafe { GetLogicalDrives() };
        (0..26u8)
            .filter(|i| drives & 1 << i != 0)
            .filter_map(|i| Self::read(&format!("{}:\\", char::from(b'A' + i))))
            .collect()
    }

    fn read(root: &str) -> Option<DiskVolume> {
        let wide_root = wide(root);
        let root_ptr = PCWSTR(wide_root.as_ptr());
        let (mut total, mut free, mut label) = (0, 0, [0u16; 261]);
        // SAFETY: the root is null-terminated, and the outputs live until each call returns.
        unsafe {
            let kind = GetDriveTypeW(root_ptr);
            if kind != DRIVE_FIXED && kind != DRIVE_REMOVABLE {
                return None;
            }
            // Fails for drives without a disk, or locked ones.
            GetVolumeInformationW(root_ptr, Some(&mut label), None, None, None, None).ok()?;
            GetDiskFreeSpaceExW(root_ptr, None, Some(&mut total), Some(&mut free)).ok()?;
            (total > 0).then(|| DiskVolume {
                path: root.into(),
                label: from_wide(&label),
                total,
                free,
                is_removable: kind == DRIVE_REMOVABLE,
            })
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveKind {
    /// Reads anywhere at the same speed.
    Solid,
    /// Has to move a head, so many threads get in each other's way.
    Rotating,
    Network,
    /// Windows does not say, as for some USB and virtual drives.
    Unknown,
}

/// What a full path is stored on.
pub fn drive_kind(path: &Path) -> DriveKind {
    use std::path::{Component, Prefix};
    let letter = match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => char::from(letter),
            Prefix::UNC(..) | Prefix::VerbatimUNC(..) => return DriveKind::Network,
            _ => return DriveKind::Unknown,
        },
        _ => return DriveKind::Unknown,
    };
    let root = wide(format!("{letter}:\\"));
    // SAFETY: the root is null-terminated.
    if unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) } == DRIVE_REMOTE {
        return DriveKind::Network;
    }
    match has_seek_penalty(letter) {
        Some(true) => DriveKind::Rotating,
        Some(false) => DriveKind::Solid,
        None => DriveKind::Unknown,
    }
}

fn has_seek_penalty(letter: char) -> Option<bool> {
    let device = wide(format!(r"\\.\{letter}:"));
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let mut answer = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
    let mut returned = 0;
    // SAFETY: both structures are passed with their real sizes. No access rights are needed to ask this.
    unsafe {
        let handle = CreateFileW(
            PCWSTR(device.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        );
        let handle = OwnedHandle::new(handle.ok()?)?;
        DeviceIoControl(
            handle.raw(),
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&raw const query).cast()),
            size_of_val(&query) as u32,
            Some((&raw mut answer).cast()),
            size_of_val(&answer) as u32,
            Some(&mut returned),
            None,
        )
        .ok()?;
    }
    (returned as usize >= size_of_val(&answer)).then_some(answer.IncursSeekPenalty != 0)
}

/// How many folders to read at the same time.
pub fn worker_count(kind: DriveKind) -> usize {
    let processors = std::thread::available_parallelism().map_or(4, usize::from);
    match kind {
        // Two keep the drive busy while the other handles what it has read.
        DriveKind::Rotating => 2,
        // Most of the time is spent waiting for the answer of the other computer.
        DriveKind::Network => 8,
        // More than there are processors, because each also waits for the drive and for the other threads.
        DriveKind::Solid | DriveKind::Unknown => (2 * processors).clamp(2, 8),
    }
}
