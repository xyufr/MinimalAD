//! Scans folders and prints the time and the totals. Only reads.
//!
//! `scan [--check] [--runs N] [--threads N] <folder>...`: `--check` measures again through the standard library and
//! compares.

use std::collections::HashSet;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use minimalad_disk::{ROOT, ScanControl, drive_kind, scan, scan_with};
use minimalad_win32::process::own_memory;
use windows::Win32::Foundation::{FILETIME, HANDLE};
use windows::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, GetCompressedFileSizeW, GetFileInformationByHandle,
};
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
use windows::core::PCWSTR;

fn main() {
    let (mut check, mut runs, mut threads, mut folders) = (false, 1, None, Vec::new());
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        let mut number = || args.next().and_then(|n| n.to_str()?.parse::<usize>().ok()).unwrap_or(1);
        match arg.to_str() {
            Some("--check") => check = true,
            Some("--runs") => runs = number(),
            Some("--threads") => threads = Some(number()),
            _ => folders.push(PathBuf::from(arg)),
        }
    }
    for folder in folders {
        println!("{} ({:?})", folder.display(), drive_kind(&folder));
        for run in 0..runs {
            let before = own_memory().private_bytes;
            let cpu = cpu_seconds();
            let control = ScanControl::new();
            let result = match threads {
                Some(threads) => scan_with(&folder, &control, None, threads),
                None => scan(&folder, &control, None),
            };
            let tree = match result {
                Ok(tree) => tree,
                Err(error) => {
                    println!("  failed: {error}");
                    break;
                }
            };
            let root = tree.node(ROOT);
            let nodes = f64::from(root.files + root.folders);
            println!(
                "  {:.3} s, CPU {:.2} s: {} files, {} folders, size {}, allocated {}, {} unreadable; {:.1} MB, {:.1} bytes per item, process +{:.1} MB",
                tree.duration().as_secs_f64(),
                cpu_seconds() - cpu,
                root.files,
                root.folders,
                root.size,
                root.allocated,
                tree.issue_count(),
                tree.memory_bytes() as f64 / 1048576.0,
                tree.memory_bytes() as f64 / nodes,
                (own_memory().private_bytes as f64 - before as f64) / 1048576.0,
            );
            if run + 1 == runs {
                let start = Instant::now();
                let types = tree.file_types(ROOT);
                let types_time = start.elapsed();
                let largest = tree.largest_files(ROOT, None, "", 250);
                let largest_time = start.elapsed() - types_time;
                let mask = tree.search("read");
                let search_time = start.elapsed() - types_time - largest_time;
                println!(
                    "  {} types {types_time:.1?}, largest files {largest_time:.1?}, search {search_time:.1?}",
                    types.len()
                );
                for file in largest.iter().take(3) {
                    println!("    {} {}", tree.allocated(*file), tree.path_of(*file).display());
                }
                drop(mask);
                if check {
                    let start = Instant::now();
                    let mut walk = Walk::default();
                    walk.folder(tree.root_path());
                    println!(
                        "  check in {:.1?}: {} files, {} folders, size {}, allocated {}, {} unreadable",
                        start.elapsed(),
                        walk.files,
                        walk.folders,
                        walk.size,
                        walk.allocated,
                        walk.unreadable
                    );
                }
            }
        }
    }
}

/// Processor time of this process, which other programs disturb less than the time on the clock.
fn cpu_seconds() -> f64 {
    let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: the pseudo handle is always valid and the outputs live until the call returns.
    let read = unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user) };
    if read.is_err() {
        return 0.0;
    }
    let ticks = |t: FILETIME| f64::from(t.dwHighDateTime) * 4_294_967_296.0 + f64::from(t.dwLowDateTime);
    (ticks(kernel) + ticks(user)) / 1e7
}

/// The same rules, but one file after the other, each opened for its own numbers.
#[derive(Default)]
struct Walk {
    seen: HashSet<u64>,
    files: u64,
    folders: u64,
    size: u64,
    allocated: u64,
    unreadable: u64,
}

impl Walk {
    fn folder(&mut self, path: &Path) {
        self.folders += 1;
        let long = PathBuf::from(format!(r"\\?\{}", path.display()));
        let Ok(entries) = std::fs::read_dir(&long) else {
            self.unreadable += 1;
            return;
        };
        for entry in entries.flatten() {
            let (Ok(kind), Ok(metadata)) = (entry.file_type(), entry.metadata()) else { continue };
            if kind.is_symlink() {
                if metadata.file_attributes() & 0x10 != 0 { self.folders += 1 } else { self.files += 1 }
            } else if kind.is_dir() {
                self.folder(&path.join(entry.file_name()));
            } else {
                self.files += 1;
                self.file(&entry.path(), metadata.file_size());
            }
        }
    }

    fn file(&mut self, path: &Path, listed_size: u64) {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        let wide = minimalad_win32::wide(path);
        let mut size = listed_size;
        if let Ok(file) = std::fs::OpenOptions::new().access_mode(0).open(path) {
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            // SAFETY: the handle is open and the output lives until the call returns.
            if unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }.is_ok() {
                if !self.seen.insert(u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow)) {
                    return;
                }
                size = u64::from(info.nFileSizeHigh) << 32 | u64::from(info.nFileSizeLow);
            }
        }
        let mut high = 0;
        // SAFETY: the path is null-terminated.
        let low = unsafe { GetCompressedFileSizeW(PCWSTR(wide.as_ptr()), Some(&mut high)) };
        self.size += size;
        self.allocated += if low == u32::MAX { 0 } else { u64::from(high) << 32 | u64::from(low) };
    }
}
