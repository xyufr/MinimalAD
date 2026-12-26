//! Whose rights a file is opened with, and which files may be trusted.
//!
//! The service runs as LocalSystem but works on paths named by ordinary users, and in folders they can write to.
//! Three rules keep that from becoming a way to gain rights:
//! 1. a path named by a client is opened while impersonating the client ([`run_as`]);
//! 2. a file is removed through the handle that was checked, never by name a second time ([`FileIdentity`]);
//! 3. a program is only started when nobody but administrators could have replaced it ([`only_admins_can_change`]).

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::OnceLock;

use minimalad_core::time::Ticks;
use minimalad_win32::{OwnedHandle, from_wide, wide};
use windows::Win32::Foundation::{HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW,
    SDDL_REVISION_1, SE_FILE_OBJECT, SetSecurityInfo,
};
use windows::Win32::Security::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken, SetThreadToken,
};
use windows::core::{PCWSTR, PWSTR};

pub const SID_SYSTEM: &str = "S-1-5-18";
pub const SID_ADMINISTRATORS: &str = "S-1-5-32-544";
const SID_TRUSTED_INSTALLER: &str = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";

const GENERIC_ALL: u32 = 0x1000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const GENERIC_READ: u32 = 0x8000_0000;

fn to_io(error: windows::core::Error) -> io::Error {
    let code = error.code().0 as u32;
    // HRESULT_FROM_WIN32 back to the plain code, so that `ErrorKind` works.
    if code >> 16 == 0x8007 { io::Error::from_raw_os_error((code & 0xffff) as i32) } else { io::Error::other(error) }
}

pub fn sid_text(sid: PSID) -> Option<String> {
    let mut text = PWSTR::null();
    // SAFETY: the caller passes a valid SID; the string is copied and freed with LocalFree as documented.
    unsafe {
        ConvertSidToStringSidW(sid, &mut text).ok()?;
        let copy = text.to_string().ok();
        LocalFree(Some(HLOCAL(text.0.cast())));
        copy
    }
}

/// Reads a variable-sized token property into an aligned buffer.
fn token_property(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Option<Vec<u64>> {
    let mut size = 0;
    // SAFETY: the first call only asks for the size, the second gets a buffer of that size.
    unsafe {
        let _ = GetTokenInformation(token, class, None, 0, &mut size);
        if size == 0 {
            return None;
        }
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        GetTokenInformation(token, class, Some(buffer.as_mut_ptr().cast()), size, &mut size).ok()?;
        Some(buffer)
    }
}

fn token_user(token: HANDLE) -> Option<String> {
    let buffer = token_property(token, TokenUser)?;
    // SAFETY: TokenUser returns a TOKEN_USER whose SID points into the same buffer.
    unsafe { sid_text((*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid) }
}

/// Member of Administrators, also when UAC took the rights away for now ("deny only").
fn token_is_administrator(token: HANDLE) -> bool {
    let Some(buffer) = token_property(token, TokenGroups) else { return false };
    // SAFETY: TokenGroups returns a TOKEN_GROUPS with `GroupCount` entries, all inside the buffer.
    unsafe {
        let groups = buffer.as_ptr().cast::<TOKEN_GROUPS>();
        let first = (&raw const (*groups).Groups).cast::<SID_AND_ATTRIBUTES>();
        std::slice::from_raw_parts(first, (*groups).GroupCount as usize)
            .iter()
            .any(|group| IsWellKnownSid(group.Sid, WinBuiltinAdministratorsSid).as_bool())
    }
}

/// SID of the account this process runs as.
pub fn own_sid() -> &'static str {
    static SID: OnceLock<String> = OnceLock::new();
    SID.get_or_init(|| {
        let mut token = HANDLE::default();
        // SAFETY: the process pseudo handle is always valid, and the token is owned right after.
        let token = unsafe {
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok().and_then(|()| OwnedHandle::new(token))
        };
        token.and_then(|t| token_user(t.raw())).unwrap_or_default()
    })
}

pub fn is_system() -> bool {
    own_sid() == SID_SYSTEM
}

/// True when this process has more rights than the signed-in user, so it must not trust the user's files.
pub fn is_privileged() -> bool {
    is_system() || minimalad_win32::process::is_elevated()
}

/// A client of the service, with a token to act on its behalf.
#[derive(Debug)]
pub struct Caller {
    token: OwnedHandle,
    pub sid: String,
    administrator: bool,
}

impl Caller {
    /// Takes the token of the client that the current thread is impersonating right now.
    pub fn from_impersonated_thread() -> io::Result<Self> {
        let mut token = HANDLE::default();
        // SAFETY: the thread pseudo handle is always valid; the new handle is owned right after.
        let token = unsafe {
            OpenThreadToken(GetCurrentThread(), TOKEN_QUERY | TOKEN_IMPERSONATE, true, &mut token).map_err(to_io)?;
            OwnedHandle::new(token)
        }
        .ok_or_else(|| io::Error::other("no client token"))?;
        let sid = token_user(token.raw()).ok_or_else(|| io::Error::other("no client account"))?;
        let administrator = token_is_administrator(token.raw());
        Ok(Self { token, sid, administrator })
    }

    /// Settings, protection, signatures and quarantined files belong to the whole PC. An administrator account may
    /// change them, also from a window without elevation. So may the account this process itself runs as.
    pub fn may_manage(&self) -> bool {
        self.administrator || self.sid == own_sid()
    }

    pub fn is_administrator(&self) -> bool {
        self.administrator
    }

    #[cfg(test)]
    pub fn for_test(administrator: bool, sid: &str) -> Self {
        let mut token = HANDLE::default();
        // SAFETY: opens this process's own token and turns it into an impersonation token, both owned.
        let token = unsafe {
            OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE | TOKEN_QUERY, &mut token).unwrap();
            let own = OwnedHandle::new(token).unwrap();
            let mut copy = HANDLE::default();
            DuplicateToken(own.raw(), SecurityImpersonation, &mut copy).unwrap();
            OwnedHandle::new(copy).unwrap()
        };
        Self { token, sid: sid.to_owned(), administrator }
    }
}

struct Reverting;

impl Drop for Reverting {
    fn drop(&mut self) {
        // SAFETY: plain call. Going on with the wrong identity would be unsafe in every sense, so stop instead.
        if unsafe { RevertToSelf() }.is_err() {
            std::process::abort();
        }
    }
}

/// Runs `work` with the rights of `caller`, or with the rights of this process when there is none.
/// Keep `work` short: open files in it and use the handles outside.
pub fn run_as<R>(caller: Option<&Caller>, work: impl FnOnce() -> io::Result<R>) -> io::Result<R> {
    let Some(caller) = caller else { return work() };
    // SAFETY: the token is owned by `caller` and has TOKEN_IMPERSONATE access.
    unsafe { SetThreadToken(None, Some(caller.token.raw())) }.map_err(to_io)?;
    let _reverting = Reverting;
    work()
}

/// Accepts full paths on a drive or a share, and nothing that names a device or depends on the current folder.
pub fn checked_path(text: &str) -> Result<PathBuf, &'static str> {
    if text.trim().is_empty() || text.contains('\0') {
        return Err("Missing TargetPath");
    }
    let path = PathBuf::from(text);
    let ordinary = match path.components().next() {
        Some(Component::Prefix(prefix)) => matches!(
            prefix.kind(),
            Prefix::Disk(_) | Prefix::VerbatimDisk(_) | Prefix::UNC(..) | Prefix::VerbatimUNC(..)
        ),
        _ => false,
    };
    if !ordinary || !path.is_absolute() {
        return Err("A full path to a file or folder is needed");
    }
    std::path::absolute(&path).map_err(|_| "The path is not valid")
}

/// `C:\...`, as opposed to a share or a device.
pub fn is_local_drive_path(path: &Path) -> bool {
    path.is_absolute()
        && matches!(path.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
}

/// Identifies a file no matter which path leads to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileIdentity {
    volume: u64,
    id: [u8; 16],
}

#[derive(Clone, Copy, Debug)]
pub struct FileFacts {
    pub length: u64,
    pub modified: Ticks,
    pub attributes: u32,
    pub identity: FileIdentity,
}

impl FileFacts {
    pub fn of(file: &File) -> io::Result<Self> {
        let metadata = file.metadata()?;
        if metadata.is_dir() {
            return Err(io::Error::from(io::ErrorKind::IsADirectory));
        }
        Ok(Self {
            length: metadata.len(),
            modified: Ticks::from_filetime(metadata.last_write_time()),
            attributes: metadata.file_attributes(),
            identity: identity(file)?,
        })
    }

    /// The content is only in the cloud, and reading would download it.
    pub fn is_online_only(&self) -> bool {
        self.attributes & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0 | FILE_ATTRIBUTE_OFFLINE.0) != 0
    }
}

fn identity(file: &File) -> io::Result<FileIdentity> {
    let handle = HANDLE(file.as_raw_handle());
    let mut info = FILE_ID_INFO::default();
    // SAFETY: the buffer is the structure this class returns, with its size.
    let read = unsafe {
        GetFileInformationByHandleEx(handle, FileIdInfo, (&raw mut info).cast(), size_of::<FILE_ID_INFO>() as u32)
    };
    if read.is_ok() {
        return Ok(FileIdentity { volume: info.VolumeSerialNumber, id: info.FileId.Identifier });
    }
    // FAT and some network drives only know the older 64-bit number.
    let mut old = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: as above.
    unsafe { GetFileInformationByHandle(handle, &mut old) }.map_err(to_io)?;
    let mut id = [0; 16];
    id[..4].copy_from_slice(&old.nFileIndexLow.to_le_bytes());
    id[4..8].copy_from_slice(&old.nFileIndexHigh.to_le_bytes());
    Ok(FileIdentity { volume: old.dwVolumeSerialNumber.into(), id })
}

fn regular(file: File) -> io::Result<File> {
    // SAFETY: the handle is open for the whole call.
    if unsafe { GetFileType(HANDLE(file.as_raw_handle())) } != FILE_TYPE_DISK {
        return Err(io::Error::other("not a file on a drive"));
    }
    Ok(file)
}

/// Opens only the properties of a file. This works while another program has the file locked.
pub fn open_facts(path: &Path, caller: Option<&Caller>) -> io::Result<FileFacts> {
    let file = run_as(caller, || {
        OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES.0)
            .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0)
            .open(path)
    })?;
    FileFacts::of(&regular(file)?)
}

/// Opens a file for scanning. `pinned` keeps others from changing, renaming or deleting it meanwhile.
pub fn open_to_scan(path: &Path, caller: Option<&Caller>, pinned: bool) -> io::Result<File> {
    let share = if pinned { FILE_SHARE_READ.0 } else { FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0 };
    regular(run_as(caller, || {
        OpenOptions::new().read(true).share_mode(share).custom_flags(FILE_FLAG_SEQUENTIAL_SCAN.0).open(path)
    })?)
}

/// Opens a file for moving it away: readable, deletable, and locked against changes.
pub fn open_to_remove(path: &Path, caller: Option<&Caller>) -> io::Result<File> {
    regular(run_as(caller, || {
        OpenOptions::new()
            .access_mode(GENERIC_READ | DELETE.0)
            .share_mode(FILE_SHARE_READ.0)
            .custom_flags(FILE_FLAG_SEQUENTIAL_SCAN.0)
            .open(path)
    })?)
}

/// Deletes exactly the file behind the handle.
pub fn delete_by_handle(file: File) -> io::Result<()> {
    let handle = HANDLE(file.as_raw_handle());
    let modern = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_INFO_EX_FLAGS(
            FILE_DISPOSITION_FLAG_DELETE.0
                | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0
                | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0,
        ),
    };
    let plain = FILE_DISPOSITION_INFO { DeleteFile: 1 };
    // SAFETY: each class gets its own structure with its size, and the handle was opened with DELETE access.
    unsafe {
        SetFileInformationByHandle(
            handle,
            FileDispositionInfoEx,
            (&raw const modern).cast::<c_void>(),
            size_of_val(&modern) as u32,
        )
        .or_else(|_| {
            // File systems other than NTFS.
            SetFileInformationByHandle(
                handle,
                FileDispositionInfo,
                (&raw const plain).cast::<c_void>(),
                size_of_val(&plain) as u32,
            )
        })
    }
    .map_err(to_io)
}

/// Where the file really is, with every link resolved.
pub fn final_path(file: &File) -> Option<PathBuf> {
    let mut buffer = vec![0u16; 1024];
    loop {
        // SAFETY: the slice carries its length.
        let length = unsafe {
            GetFinalPathNameByHandleW(HANDLE(file.as_raw_handle()), &mut buffer, GETFINALPATHNAMEBYHANDLE_FLAGS(0))
        } as usize;
        if length == 0 {
            return None;
        }
        if length < buffer.len() {
            let text = from_wide(&buffer[..length]);
            return Some(PathBuf::from(strip_verbatim(&text)));
        }
        buffer.resize(length + 1, 0);
    }
}

/// `\\?\C:\x` as `C:\x` where the short form means the same.
fn strip_verbatim(text: &str) -> &str {
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.len() < 250 && rest.as_bytes().get(1) == Some(&b':') => rest,
        _ => text,
    }
}

/// Owner and access list of a file or folder.
struct Security {
    descriptor: PSECURITY_DESCRIPTOR,
    owner: PSID,
    dacl: *mut ACL,
}

impl Security {
    fn read(path: &Path) -> Option<Self> {
        let name = wide(path);
        let mut security =
            Self { descriptor: PSECURITY_DESCRIPTOR::default(), owner: PSID::default(), dacl: std::ptr::null_mut() };
        // SAFETY: all outputs are valid; they point into the descriptor, which lives as long as `security`.
        let code = unsafe {
            GetNamedSecurityInfoW(
                PCWSTR(name.as_ptr()),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                Some(&mut security.owner),
                None,
                Some(&mut security.dacl),
                None,
                &mut security.descriptor,
            )
        };
        (code.0 == 0).then_some(security)
    }

    fn owner(&self) -> Option<String> {
        sid_text(self.owner)
    }

    /// True when an account other than the administrators has one of the rights in `mask`.
    fn others_have(&self, mask: u32) -> bool {
        if !self.owner().is_some_and(|sid| is_admin_sid(&sid)) || self.dacl.is_null() {
            // An owner can always change the access list, and no list at all means everybody.
            return true;
        }
        // SAFETY: the list is valid as long as the descriptor. Entries of the two "allowed" types used for files
        // share the layout of ACCESS_ALLOWED_ACE.
        unsafe {
            for index in 0..(*self.dacl).AceCount {
                let mut ace = std::ptr::null_mut();
                if GetAce(self.dacl, index.into(), &mut ace).is_err() {
                    return true;
                }
                let ace = ace.cast::<ACCESS_ALLOWED_ACE>();
                let (kind, flags) = ((*ace).Header.AceType, (*ace).Header.AceFlags);
                const INHERIT_ONLY: u8 = 8;
                match kind {
                    // Denied, denied callback.
                    1 | 10 => continue,
                    // Allowed, allowed callback.
                    0 | 9 => {}
                    _ => return true,
                }
                if flags & INHERIT_ONLY != 0 || (*ace).Mask & mask == 0 {
                    continue;
                }
                let sid = PSID((&raw mut (*ace).SidStart).cast());
                if !sid_text(sid).is_some_and(|sid| is_admin_sid(&sid)) {
                    return true;
                }
            }
        }
        false
    }
}

impl Drop for Security {
    fn drop(&mut self) {
        // SAFETY: allocated by GetNamedSecurityInfoW, which documents LocalFree.
        unsafe { LocalFree(Some(HLOCAL(self.descriptor.0))) };
    }
}

fn is_admin_sid(sid: &str) -> bool {
    [SID_SYSTEM, SID_ADMINISTRATORS, SID_TRUSTED_INSTALLER].contains(&sid)
}

/// Owner is SYSTEM, the administrators or Windows itself.
pub fn is_owned_by_admins(path: &Path) -> bool {
    Security::read(path).and_then(|s| s.owner()).is_some_and(|sid| is_admin_sid(&sid))
}

/// Part of Windows. Malware cannot have this owner without already controlling the PC.
pub fn belongs_to_windows(path: &Path) -> bool {
    Security::read(path).and_then(|s| s.owner()).is_some_and(|sid| sid == SID_TRUSTED_INSTALLER)
}

/// True when only administrators can replace this program or a DLL next to it. A service must not start
/// anything else: a user could put a program of their own there and have it run as LocalSystem.
pub fn only_admins_can_change(program: &Path) -> bool {
    const TAKE_OVER: u32 = DELETE.0 | WRITE_DAC.0 | WRITE_OWNER.0 | GENERIC_ALL;
    const CHANGE_FILE: u32 = TAKE_OVER | GENERIC_WRITE | FILE_WRITE_DATA.0 | FILE_APPEND_DATA.0;
    // In a folder the two "write" bits mean adding files and folders.
    const CHANGE_FOLDER: u32 = CHANGE_FILE | FILE_DELETE_CHILD.0;
    let locked = |path: &Path, mask| Security::read(path).is_some_and(|s| !s.others_have(mask));

    let Ok(program) = program.canonicalize() else { return false };
    let Some(folder) = program.parent() else { return false };
    if !is_local_drive_path(&program) || !locked(&program, CHANGE_FILE) || !locked(folder, CHANGE_FOLDER) {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(folder) else { return false };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("dll")) && !locked(&path, CHANGE_FILE) {
            return false;
        }
    }
    // Further up, only renaming or deleting a folder on the way would matter.
    folder.ancestors().skip(1).all(|up| locked(up, TAKE_OVER | FILE_DELETE_CHILD.0))
}

/// Access list for the folders that decide what is malware and that hold it: administrators and the service only.
/// `readable` also lets users read, which the signatures need for scans without the service.
pub fn admin_only_sddl(readable: bool) -> String {
    let users = if readable { "(A;OICI;0x1200a9;;;BU)" } else { "" };
    format!("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA){users}")
}

/// Creates `folder` if needed and gives it and everything in it the owner and access list of `sddl`.
/// A link somebody put in its place is removed, not followed.
pub fn protect_folder(folder: &Path, sddl: &str) -> io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let open = || {
        OpenOptions::new()
            .access_mode(READ_CONTROL.0 | WRITE_DAC.0 | WRITE_OWNER.0 | FILE_LIST_DIRECTORY.0 | FILE_READ_ATTRIBUTES.0)
            .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(folder)
    };
    let mut handle = open()?;
    if handle.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        drop(handle);
        // Removes the link itself, never its target.
        std::fs::remove_dir(folder)?;
        std::fs::create_dir(folder)?;
        handle = open()?;
        if handle.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err(io::Error::other("the folder is a link"));
        }
    }
    let descriptor = Descriptor::parse(sddl)?;
    descriptor.apply(&handle)?;
    // The folder is locked now. Files that were there before may still belong to somebody else.
    for entry in std::fs::read_dir(folder)?.flatten() {
        let file = OpenOptions::new()
            .access_mode(READ_CONTROL.0 | WRITE_DAC.0 | WRITE_OWNER.0 | FILE_READ_ATTRIBUTES.0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(entry.path());
        if let Ok(file) = file
            && file.metadata().is_ok_and(|m| m.is_file())
        {
            let _ = descriptor.apply(&file);
        }
    }
    Ok(())
}

/// A security descriptor made from text.
pub struct Descriptor(PSECURITY_DESCRIPTOR);

impl Descriptor {
    pub fn parse(sddl: &str) -> io::Result<Self> {
        let text = wide(sddl);
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: the text is null-terminated, and the result is freed on drop.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(text.as_ptr()),
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )
        }
        .map_err(to_io)?;
        Ok(Self(descriptor))
    }

    pub fn raw(&self) -> PSECURITY_DESCRIPTOR {
        self.0
    }

    fn apply(&self, object: &File) -> io::Result<()> {
        let (mut present, mut defaulted) = Default::default();
        let (mut dacl, mut owner) = (std::ptr::null_mut(), PSID::default());
        // SAFETY: the outputs point into the descriptor, which outlives the call that uses them.
        let code = unsafe {
            GetSecurityDescriptorDacl(self.0, &mut present, &mut dacl, &mut defaulted).map_err(to_io)?;
            GetSecurityDescriptorOwner(self.0, &mut owner, &mut defaulted).map_err(to_io)?;
            let mut what = DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
            if !owner.0.is_null() {
                what |= OWNER_SECURITY_INFORMATION;
            }
            SetSecurityInfo(
                HANDLE(object.as_raw_handle()),
                SE_FILE_OBJECT,
                what,
                (!owner.0.is_null()).then_some(owner),
                None,
                Some(dacl),
                None,
            )
        };
        if code.0 == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(code.0 as i32)) }
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: allocated by the conversion, which documents LocalFree.
        unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::test_support::TempFolder;

    #[test]
    fn only_ordinary_full_paths_are_accepted() {
        for good in [r"C:\a\b.txt", r"\\server\share\x", r"\\?\C:\a"] {
            assert!(checked_path(good).is_ok(), "{good}");
        }
        for bad in ["", "a.txt", r"C:a.txt", r"\a.txt", r"\\.\PhysicalDrive0", r"\\.\pipe\x", r"\\?\pipe\x", "C:\\a\0b"]
        {
            assert!(checked_path(bad).is_err(), "{bad:?}");
        }
        assert_eq!(checked_path(r"C:\a\..\b").unwrap(), Path::new(r"C:\b"));
    }

    #[test]
    fn programs_users_can_replace_are_not_trusted() {
        assert!(only_admins_can_change(Path::new(r"C:\Windows\System32\cmd.exe")));
        assert!(belongs_to_windows(Path::new(r"C:\Windows\System32\cmd.exe")));
        let folder = TempFolder::new("trust");
        let program = folder.path().join("clamscan.exe");
        std::fs::write(&program, b"x").unwrap();
        assert!(!only_admins_can_change(&program));
        assert!(!only_admins_can_change(&folder.path().join("missing.exe")));
    }

    #[test]
    fn impersonation_ends_with_the_call() {
        let on_thread = || {
            let mut token = HANDLE::default();
            // SAFETY: only asks whether the thread has a token; an opened one is closed.
            unsafe {
                OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, true, &mut token).is_ok()
                    && OwnedHandle::new(token).is_some()
            }
        };
        let caller = Caller::for_test(false, "S-1-1-0");
        assert!(run_as(Some(&caller), || Ok(on_thread())).unwrap());
        assert!(!on_thread());
        assert!(run_as(Some(&caller), || Err::<(), _>(io::Error::other("x"))).is_err());
        assert!(!on_thread());
    }

    #[test]
    fn rights_to_manage() {
        assert!(Caller::for_test(true, "S-1-1-0").may_manage());
        assert!(Caller::for_test(false, own_sid()).may_manage());
        assert!(!Caller::for_test(false, "S-1-5-21-1-2-3-1001").may_manage());
    }

    #[test]
    fn protecting_a_folder_replaces_links_and_access_lists() {
        let folder = TempFolder::new("protect");
        let (outside, vault) = (folder.path().join("outside"), folder.path().join("vault"));
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), b"x").unwrap();
        crate::runtime::test_support::junction(&vault, &outside);
        // Without elevation the owner cannot become "Administrators", so the test uses its own account.
        let sddl = format!("D:P(A;OICI;FA;;;{})", own_sid());
        protect_folder(&vault, &sddl).unwrap();
        assert!(outside.join("keep.txt").exists());
        assert_eq!(std::fs::symlink_metadata(&vault).unwrap().file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0, 0);
        std::fs::write(vault.join("a.txt"), b"x").unwrap();
        protect_folder(&vault, &sddl).unwrap();
        let mine = format!("D:P(A;OICI;FA;;;{})", own_sid());
        assert_eq!(mine, sddl);
        assert!(
            Descriptor::parse(&admin_only_sddl(true)).is_ok() && Descriptor::parse(&admin_only_sddl(false)).is_ok()
        );
    }
}
