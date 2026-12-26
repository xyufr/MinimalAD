//! Asks Windows whether a file has a valid signature, either in the file itself or in a Windows catalog, which is how
//! most of Windows is signed. Never goes online, so a certificate revoked recently can still count as valid.

use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;

use minimalad_win32::{from_wide, wide};
use windows::Win32::Foundation::{
    HANDLE, HWND, TRUST_E_NOSIGNATURE, TRUST_E_PROVIDER_UNKNOWN, TRUST_E_SUBJECT_FORM_UNKNOWN,
};
use windows::Win32::Security::Cryptography::Catalog::*;
use windows::Win32::Security::Cryptography::{CERT_NAME_SIMPLE_DISPLAY_TYPE, CertGetNameStringW};
use windows::Win32::Security::WinTrust::*;
use windows::core::{HRESULT, PCWSTR, w};

use crate::model::SignatureState;

/// The state, and the signer when the signature is valid. Takes a while for large files.
pub fn check(path: &str) -> (SignatureState, Option<String>) {
    // An unreadable file would otherwise look unsigned.
    let Ok(file) = std::fs::OpenOptions::new().read(true).share_mode(7).open(path) else {
        return (SignatureState::NotChecked, None);
    };
    match file.metadata() {
        // Windows refuses to hash empty files.
        Ok(metadata) if metadata.len() == 0 => return (SignatureState::NotSigned, None),
        Ok(_) => {}
        Err(_) => return (SignatureState::NotChecked, None),
    }
    let path = wide(path);
    match verify_file(&path) {
        (Ok(()), signer) => (SignatureState::Valid, signer),
        (Err(TRUST_E_NOSIGNATURE | TRUST_E_SUBJECT_FORM_UNKNOWN | TRUST_E_PROVIDER_UNKNOWN), _) => {
            verify_catalog(&path, HANDLE(file.as_raw_handle()))
        }
        _ => (SignatureState::Invalid, None),
    }
}

type Verified = (Result<(), HRESULT>, Option<String>);

fn verify_file(path: &[u16]) -> Verified {
    let mut info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(path.as_ptr()),
        ..Default::default()
    };
    // SAFETY: the path is null-terminated and lives until the call returns.
    unsafe { verify(WTD_CHOICE_FILE, WINTRUST_DATA_0 { pFile: &mut info }) }
}

/// Released on drop.
struct CatalogAdmin(isize);

impl Drop for CatalogAdmin {
    fn drop(&mut self) {
        // SAFETY: acquired once, and all catalogs from it are released before.
        let _ = unsafe { CryptCATAdminReleaseContext(self.0, 0) };
    }
}

struct Catalog<'a>(&'a CatalogAdmin, isize);

impl Drop for Catalog<'_> {
    fn drop(&mut self) {
        // SAFETY: found once through this context.
        let _ = unsafe { CryptCATAdminReleaseCatalogContext(self.0.0, self.1, 0) };
    }
}

fn verify_catalog(path: &[u16], file: HANDLE) -> (SignatureState, Option<String>) {
    let unknown = (SignatureState::NotChecked, None);
    let mut admin = 0;
    // SAFETY: the context is owned right away.
    if unsafe { CryptCATAdminAcquireContext2(&mut admin, None, w!("SHA256"), None, None) }.is_err() {
        return unknown;
    }
    let admin = CatalogAdmin(admin);
    let mut length = 0;
    // SAFETY: the first call asks for the length, and the second gets a buffer of that length. The file is open.
    let hash = unsafe {
        let _ = CryptCATAdminCalcHashFromFileHandle2(admin.0, file, &mut length, None, None);
        let mut hash = vec![0u8; length as usize];
        if CryptCATAdminCalcHashFromFileHandle2(admin.0, file, &mut length, Some(hash.as_mut_ptr()), None).is_err() {
            return unknown;
        }
        hash
    };
    // SAFETY: the slice carries its length.
    let catalog = Catalog(&admin, unsafe { CryptCATAdminEnumCatalogFromHash(admin.0, &hash, None, None) });
    if catalog.1 == 0 {
        std::mem::forget(catalog);
        return (SignatureState::NotSigned, None);
    }
    let mut info = CATALOG_INFO { cbStruct: size_of::<CATALOG_INFO>() as u32, ..Default::default() };
    // SAFETY: the structure states its size.
    if unsafe { CryptCATCatalogInfoFromContext(catalog.1, &mut info, 0) }.is_err() {
        return unknown;
    }
    let tag = wide(hash.iter().map(|b| format!("{b:02X}")).collect::<String>());
    let mut member = WINTRUST_CATALOG_INFO {
        cbStruct: size_of::<WINTRUST_CATALOG_INFO>() as u32,
        pcwszCatalogFilePath: PCWSTR(info.wszCatalogFile.as_ptr()),
        pcwszMemberTag: PCWSTR(tag.as_ptr()),
        pcwszMemberFilePath: PCWSTR(path.as_ptr()),
        pbCalculatedFileHash: hash.as_ptr().cast_mut(),
        cbCalculatedFileHash: length,
        hCatAdmin: admin.0,
        ..Default::default()
    };
    // SAFETY: all texts are null-terminated and live, like the hash, until the call returns.
    match unsafe { verify(WTD_CHOICE_CATALOG, WINTRUST_DATA_0 { pCatalog: &mut member }) } {
        (Ok(()), signer) => (SignatureState::Valid, signer),
        _ => (SignatureState::Invalid, None),
    }
}

/// # Safety
/// The subject must belong to the choice, and everything it points to must be valid.
unsafe fn verify(choice: WINTRUST_DATA_UNION_CHOICE, subject: WINTRUST_DATA_0) -> Verified {
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: choice,
        Anonymous: subject,
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_REVOCATION_CHECK_NONE | WTD_CACHE_ONLY_URL_RETRIEVAL,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let no_window = HWND(-1isize as *mut _);
    // SAFETY: the caller vouches for the subject. The state is closed after the last use of what belongs to it.
    unsafe {
        let result = HRESULT(WinVerifyTrust(no_window, &mut action, (&raw mut data).cast())).ok();
        let signer = if result.is_ok() { signer(data.hWVTStateData) } else { None };
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(no_window, &mut action, (&raw mut data).cast());
        (result.map_err(|e| e.code()), signer)
    }
}

/// # Safety
/// The state must come from a successful check that was not closed yet.
unsafe fn signer(state: HANDLE) -> Option<String> {
    // SAFETY: every pointer is checked before it is used, and belongs to the state.
    unsafe {
        let provider = WTHelperProvDataFromStateData(state).as_mut()?;
        let signer = WTHelperGetProvSignerFromChain(provider, 0, false, 0).as_mut()?;
        let certificate = WTHelperGetProvCertFromChain(signer, 0).as_ref()?.pCert;
        if certificate.is_null() {
            return None;
        }
        let mut name = [0u16; 512];
        CertGetNameStringW(certificate, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None, Some(&mut name));
        Some(from_wide(&name)).filter(|n| !n.is_empty())
    }
}
