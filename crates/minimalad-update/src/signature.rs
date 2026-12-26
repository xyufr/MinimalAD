//! Authenticode check of a downloaded program.

use std::fs::File;
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use minimalad_win32::{from_wide, wide};
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::Security::Cryptography::{
    CERT_CONTEXT, CERT_NAME_RDN_TYPE, CERT_NAME_SIMPLE_DISPLAY_TYPE, CERT_X500_NAME_STR, CertGetNameStringW,
};
use windows::Win32::Security::WinTrust::*;
use windows::core::PCWSTR;

use crate::{Result, UpdateError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Signature {
    /// The file carries no signature at all.
    Unsigned,
    /// Signed and trusted by Windows.
    Valid {
        /// Short name for the UI.
        signer: String,
        /// The complete subject, used for comparisons.
        subject: String,
    },
    /// Signed, but changed afterwards, expired without a timestamp, or not trusted. Holds the Windows error code.
    Invalid(u32),
}

const NO_SIGNATURE: u32 = 0x800B_0100;
const UNKNOWN_FORM: u32 = 0x800B_0003;
const UNKNOWN_PROVIDER: u32 = 0x800B_0001;

/// Checks the signature inside `path`. `file` must be the same file, held open so that it cannot change.
/// Never goes online, like the C# version, so a certificate revoked recently can still count as valid.
pub fn check_signature(path: &Path, file: &File) -> Signature {
    let wide_path = wide(path);
    let mut info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide_path.as_ptr()),
        hFile: HANDLE(file.as_raw_handle()),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut info },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_REVOCATION_CHECK_NONE | WTD_CACHE_ONLY_URL_RETRIEVAL,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let no_window = HWND(-1isize as *mut _);
    // SAFETY: the structures outlive both calls, and the second call frees the state of the first.
    unsafe {
        let code = WinVerifyTrust(no_window, &mut action, (&raw mut data).cast()) as u32;
        let names = if code == 0 { signer_names(data.hWVTStateData) } else { None };
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(no_window, &mut action, (&raw mut data).cast());
        match (code, names) {
            (0, Some((signer, subject))) => Signature::Valid { signer, subject },
            (0, None) => Signature::Invalid(0),
            (NO_SIGNATURE | UNKNOWN_FORM | UNKNOWN_PROVIDER, _) => Signature::Unsigned,
            (code, _) => Signature::Invalid(code),
        }
    }
}

/// # Safety
/// `state` must come from a successful `WinVerifyTrust` that was not closed yet.
unsafe fn signer_names(state: HANDLE) -> Option<(String, String)> {
    // SAFETY: each pointer is checked before it is followed; they stay valid until the state is closed.
    unsafe {
        let provider = WTHelperProvDataFromStateData(state);
        if provider.is_null() {
            return None;
        }
        let signer = WTHelperGetProvSignerFromChain(provider, 0, false, 0);
        if signer.is_null() {
            return None;
        }
        let certificate = WTHelperGetProvCertFromChain(signer, 0);
        let context = certificate.as_ref()?.pCert;
        if context.is_null() {
            return None;
        }
        let format = CERT_X500_NAME_STR.0;
        Some((
            name(context, CERT_NAME_SIMPLE_DISPLAY_TYPE, None)?,
            name(context, CERT_NAME_RDN_TYPE, Some((&raw const format).cast()))?,
        ))
    }
}

/// # Safety
/// `context` must be a valid certificate and `parameter` what `kind` asks for.
unsafe fn name(context: *const CERT_CONTEXT, kind: u32, parameter: Option<*const std::ffi::c_void>) -> Option<String> {
    let mut buffer = vec![0u16; 2048];
    // SAFETY: guaranteed by the caller; the buffer carries its length.
    let length = unsafe { CertGetNameStringW(context, kind, 0, parameter, Some(&mut buffer)) };
    // The length includes the final null. An empty name proves nothing.
    (length > 1).then(|| from_wide(&buffer))
}

/// The full signer subject of a file, when it is validly signed.
pub fn subject(signature: &Signature) -> Option<&str> {
    match signature {
        Signature::Valid { subject, .. } => Some(subject),
        _ => None,
    }
}

/// Decides whether a program signed like `new` may replace one signed like `own`.
///
/// Once the running program is signed, its successor must come from the same signer. Until then unsigned files are
/// accepted, because the SHA-256 published by GitHub is all there is. A broken signature is never accepted.
pub fn require_same_signer(own: &Signature, new: &Signature) -> Result<()> {
    let problem = match (own, new) {
        (_, Signature::Invalid(code)) => format!("The signature of the new version is not valid (0x{code:08X})."),
        (Signature::Valid { signer, .. }, Signature::Unsigned) => {
            format!("The new version is not signed. It should be signed by {signer}.")
        }
        (Signature::Valid { subject: own, signer }, Signature::Valid { subject: new, signer: other }) if own != new => {
            format!("The new version is signed by {other} and not by {signer}.")
        }
        _ => return Ok(()),
    };
    Err(UpdateError::Invalid(problem))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signed(name: &str) -> Signature {
        Signature::Valid { signer: name.into(), subject: format!("CN={name}") }
    }

    #[test]
    fn follows_the_signer_of_the_running_program() {
        let (a, b, broken) = (signed("A"), signed("B"), Signature::Invalid(0x8009_6010));
        assert!(require_same_signer(&a, &a).is_ok());
        assert!(require_same_signer(&a, &b).is_err());
        assert!(require_same_signer(&a, &Signature::Unsigned).is_err());
        assert!(require_same_signer(&Signature::Unsigned, &Signature::Unsigned).is_ok());
        assert!(require_same_signer(&Signature::Unsigned, &a).is_ok());
        assert!(require_same_signer(&Signature::Unsigned, &broken).is_err());
        assert!(require_same_signer(&a, &broken).is_err());
    }

    #[test]
    fn reads_real_files() {
        let own = std::env::current_exe().unwrap();
        assert_eq!(check_signature(&own, &File::open(&own).unwrap()), Signature::Unsigned);

        // Any program with an embedded signature does. Most of Windows is signed through catalogs instead.
        let system = std::env::var("SystemRoot").unwrap();
        let explorer = Path::new(&system).join("explorer.exe");
        let Signature::Valid { signer, subject } = check_signature(&explorer, &File::open(&explorer).unwrap()) else {
            eprintln!("explorer.exe has no embedded signature here");
            return; // Signed through a catalog on this edition of Windows.
        };
        assert!(signer.contains("Microsoft"), "{signer}");
        assert!(subject.contains("CN="), "{subject}");

        // One changed byte breaks it.
        let dir = crate::test_support::TestDir::new();
        let mut bytes = std::fs::read(&explorer).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 0xFF;
        let changed = dir.path().join("changed.exe");
        std::fs::write(&changed, bytes).unwrap();
        let result = check_signature(&changed, &File::open(&changed).unwrap());
        assert!(matches!(result, Signature::Invalid(_)), "{result:?}");
    }
}
