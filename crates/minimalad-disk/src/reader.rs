use minimalad_win32::to_wide;
use std::ffi::c_void;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_NO_MORE_FILES, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_ATTRIBUTE_SPARSE_FILE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_LIST_DIRECTORY, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FileFullDirectoryInfo, FileIdBothDirectoryInfo, GetCompressedFileSizeW,
    GetFileInformationByHandleEx, OPEN_EXISTING,
};
use windows_core::PCWSTR;

const IO_REPARSE_TAG_NAME_SURROGATE: u32 = 0x2000_0000;
const MAX_RESIDENT_SIZE: u64 = 4096;

#[derive(Debug, Clone)]
pub struct DirEntryInfo {
    pub name: String,
    pub size: u64,
    pub allocated: u64,
    pub modified_filetime: i64,
    pub file_id: i64,
    pub is_folder: bool,
    pub is_link: bool,
}

/// Reusable per-thread 64 KB buffer reader using Win32 `FileIdBothDirectoryInfo`
/// (with automatic `FileFullDirectoryInfo` fallback) + `GetCompressedFileSizeW`.
pub struct DirectoryReader {
    buf: Vec<u8>,
}

impl DirectoryReader {
    pub fn new() -> Self {
        Self {
            buf: vec![0u8; 64 * 1024],
        }
    }

    pub fn read_directory(
        &mut self,
        dir_path: &str,
        follow_link: bool,
        out: &mut Vec<DirEntryInfo>,
    ) -> Result<(), u32> {
        out.clear();
        let long_path = to_long_path(dir_path);
        let wide = to_wide(&long_path);
        let mut flags = FILE_FLAG_BACKUP_SEMANTICS;
        if !follow_link {
            flags |= FILE_FLAG_OPEN_REPARSE_POINT;
        }

        // SAFETY: Valid NUL-terminated path and checked INVALID_HANDLE_VALUE.
        let handle = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                FILE_LIST_DIRECTORY.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                flags,
                None,
            )
        }
        .map_err(|e| e.code().0 as u32)?;

        if handle == INVALID_HANDLE_VALUE {
            return Err(unsafe { GetLastError().0 });
        }

        let res = self.enumerate_handle(handle, &long_path, out);
        unsafe {
            let _ = CloseHandle(handle);
        }
        res
    }

    fn enumerate_handle(
        &mut self,
        handle: HANDLE,
        long_dir_path: &str,
        out: &mut Vec<DirEntryInfo>,
    ) -> Result<(), u32> {
        let mut use_id_both = true;
        loop {
            let class = if use_id_both {
                FileIdBothDirectoryInfo
            } else {
                FileFullDirectoryInfo
            };
            let ok = unsafe {
                GetFileInformationByHandleEx(
                    handle,
                    class,
                    self.buf.as_mut_ptr() as *mut c_void,
                    self.buf.len() as u32,
                )
            };
            if let Err(e) = ok {
                let err = unsafe { GetLastError() };
                if err == ERROR_NO_MORE_FILES {
                    return Ok(());
                }
                if use_id_both && matches!(err.0, 1 | 50 | 87 | 124) {
                    use_id_both = false;
                    continue;
                }
                return Err(e.code().0 as u32);
            }

            let mut offset = 0usize;
            while offset < self.buf.len() {
                let base = unsafe { self.buf.as_ptr().add(offset) };
                let next_offset = unsafe { *(base as *const u32) } as usize;
                let last_write = unsafe { *(base.add(24) as *const i64) };
                let end_of_file = unsafe { *(base.add(40) as *const i64) }.max(0) as u64;
                let mut alloc_size = unsafe { *(base.add(48) as *const i64) }.max(0) as u64;
                let attrs = unsafe { *(base.add(56) as *const u32) };
                let name_bytes = unsafe { *(base.add(60) as *const u32) } as usize;
                let ea_or_reparse = unsafe { *(base.add(64) as *const u32) };

                let (file_id, name_off) = if use_id_both {
                    // FILE_ID_BOTH_DIR_INFO: FileId at 96, FileName at 104
                    (unsafe { *(base.add(96) as *const i64) }, 104usize)
                } else {
                    // FILE_FULL_DIR_INFO: FileName at 68
                    (0i64, 68usize)
                };

                if offset + name_off + name_bytes <= self.buf.len() && name_bytes >= 2 {
                    let u16_slice = unsafe {
                        std::slice::from_raw_parts(base.add(name_off) as *const u16, name_bytes / 2)
                    };
                    if !is_dot_or_dotdot(u16_slice) {
                        let name = String::from_utf16_lossy(u16_slice);
                        let is_folder = (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
                        let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0;
                        let is_link =
                            is_reparse && (ea_or_reparse & IO_REPARSE_TAG_NAME_SURROGATE) != 0;

                        if !is_folder {
                            let is_compressed = (attrs & FILE_ATTRIBUTE_COMPRESSED.0) != 0;
                            let is_sparse = (attrs & FILE_ATTRIBUTE_SPARSE_FILE.0) != 0;
                            if is_compressed
                                || is_sparse
                                || (alloc_size == 0 && end_of_file > MAX_RESIDENT_SIZE)
                            {
                                let full =
                                    format!("{}\\{}", long_dir_path.trim_end_matches('\\'), name);
                                if let Some(actual) = query_compressed_size(&full) {
                                    alloc_size = actual;
                                }
                            }
                        } else {
                            alloc_size = 0;
                        }

                        out.push(DirEntryInfo {
                            name,
                            size: if is_folder { 0 } else { end_of_file },
                            allocated: alloc_size,
                            modified_filetime: last_write,
                            file_id,
                            is_folder,
                            is_link,
                        });
                    }
                }

                if next_offset == 0 {
                    break;
                }
                offset += next_offset;
            }
        }
    }
}

impl Default for DirectoryReader {
    fn default() -> Self {
        Self::new()
    }
}

fn query_compressed_size(long_path: &str) -> Option<u64> {
    let w = to_wide(long_path);
    let mut high = 0u32;
    let low = unsafe { GetCompressedFileSizeW(PCWSTR(w.as_ptr()), Some(&mut high)) };
    if low == u32::MAX && unsafe { GetLastError().0 } != 0 {
        return None;
    }
    Some(((high as u64) << 32) | (low as u64))
}

#[inline]
fn is_dot_or_dotdot(s: &[u16]) -> bool {
    (s.len() == 1 && s[0] == b'.' as u16)
        || (s.len() == 2 && s[0] == b'.' as u16 && s[1] == b'.' as u16)
}

pub fn to_long_path(path: &str) -> String {
    if path.starts_with(r"\\?\") {
        path.to_string()
    } else if let Some(unc) = path.strip_prefix(r"\\") {
        format!(r"\\?\UNC\{unc}")
    } else {
        format!(r"\\?\{path}")
    }
}
