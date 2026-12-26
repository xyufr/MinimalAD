//! Reads all files of a folder with the built-in engine, one after the other and without the cache. Changes nothing.
//! `scan_bench <signature folder> <folder> [runs]`

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use minimalad_antivirus::engine::BuiltinEngine;
use minimalad_antivirus::models::ScanVerdict;
use minimalad_antivirus::signatures::SignatureDatabase;

fn collect(folder: &Path, files: &mut Vec<PathBuf>, bytes: &mut u64) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        match entry.metadata() {
            Ok(info) if info.is_dir() => collect(&entry.path(), files, bytes),
            Ok(info) if info.is_file() => {
                *bytes += info.len();
                files.push(entry.path());
            }
            _ => {}
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [signatures, folder, rest @ ..] = args.as_slice() else { panic!("see the first lines of the source") };
    let engine = BuiltinEngine::new(SignatureDatabase::load_from_directory(Path::new(signatures)));
    let (mut files, mut bytes) = (Vec::new(), 0);
    collect(Path::new(folder), &mut files, &mut bytes);
    for _ in 0..rest.first().map_or(5, |r| r.parse().expect("runs")) {
        let start = Instant::now();
        let results = files.iter().map(|file| engine.scan_file(file, None, &AtomicBool::new(false)));
        let clean = results.filter(|r| matches!(r.verdict, ScanVerdict::Clean)).count();
        let seconds = start.elapsed().as_secs_f64();
        println!("{:.3} s, {} files, {clean} clean, {:.0} MB/s", seconds, files.len(), bytes as f64 / 1e6 / seconds);
    }
}
