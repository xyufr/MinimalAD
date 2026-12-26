//! Reads folders with the sizes and file numbers that Windows returns along with the names, so that files need not be
//! opened one by one.

use std::ffi::{OsStr, OsString, c_void};
use std::ops::Range;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use minimalad_win32::OwnedHandle;
use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_INVALID_FUNCTION, ERROR_INVALID_LEVEL, ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES,
    ERROR_NOT_SUPPORTED, HANDLE, NTSTATUS, RtlNtStatusToDosError, UNICODE_STRING, WIN32_ERROR,
};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::IO_STATUS_BLOCK;
use windows::core::{Error, PCWSTR, PWSTR};

use crate::store::NameBuffer;
use crate::tree::DiskMarks;

/// Set in the tag of links that stand for another file or folder, unlike cloud or compressed files.
const NAME_SURROGATE: u32 = 0x2000_0000;
/// Smaller files can be stored inside the file table, where they take no space of their own.
const MAX_RESIDENT_SIZE: u64 = 4096;
const BUFFER_SIZE: usize = 64 * 1024;

#[repr(C)]
struct ObjectAttributes {
    length: u32,
    root: HANDLE,
    name: *const UNICODE_STRING,
    attributes: u32,
    security: *const c_void,
    quality: *const c_void,
}

windows::core::link!("ntdll.dll" "system" fn NtOpenFile(file: *mut HANDLE, access: u32, attributes: *const ObjectAttributes, status: *mut IO_STATUS_BLOCK, share: u32, options: u32) -> NTSTATUS);

#[derive(Clone, Debug)]
pub(crate) struct Item {
    /// Place in the buffer of names.
    pub name: Range<u32>,
    pub is_folder: bool,
    /// A symbolic link, junction or mounted folder. What it points to is stored elsewhere.
    pub is_link: bool,
    pub is_read_only: bool,
    pub marks: DiskMarks,
    pub size: u64,
    pub allocated: u64,
    /// The folder does not know the real space. See [`Listing::measure`].
    pub is_estimate: bool,
    /// Counts, unlike further hard links to a file that was found before.
    pub is_counted: bool,
    /// Shared by all hard links to the same file. 0 when unknown.
    pub file_id: u64,
    /// UTC file time of the last change.
    pub modified: i64,
}

/// The entries of one folder. Reused, so that reading does not allocate.
#[derive(Default)]
pub(crate) struct Listing {
    pub items: Vec<Item>,
    pub names: NameBuffer,
}

impl Listing {
    pub fn clear(&mut self) {
        self.items.clear();
        self.names.clear();
    }

    /// Asks for the real space of compressed, sparse and cloud files. Each has to be opened, which takes longer than
    /// everything else, so links to files that are counted already are left out.
    pub fn measure(&mut self, folder: &Folder) {
        let mut name = Vec::new();
        for item in self.items.iter_mut().filter(|item| item.is_estimate && item.is_counted) {
            name.clear();
            name.extend(self.names.get(item.name.clone()).as_os_str().encode_wide());
            item.allocated = folder.allocated(&mut name).unwrap_or(item.allocated);
        }
    }

    pub fn name(&self, item: &Item) -> &OsStr {
        self.names.get(item.name.clone()).as_os_str()
    }
}

/// The form of a full path that has no length limit.
pub(crate) fn long_path(path: &Path) -> Vec<u16> {
    let units: Vec<u16> = path.as_os_str().encode_wide().collect();
    let starts = |prefix: &str| units.iter().copied().take(prefix.len()).eq(prefix.encode_utf16());
    let (prefix, skip) = if starts(r"\\?\") {
        ("", 0)
    } else if starts(r"\\") {
        (r"\\?\UNC\", 2)
    } else {
        (r"\\?\", 0)
    };
    prefix.encode_utf16().chain(units[skip..].iter().copied()).chain([0]).collect()
}

/// The Win32 code of an error, or of the failure it stands for.
pub(crate) fn win32_code(error: &Error) -> WIN32_ERROR {
    WIN32_ERROR::from_error(error).unwrap_or(WIN32_ERROR(error.code().0 as u32))
}

/// An open folder.
pub(crate) struct Folder(OwnedHandle);

impl Folder {
    pub fn open(path: &Path, follow_link: bool) -> Result<Self, WIN32_ERROR> {
        let path = long_path(path);
        let link = if follow_link { FILE_FLAGS_AND_ATTRIBUTES(0) } else { FILE_FLAG_OPEN_REPARSE_POINT };
        // SAFETY: the path is null-terminated and the handle is owned right away.
        unsafe {
            let handle = CreateFileW(
                PCWSTR(path.as_ptr()),
                FILE_LIST_DIRECTORY.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | link,
                None,
            );
            OwnedHandle::new(handle.map_err(|e| win32_code(&e))?).map(Self).ok_or(ERROR_FILE_NOT_FOUND)
        }
    }

    /// Opens something in this folder by its name alone. Much faster than a full path, of which Windows would have to
    /// look up every part again, and not limited in length.
    fn open_inside(&self, name: &mut [u16], access: u32, options: u32) -> Result<OwnedHandle, WIN32_ERROR> {
        const SYNCHRONIZE: u32 = 0x0010_0000;
        const IGNORE_CASE: u32 = 0x40;
        const SYNCHRONOUS: u32 = 0x20;
        const BACKUP_INTENT: u32 = 0x4000;
        let bytes = u16::try_from(size_of_val(name)).map_err(|_| ERROR_INVALID_PARAMETER)?;
        let name = UNICODE_STRING { Length: bytes, MaximumLength: bytes, Buffer: PWSTR(name.as_mut_ptr()) };
        let attributes = ObjectAttributes {
            length: size_of::<ObjectAttributes>() as u32,
            root: self.0.raw(),
            name: &name,
            attributes: IGNORE_CASE,
            security: std::ptr::null(),
            quality: std::ptr::null(),
        };
        let (mut handle, mut status) = (HANDLE::default(), IO_STATUS_BLOCK::default());
        // SAFETY: all structures live until the call returns, and the new handle is owned right away.
        unsafe {
            let result = NtOpenFile(
                &mut handle,
                access | SYNCHRONIZE | FILE_READ_ATTRIBUTES.0,
                &attributes,
                &mut status,
                (FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0,
                options | SYNCHRONOUS | BACKUP_INTENT,
            );
            if result.0 < 0 {
                return Err(WIN32_ERROR(RtlNtStatusToDosError(result)));
            }
            OwnedHandle::new(handle).ok_or(ERROR_FILE_NOT_FOUND)
        }
    }

    /// Opens a subfolder itself, even if it has become a link in the meantime.
    pub fn open_folder(&self, name: &mut [u16]) -> Result<Self, WIN32_ERROR> {
        const DIRECTORY: u32 = 1;
        const OPEN_LINK_ITSELF: u32 = 0x0020_0000;
        self.open_inside(name, FILE_LIST_DIRECTORY.0, DIRECTORY | OPEN_LINK_ITSELF).map(Self)
    }

    /// The real space of a compressed, sparse or cloud file: what `GetCompressedFileSizeW` returns, without a path.
    fn allocated(&self, name: &mut [u16]) -> Option<u64> {
        let file = self.open_inside(name, 0, 0).ok()?;
        let mut info = FILE_COMPRESSION_INFO::default();
        // SAFETY: the buffer is exactly the structure this information class returns.
        unsafe {
            GetFileInformationByHandleEx(
                file.raw(),
                FileCompressionInfo,
                (&raw mut info).cast(),
                size_of::<FILE_COMPRESSION_INFO>() as u32,
            )
        }
        .ok()?;
        u64::try_from(info.CompressedFileSize).ok()
    }
}

/// The buffer for one thread. Aligned for the structures that Windows writes into it.
pub(crate) struct Reader(Vec<u64>);

impl Reader {
    pub fn new() -> Self {
        Self(vec![0; BUFFER_SIZE / 8])
    }

    /// Adds the content of a folder to the listing. After an error, the listing has what came before it.
    pub fn read(&mut self, folder: &Folder, listing: &mut Listing, stop: impl Fn() -> bool) -> Result<(), WIN32_ERROR> {
        let mut class = FileIdBothDirectoryInfo;
        let mut first = true;
        while !stop() {
            // SAFETY: the buffer is as large as stated and aligned to 8 bytes.
            let read = unsafe {
                GetFileInformationByHandleEx(folder.0.raw(), class, self.0.as_mut_ptr().cast(), BUFFER_SIZE as u32)
            };
            if let Err(error) = read {
                let error = win32_code(&error);
                // Some file systems have no file numbers.
                if first
                    && class == FileIdBothDirectoryInfo
                    && matches!(
                        error,
                        ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED | ERROR_INVALID_PARAMETER | ERROR_INVALID_LEVEL
                    )
                {
                    class = FileFullDirectoryInfo;
                    continue;
                }
                let end = error == ERROR_NO_MORE_FILES || first && error == ERROR_FILE_NOT_FOUND;
                return if end { Ok(()) } else { Err(error) };
            }
            first = false;
            // SAFETY: any bit pattern is a valid byte, and the length is that of the vector.
            let bytes = unsafe { std::slice::from_raw_parts(self.0.as_ptr().cast::<u8>(), BUFFER_SIZE) };
            read_entries(bytes, class == FileIdBothDirectoryInfo, listing);
        }
        Ok(())
    }
}

fn u32_at(entry: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(entry[at..at + 4].try_into().unwrap_or_default())
}

fn u64_at(entry: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(entry[at..at + 8].try_into().unwrap_or_default())
}

fn read_entries(mut entry: &[u8], has_id: bool, listing: &mut Listing) {
    // FILE_ID_BOTH_DIR_INFO and FILE_FULL_DIR_INFO begin with the same fields.
    let name_at = if has_id { 104 } else { 68 };
    loop {
        let name = &entry[name_at..name_at + u32_at(entry, 60) as usize];
        if name != b".\0" && name != b".\0.\0" {
            let attributes = FILE_FLAGS_AND_ATTRIBUTES(u32_at(entry, 56));
            let is_folder = attributes.contains(FILE_ATTRIBUTE_DIRECTORY);
            let is_link = attributes.contains(FILE_ATTRIBUTE_REPARSE_POINT) && u32_at(entry, 64) & NAME_SURROGATE != 0;
            let (mut size, mut allocated, mut is_estimate) = (0, 0, false);
            if !is_folder && !is_link {
                size = u64_at(entry, 40);
                allocated = u64_at(entry, 48);
                // The folder does not know the real size of compressed, sparse and cloud files.
                is_estimate = attributes.0 & (FILE_ATTRIBUTE_COMPRESSED | FILE_ATTRIBUTE_SPARSE_FILE).0 != 0
                    || allocated == 0 && size > MAX_RESIDENT_SIZE;
            }
            let mut marks = DiskMarks::default();
            marks.set(DiskMarks::COMPRESSED, attributes.contains(FILE_ATTRIBUTE_COMPRESSED));
            marks.set(DiskMarks::SPARSE, attributes.contains(FILE_ATTRIBUTE_SPARSE_FILE));
            let away = FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
            marks.set(DiskMarks::CLOUD, attributes.0 & away.0 != 0);
            listing.items.push(Item {
                name: listing.names.push(name),
                is_folder,
                is_link,
                is_read_only: attributes.contains(FILE_ATTRIBUTE_READONLY),
                marks,
                size,
                allocated,
                is_estimate,
                is_counted: true,
                file_id: if has_id { u64_at(entry, 96) } else { 0 },
                modified: u64_at(entry, 24) as i64,
            });
        }
        match u32_at(entry, 0) as usize {
            0 => return,
            next => entry = &entry[next..],
        }
    }
}

/// The path without short names, links or substituted drives, or the same path when there is no better one.
pub fn resolve(path: &Path) -> PathBuf {
    let long = long_path(path);
    // SAFETY: the path is null-terminated and the handle is owned right away.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(long.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
        .ok()
        .and_then(|h| OwnedHandle::new(h))
    };
    let Some(handle) = handle else { return path.to_owned() };
    let mut buffer = vec![0u16; 32_768];
    // SAFETY: the slice carries its own length.
    let length = unsafe { GetFinalPathNameByHandleW(handle.raw(), &mut buffer, FILE_NAME_NORMALIZED) } as usize;
    let result = &buffer[..if length < buffer.len() { length } else { 0 }];
    // Network paths stay as the user knows them.
    if result.len() >= 7 && result.iter().copied().take(4).eq(r"\\?\".encode_utf16()) && result[5] == u16::from(b':') {
        PathBuf::from(OsString::from_wide(&result[4..]))
    } else {
        path.to_owned()
    }
}

/// A full path without a separator at the end, except for drives.
pub fn normalize(path: &Path) -> std::io::Result<PathBuf> {
    let full = std::path::absolute(path)?;
    let mut units: Vec<u16> = full.as_os_str().encode_wide().collect();
    let is_separator = |c: Option<&u16>| c.is_some_and(|c| *c == u16::from(b'\\') || *c == u16::from(b'/'));
    let drive = |u: &[u16]| u.len() >= 3 && u[u.len() - 2] == u16::from(b':') && (u.len() == 3 || u.len() == 7);
    if units.len() > 1 && is_separator(units.last()) && !drive(&units) {
        units.pop();
    }
    Ok(PathBuf::from(OsString::from_wide(&units)))
}
