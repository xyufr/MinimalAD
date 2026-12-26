use std::env;
use std::fs;
use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=embedded/MinimalAD.Service.exe");
    let out_dir = env::var("OUT_DIR").unwrap();
    let dest = Path::new(&out_dir).join("embedded_service.rs");
    let payload = Path::new("embedded/MinimalAD.Service.exe");
    let code = if payload.is_file() {
        let abs = fs::canonicalize(payload).unwrap();
        format!(
            "pub const EMBEDDED_SERVICE_EXE: Option<&[u8]> = Some(include_bytes!(r\"{}\"));\n",
            abs.display()
        )
    } else {
        "pub const EMBEDDED_SERVICE_EXE: Option<&[u8]> = None;\n".to_string()
    };
    fs::write(dest, code).unwrap();
}
