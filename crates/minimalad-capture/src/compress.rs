//! Fast in-memory compression with the API built into Windows, for the parts of a long picture nobody looks at.

use std::ffi::c_void;

use windows::core::{BOOL, Error};

use crate::error::Result;

// Not in the shared feature list of the `windows` crate.
windows::core::link!("cabinet.dll" "system" fn CreateCompressor(algorithm: u32, allocation: *const c_void, handle: *mut *mut c_void) -> BOOL);
windows::core::link!("cabinet.dll" "system" fn Compress(handle: *mut c_void, data: *const c_void, size: usize, buffer: *mut c_void, capacity: usize, written: *mut usize) -> BOOL);
windows::core::link!("cabinet.dll" "system" fn CloseCompressor(handle: *mut c_void) -> BOOL);
windows::core::link!("cabinet.dll" "system" fn CreateDecompressor(algorithm: u32, allocation: *const c_void, handle: *mut *mut c_void) -> BOOL);
windows::core::link!("cabinet.dll" "system" fn Decompress(handle: *mut c_void, data: *const c_void, size: usize, buffer: *mut c_void, capacity: usize, written: *mut usize) -> BOOL);
windows::core::link!("cabinet.dll" "system" fn CloseDecompressor(handle: *mut c_void) -> BOOL);

/// `COMPRESS_ALGORITHM_XPRESS_HUFF`: about the size of fast deflate, but quicker.
const ALGORITHM: u32 = 4;

/// Closes its handle on drop.
struct Handle(*mut c_void, unsafe extern "system" fn(*mut c_void) -> BOOL);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle was created together with its closing function, and is closed once.
        let _ = unsafe { (self.1)(self.0) };
    }
}

/// `None` when the data does not get smaller.
pub fn compress(data: &[u8]) -> Result<Option<Vec<u8>>> {
    let mut handle = std::ptr::null_mut();
    // SAFETY: the handle is owned right away; the buffer sizes are those of the slices.
    unsafe {
        CreateCompressor(ALGORITHM, std::ptr::null(), &mut handle).ok()?;
        let handle = Handle(handle, CloseCompressor);
        let mut buffer = Vec::new();
        buffer.try_reserve_exact(data.len()).map_err(|_| crate::CaptureError::OutOfMemory)?;
        let mut written = 0;
        let target: *mut u8 = buffer.as_mut_ptr();
        if !Compress(handle.0, data.as_ptr().cast(), data.len(), target.cast(), data.len(), &mut written).as_bool() {
            // Most likely the result is larger than the data.
            return Ok(None);
        }
        // `written` bytes were initialized. Copied, because the buffer is much larger than its content.
        Ok(Some(std::slice::from_raw_parts(target, written.min(data.len())).to_vec()))
    }
}

/// Fills `target`, which must have the size of the original data.
pub fn decompress(packed: &[u8], target: &mut [u8]) -> Result<()> {
    let mut handle = std::ptr::null_mut();
    // SAFETY: as in `compress`.
    unsafe {
        CreateDecompressor(ALGORITHM, std::ptr::null(), &mut handle).ok()?;
        let handle = Handle(handle, CloseDecompressor);
        let mut written = 0;
        Decompress(
            handle.0,
            packed.as_ptr().cast(),
            packed.len(),
            target.as_mut_ptr().cast(),
            target.len(),
            &mut written,
        )
        .ok()?;
        if written != target.len() {
            return Err(Error::from_hresult(windows::Win32::Foundation::E_UNEXPECTED).into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_refuses_noise() {
        let data: Vec<u8> = (0..400_000u32).map(|i| if i % 97 < 60 { 255 } else { (i / 97) as u8 }).collect();
        let packed = compress(&data).unwrap().unwrap();
        assert!(packed.len() < data.len() / 4);
        let mut back = vec![0; data.len()];
        decompress(&packed, &mut back).unwrap();
        assert!(back == data);
        assert!(decompress(&packed[..100], &mut back).is_err());

        let mut state = 1u32;
        let noise: Vec<u8> = (0..100_000)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 24) as u8
            })
            .collect();
        assert!(compress(&noise).unwrap().is_none());
    }
}
