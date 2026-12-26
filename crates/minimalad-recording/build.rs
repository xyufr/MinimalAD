//! Compiles the shaders with the compiler that is part of Windows, so the app does not have to load it.

use std::ffi::{CString, c_char, c_void};
use std::path::PathBuf;

#[link(name = "d3dcompiler_47", kind = "raw-dylib")]
unsafe extern "system" {
    fn D3DCompile(
        source: *const c_void,
        length: usize,
        name: *const c_char,
        defines: *const c_void,
        include: *const c_void,
        entry: *const c_char,
        target: *const c_char,
        flags: u32,
        effect_flags: u32,
        code: *mut *mut Blob,
        errors: *mut *mut Blob,
    ) -> i32;
}

/// ID3DBlob.
#[repr(C)]
struct Blob {
    vtable: *const BlobVtable,
}

#[repr(C)]
struct BlobVtable {
    query_interface: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(*mut Blob) -> u32,
    pointer: unsafe extern "system" fn(*mut Blob) -> *const u8,
    size: unsafe extern "system" fn(*mut Blob) -> usize,
}

/// Copies the content of a blob and releases it.
fn take(blob: *mut Blob) -> Vec<u8> {
    if blob.is_null() {
        return Vec::new();
    }
    // SAFETY: D3DCompile returned this ID3DBlob, and it is released once, after its content was copied.
    unsafe {
        let vtable = &*(*blob).vtable;
        let bytes = std::slice::from_raw_parts((vtable.pointer)(blob), (vtable.size)(blob)).to_vec();
        (vtable.release)(blob);
        bytes
    }
}

fn main() {
    const OPTIMIZE: u32 = 1 << 15;
    let file = "shaders/recording.hlsl";
    println!("cargo:rerun-if-changed={file}");
    println!("cargo:rerun-if-changed=build.rs");
    let source = std::fs::read(file).expect("shader source");
    let output = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    for (entry, target) in
        [("fullscreen", "vs_4_0"), ("overlay", "ps_4_0"), ("turn", "ps_4_0"), ("luma", "ps_4_0"), ("chroma", "ps_4_0")]
    {
        let (name, entry_text, target) =
            (CString::new(file).unwrap(), CString::new(entry).unwrap(), CString::new(target).unwrap());
        let (mut code, mut errors) = (std::ptr::null_mut(), std::ptr::null_mut());
        // SAFETY: the source carries its length, the strings are null-terminated, and both outputs are valid.
        let result = unsafe {
            D3DCompile(
                source.as_ptr().cast(),
                source.len(),
                name.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                entry_text.as_ptr(),
                target.as_ptr(),
                OPTIMIZE,
                0,
                &mut code,
                &mut errors,
            )
        };
        let errors = take(errors);
        assert!(result >= 0, "{entry}: {}", String::from_utf8_lossy(&errors));
        std::fs::write(output.join(format!("{entry}.cso")), take(code)).expect("write shader");
    }
}
