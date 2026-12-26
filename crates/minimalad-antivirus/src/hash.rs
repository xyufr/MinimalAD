//! Hashes from Windows. On processors without instructions for SHA-256 its code is about twice as fast as portable
//! code, because it uses AVX2 where it can.

use windows::Win32::Security::Cryptography::*;

/// `N` is the size of the result in bytes.
pub(crate) struct Hash<const N: usize> {
    handle: BCRYPT_HASH_HANDLE,
    /// False after any error. Then there is no result, so that a file cannot pass as clean by accident.
    is_valid: bool,
}

impl Hash<32> {
    pub fn sha256() -> Self {
        Self::new(BCRYPT_SHA256_ALG_HANDLE)
    }
}

impl Hash<16> {
    pub fn md5() -> Self {
        Self::new(BCRYPT_MD5_ALG_HANDLE)
    }
}

impl<const N: usize> Hash<N> {
    fn new(algorithm: BCRYPT_ALG_HANDLE) -> Self {
        let mut handle = BCRYPT_HASH_HANDLE::default();
        // SAFETY: the handle is a fixed value that Windows defines, and the output is valid. Windows allocates the
        // memory of the hash itself and frees it in Drop.
        let status = unsafe { BCryptCreateHash(algorithm, &mut handle, None, None, 0) };
        Self { handle, is_valid: status.is_ok() }
    }

    pub fn update(&mut self, data: &[u8]) {
        // SAFETY: the hash exists, and the slice carries its length.
        self.is_valid = self.is_valid && unsafe { BCryptHashData(self.handle, data, 0) }.is_ok();
    }

    pub fn finish(self) -> Option<[u8; N]> {
        let mut result = [0; N];
        // SAFETY: as above.
        (self.is_valid && unsafe { BCryptFinishHash(self.handle, &mut result, 0) }.is_ok()).then_some(result)
    }
}

impl<const N: usize> Drop for Hash<N> {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            // SAFETY: created in `new` and destroyed once.
            let _ = unsafe { BCryptDestroyHash(self.handle) };
        }
    }
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::*;

    #[test]
    fn gives_the_same_as_portable_code() {
        let data: Vec<u8> = (0..300_000u32).map(|i| (i * 7 + i / 251) as u8).collect();
        for length in [0, 1, 55, 56, 63, 64, 65, 300_000] {
            let (mut sha256, mut md5) = (Hash::sha256(), Hash::md5());
            for piece in data[..length].chunks(1000) {
                sha256.update(piece);
                md5.update(piece);
            }
            assert_eq!(sha256.finish().unwrap()[..], Sha256::digest(&data[..length])[..]);
            assert_eq!(md5.finish().unwrap()[..], md5::Md5::digest(&data[..length])[..]);
        }
    }
}
