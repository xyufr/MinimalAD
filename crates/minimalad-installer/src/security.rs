//! Finds out who may change a folder.

use std::io;
use std::path::Path;

use minimalad_win32::{from_wide, wide};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT};
use windows::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce, OWNER_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID,
};
use windows::core::{PCWSTR, PWSTR};

pub trait FolderSecurity {
    /// True when only administrators and Windows itself can change what is in `folder`, or replace the folder.
    /// The folder does not have to exist yet; then the permissions it would get are judged.
    fn only_admins_can_write(&self, folder: &Path) -> io::Result<bool>;
}

/// The real permissions.
pub struct WindowsSecurity;

const TRUSTED: [&str; 5] = [
    "S-1-5-18",                                                       // SYSTEM
    "S-1-5-32-544",                                                   // Administrators
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464", // TrustedInstaller
    "S-1-3-0", // Creator owner: becomes whoever creates the file, which is an administrator here.
    "S-1-3-4", // Owner rights. The owner is checked separately.
];

const ADD_FILE: u32 = 0x2;
const ADD_SUBFOLDER: u32 = 0x4;
const DELETE_CHILD: u32 = 0x40;
const DELETE: u32 = 0x1_0000;
const WRITE_DAC: u32 = 0x4_0000;
const WRITE_OWNER: u32 = 0x8_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;

/// Rights that allow changing the content of the folder.
const CHANGE: u32 =
    ADD_FILE | ADD_SUBFOLDER | DELETE_CHILD | DELETE | WRITE_DAC | WRITE_OWNER | GENERIC_ALL | GENERIC_WRITE;
/// Rights on a folder further up that allow moving the installation away and putting another one in its place.
/// Creating more folders next to it is harmless, and allowed to everybody on C:\ by default.
const REPLACE: u32 = DELETE_CHILD | DELETE | WRITE_DAC | WRITE_OWNER | GENERIC_ALL;

const OBJECT_INHERIT: u8 = 1;
const CONTAINER_INHERIT: u8 = 2;
const INHERIT_ONLY: u8 = 8;

#[derive(Debug)]
struct Entry {
    flags: u8,
    mask: u32,
    sid: String,
}

#[derive(Debug)]
struct Permissions {
    owner: String,
    /// Only entries that allow something. Ignoring the ones that deny errs on the safe side.
    /// `None` means that there is no list at all, which gives everybody full access.
    allowed: Option<Vec<Entry>>,
}

fn trusted(sid: &str) -> bool {
    TRUSTED.contains(&sid)
}

impl Permissions {
    /// Whether somebody else has any of `rights` on the folder itself.
    fn open_for(&self, rights: u32) -> bool {
        !trusted(&self.owner)
            || self.allowed.as_ref().is_none_or(|entries| {
                entries.iter().any(|e| e.flags & INHERIT_ONLY == 0 && e.mask & rights != 0 && !trusted(&e.sid))
            })
    }

    /// Whether somebody else gets rights to change things in a new folder below this one.
    fn opens_new_folders(&self) -> bool {
        self.allowed.as_ref().is_none_or(|entries| {
            entries.iter().any(|e| {
                e.flags & (OBJECT_INHERIT | CONTAINER_INHERIT) != 0 && e.mask & CHANGE != 0 && !trusted(&e.sid)
            })
        })
    }
}

impl FolderSecurity for WindowsSecurity {
    fn only_admins_can_write(&self, folder: &Path) -> io::Result<bool> {
        let mut below_exists = false;
        for (depth, path) in folder.ancestors().enumerate() {
            let permissions = match read(path) {
                Ok(permissions) => permissions,
                Err(e) if e.kind() == io::ErrorKind::NotFound && !below_exists => continue,
                Err(e) => return Err(e),
            };
            if !below_exists && permissions.opens_new_folders() {
                return Ok(false);
            }
            if permissions.open_for(if depth == 0 {
                CHANGE
            } else if path.parent().is_none() {
                // Nobody can rename a drive.
                REPLACE & !DELETE
            } else {
                REPLACE
            }) {
                return Ok(false);
            }
            below_exists = true;
        }
        Ok(below_exists)
    }
}

/// Frees memory that Windows allocated with `LocalAlloc`.
struct Local(*mut std::ffi::c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: the pointer came from an API that documents LocalFree, and is freed once.
        unsafe { LocalFree(Some(HLOCAL(self.0))) };
    }
}

fn read(path: &Path) -> io::Result<Permissions> {
    let path = wide(path);
    let (mut owner, mut acl) = (PSID::default(), std::ptr::null_mut::<ACL>());
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: all outputs are valid; `owner` and `acl` point into the descriptor, which lives until the end.
    unsafe {
        let code = GetNamedSecurityInfoW(
            PCWSTR(path.as_ptr()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            Some(&mut acl),
            None,
            &mut descriptor,
        );
        if code.0 != 0 {
            return Err(io::Error::from_raw_os_error(code.0 as i32));
        }
        let _descriptor = Local(descriptor.0);
        let owner = sid_text(owner)?;
        if acl.is_null() {
            return Ok(Permissions { owner, allowed: None });
        }
        let mut allowed = Vec::new();
        for index in 0..u32::from((*acl).AceCount) {
            let mut ace = std::ptr::null_mut();
            GetAce(acl, index, &mut ace)?;
            let header = &*ace.cast::<ACE_HEADER>();
            // Plain and conditional entries start the same way. The other kinds do not allow anything on files.
            if matches!(header.AceType, 0 | 9) {
                let entry = &*ace.cast::<ACCESS_ALLOWED_ACE>();
                let sid = sid_text(PSID((&raw const entry.SidStart).cast_mut().cast()))?;
                allowed.push(Entry { flags: header.AceFlags, mask: entry.Mask, sid });
            }
        }
        Ok(Permissions { owner, allowed: Some(allowed) })
    }
}

/// # Safety
/// `sid` must point to a valid SID.
unsafe fn sid_text(sid: PSID) -> io::Result<String> {
    let mut text = PWSTR::null();
    // SAFETY: guaranteed by the caller; the string is copied before it is freed.
    unsafe {
        ConvertSidToStringSidW(sid, &mut text)?;
        let _memory = Local(text.0.cast());
        Ok(from_wide(text.as_wide()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestDir;

    const USERS: &str = "S-1-5-32-545";
    const ADMINS: &str = "S-1-5-32-544";

    fn permissions(owner: &str, entries: &[(u8, u32, &str)]) -> Permissions {
        let entries = entries.iter().map(|(flags, mask, sid)| Entry { flags: *flags, mask: *mask, sid: (*sid).into() });
        Permissions { owner: owner.into(), allowed: Some(entries.collect()) }
    }

    #[test]
    fn judges_entries() {
        let read_only = permissions(ADMINS, &[(3, 0x1200A9, USERS), (3, 0x1F01FF, ADMINS)]);
        assert!(!read_only.open_for(CHANGE) && !read_only.opens_new_folders());
        let modify = permissions(ADMINS, &[(3, 0x1301BF, USERS)]);
        assert!(modify.open_for(CHANGE) && modify.open_for(REPLACE) && modify.opens_new_folders());
        // Like C:\: creating folders is allowed, and new folders are open for everybody.
        let drive = permissions(ADMINS, &[(11, 0x1301BF, USERS), (0, ADD_SUBFOLDER, USERS)]);
        assert!(!drive.open_for(REPLACE) && drive.opens_new_folders());
        assert!(permissions(USERS, &[]).open_for(REPLACE), "the owner can change the permissions");
        assert!(Permissions { owner: ADMINS.into(), allowed: None }.open_for(REPLACE));
    }

    #[test]
    fn judges_real_folders() {
        let safe = |p: &Path| WindowsSecurity.only_admins_can_write(p).unwrap();
        let programs = minimalad_core::paths::program_dir().parent().unwrap().to_path_buf();
        assert!(safe(&programs.join("MinimalAD-does-not-exist")));
        assert!(safe(&programs.join("MinimalAD-does-not-exist").join("sub")));
        assert!(!safe(Path::new(r"C:\MinimalAD-does-not-exist")));
        let dir = TestDir::new();
        assert!(!safe(dir.path()));
        assert!(!safe(&dir.path().join("new")));
        // Read only: an installed copy must pass, or it could not be updated.
        let installed = programs.join("MinimalAD");
        if installed.exists() {
            assert!(safe(&installed));
        }
        assert!(
            WindowsSecurity.only_admins_can_write(Path::new(r"\\?\Q:\none")).is_err() || !Path::new(r"Q:\").exists()
        );
    }
}
