//! The self-checks of the setup program of the C# version.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use minimalad_antivirus::ScanVerdict;
use minimalad_antivirus::engine::BuiltinEngine;
use minimalad_antivirus::signatures::SignatureDatabase;

use crate::Failure;
use crate::options::Options;

pub fn audit(options: &Options) -> Result<(), Failure> {
    let report = minimalad_antivirus::wsc::inspect();
    println!("{}", serde_json::to_string_pretty(&report)?);
    options.json.as_ref().map_or(Ok(()), |path| crate::report::write_json(path, &report))
}

pub fn eicar(_: &Options) -> Result<(), Failure> {
    let program = std::env::current_exe()?;
    let folders = [
        program.parent().map(|p| p.join("signatures")),
        Some(PathBuf::from("signatures")),
        Some(minimalad_core::paths::signatures_dir(&minimalad_core::paths::data_root())),
    ];
    let folder = folders.into_iter().flatten().find(|f| f.is_dir()).ok_or("There is no signatures folder.")?;
    let engine = BuiltinEngine::new(SignatureDatabase::load_from_directory(&folder));
    let info = engine.database().info();
    println!("Signatures: v{}, {} from {}", info.database_version, info.total_signatures(), folder.display());

    // In two parts, so that no scanner takes this program for the test file.
    let file = [r"X5O!P%@AP[4\PZX54(P^)7CC)7}", "$EICAR-STANDARD-ANTIVIRUS-TEST-FILE!$H+H*"].concat();
    let result = engine.scan_reader(&mut file.as_bytes(), "eicar.com", &AtomicBool::new(false));
    println!("Verdict: {:?}\nThreat: {}", result.verdict, result.threat_name.as_deref().unwrap_or("-"));
    if result.verdict == ScanVerdict::MalwareDetected { Ok(()) } else { Err("The test file was not found.".into()) }
}
