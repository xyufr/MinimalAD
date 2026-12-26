//! Packs the service into the program and adds icon, version and manifest.

use std::path::PathBuf;
use std::{env, fs};

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("set by cargo"));

    // scripts/build.ps1 builds the service first and sets this. Without it the program cannot install the service.
    println!("cargo:rerun-if-env-changed=MINIMALAD_SERVICE_EXE");
    let service = match env::var_os("MINIMALAD_SERVICE_EXE").filter(|p| !p.is_empty()) {
        Some(path) => {
            println!("cargo:rerun-if-changed={}", path.to_string_lossy());
            fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.to_string_lossy()))
        }
        None => Vec::new(),
    };
    fs::write(out.join("service.bin"), service).expect("OUT_DIR is writable");

    // Libraries are only loaded from the Windows folder, never from the download folder this file may lie in.
    println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");

    println!("cargo:rerun-if-changed=../../assets/icons/app.ico");
    println!("cargo:rerun-if-changed=app.manifest");
    winresource::WindowsResource::new()
        .set_icon("../../assets/icons/app.ico")
        .set_manifest_file("app.manifest")
        .set("ProductName", "MinimalAD")
        .set("FileDescription", "MinimalAD")
        .set("CompanyName", "MinimalAD")
        .set("OriginalFilename", "MinimalAD.exe")
        .compile()
        .expect("the resource compiler of the Windows SDK is installed");
}
