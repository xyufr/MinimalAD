use crate::reader::{DirEntryInfo, DirectoryReader};
use crate::store::{DiskScanIssue, DiskScanTree, ROOT_NODE};
use minimalad_win32::{from_wide, to_wide};
use parking_lot::{Condvar, Mutex};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDriveStringsW, GetVolumeInformationW,
};
use windows_core::PCWSTR;

const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const DRIVE_REMOTE: u32 = 4;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskVolume {
    pub root_path: String,
    pub label: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub used_bytes: u64,
    pub used_percent: f64,
    pub is_removable: bool,
    pub is_network: bool,
}

#[derive(Debug, Clone)]
pub struct DiskScanProgress {
    pub current_path: String,
    pub files: u64,
    pub folders: u64,
    pub allocated: u64,
}

#[derive(Default)]
pub struct ScanControl {
    pub paused: AtomicBool,
    pub cancelled: AtomicBool,
}

impl ScanControl {
    pub fn pause(&self) {
        self.paused.store(true, Ordering::SeqCst);
    }
    pub fn resume(&self) {
        self.paused.store(false, Ordering::SeqCst);
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.paused.store(false, Ordering::SeqCst);
    }
}

pub fn list_volumes() -> Vec<DiskVolume> {
    let mut buf = vec![0u16; 512];
    let len = unsafe { GetLogicalDriveStringsW(Some(&mut buf)) } as usize;
    if len == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut start = 0;
    while start < len {
        let Some(rel_end) = buf[start..len].iter().position(|&c| c == 0) else {
            break;
        };
        if rel_end == 0 {
            break;
        }
        let root_slice = &buf[start..start + rel_end];
        let root = String::from_utf16_lossy(root_slice);
        start += rel_end + 1;

        let wide = to_wide(&root);
        let dtype = unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) };
        if !matches!(dtype, DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_REMOTE) {
            continue;
        }
        let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
        if unsafe {
            GetDiskFreeSpaceExW(
                PCWSTR(wide.as_ptr()),
                Some(&mut avail),
                Some(&mut total),
                Some(&mut free),
            )
        }
        .is_err()
            || total == 0
        {
            continue;
        }

        let mut vol_name = [0u16; 128];
        let _ = unsafe {
            GetVolumeInformationW(
                PCWSTR(wide.as_ptr()),
                Some(&mut vol_name),
                None,
                None,
                None,
                None,
            )
        };
        let label = from_wide(&vol_name);
        let used = total.saturating_sub(free);
        let pct = (used as f64 / total as f64 * 100.0).clamp(0.0, 100.0);
        out.push(DiskVolume {
            root_path: root,
            label,
            total_bytes: total,
            free_bytes: free,
            used_bytes: used,
            used_percent: pct,
            is_removable: dtype == DRIVE_REMOVABLE,
            is_network: dtype == DRIVE_REMOTE,
        });
    }
    out
}

fn optimal_worker_count(root_path: &str) -> usize {
    let cpus = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let root = if root_path.len() >= 3 && root_path.as_bytes()[1] == b':' {
        format!("{}\\", &root_path[..2])
    } else {
        root_path.to_string()
    };
    let wide = to_wide(&root);
    let dtype = unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) };
    match dtype {
        DRIVE_REMOTE => 2,
        DRIVE_REMOVABLE => cpus.clamp(2, 4),
        _ => cpus.clamp(4, 8),
    }
}

struct SharedState {
    pending: Vec<(u32, String)>,
    active_workers: usize,
    done: bool,
}

/// Bounded parallel Windows disk usage scanner with hard-link dedup and Pause/Cancel support.
pub struct DiskUsageScanner;

impl DiskUsageScanner {
    pub fn scan<F>(
        root_path: &str,
        control: Arc<ScanControl>,
        on_progress: Option<Arc<F>>,
    ) -> DiskScanTree
    where
        F: Fn(DiskScanProgress) + Send + Sync + 'static,
    {
        let started = Instant::now();
        let norm_root = root_path.trim().replace('/', "\\");
        let tree = Arc::new(Mutex::new(DiskScanTree::new(norm_root.clone())));
        let seen_file_ids = Arc::new(Mutex::new(HashSet::<i64>::with_capacity(16_384)));

        let shared = Arc::new((
            Mutex::new(SharedState {
                pending: vec![(ROOT_NODE, norm_root)],
                active_workers: 0,
                done: false,
            }),
            Condvar::new(),
        ));

        let files_counter = Arc::new(AtomicU64::new(0));
        let folders_counter = Arc::new(AtomicU64::new(0));
        let alloc_counter = Arc::new(AtomicU64::new(0));
        let last_report = Arc::new(Mutex::new(Instant::now()));

        let workers = optimal_worker_count(root_path);
        let mut handles = Vec::with_capacity(workers);

        for idx in 0..workers {
            let tree = Arc::clone(&tree);
            let seen = Arc::clone(&seen_file_ids);
            let shared = Arc::clone(&shared);
            let control = Arc::clone(&control);
            let files_c = Arc::clone(&files_counter);
            let folders_c = Arc::clone(&folders_counter);
            let alloc_c = Arc::clone(&alloc_counter);
            let last_rep = Arc::clone(&last_report);
            let progress_cb = on_progress.clone();

            let h = thread::Builder::new()
                .name(format!("mad-disk-{idx}"))
                .spawn(move || {
                    let mut reader = DirectoryReader::new();
                    let mut entries: Vec<DirEntryInfo> = Vec::with_capacity(128);
                    let mut local_next_dirs: Vec<(u32, String)> = Vec::with_capacity(32);

                    loop {
                        while control.paused.load(Ordering::Relaxed)
                            && !control.cancelled.load(Ordering::Relaxed)
                        {
                            thread::sleep(Duration::from_millis(50));
                        }
                        if control.cancelled.load(Ordering::Relaxed) {
                            let (lock, cv) = &*shared;
                            let mut st = lock.lock();
                            st.done = true;
                            cv.notify_all();
                            break;
                        }

                        // Pop next directory from work stack
                        let work = {
                            let (lock, cv) = &*shared;
                            let mut st = lock.lock();
                            loop {
                                if control.cancelled.load(Ordering::Relaxed) || st.done {
                                    break None;
                                }
                                if let Some(item) = st.pending.pop() {
                                    st.active_workers += 1;
                                    break Some(item);
                                }
                                if st.active_workers == 0 {
                                    st.done = true;
                                    cv.notify_all();
                                    break None;
                                }
                                cv.wait(&mut st);
                            }
                        };

                        let Some((parent_id, dir_path)) = work else {
                            break;
                        };

                        let follow = parent_id == ROOT_NODE;
                        let read_res = reader.read_directory(&dir_path, follow, &mut entries);
                        local_next_dirs.clear();

                        match read_res {
                            Ok(()) => {
                                let mut t = tree.lock();
                                let mut seen_g = seen.lock();
                                let mut f_add = 0u64;
                                let mut d_add = 0u64;
                                let mut a_add = 0u64;
                                let trimmed_dir = dir_path.trim_end_matches('\\');

                                for e in &entries {
                                    let (mut size, mut alloc) = (e.size, e.allocated);
                                    if !e.is_folder
                                        && e.file_id != 0
                                        && e.file_id != -1
                                        && !seen_g.insert(e.file_id)
                                    {
                                        // Hard link already counted
                                        size = 0;
                                        alloc = 0;
                                    }
                                    let id = t.push_node(
                                        parent_id,
                                        &e.name,
                                        size,
                                        alloc,
                                        e.modified_filetime,
                                        e.is_folder,
                                        e.is_link,
                                    );
                                    if e.is_folder {
                                        d_add += 1;
                                        if !e.is_link {
                                            local_next_dirs
                                                .push((id, format!("{trimmed_dir}\\{}", e.name)));
                                        }
                                    } else {
                                        f_add += 1;
                                        a_add += alloc;
                                    }
                                }
                                drop(seen_g);
                                drop(t);

                                let tf = files_c.fetch_add(f_add, Ordering::Relaxed) + f_add;
                                let td = folders_c.fetch_add(d_add, Ordering::Relaxed) + d_add;
                                let ta = alloc_c.fetch_add(a_add, Ordering::Relaxed) + a_add;

                                if let Some(cb) = &progress_cb {
                                    let mut lr = last_rep.lock();
                                    if lr.elapsed().as_millis() >= 150 {
                                        *lr = Instant::now();
                                        drop(lr);
                                        cb(DiskScanProgress {
                                            current_path: dir_path.clone(),
                                            files: tf,
                                            folders: td,
                                            allocated: ta,
                                        });
                                    }
                                }
                            }
                            Err(code) => {
                                // Ignore transient NotFound for non-root entries
                                if parent_id == ROOT_NODE || !matches!(code, 2 | 3) {
                                    let mut t = tree.lock();
                                    t.total_issue_count += 1;
                                    if t.issues.len() < 500 {
                                        t.issues.push(DiskScanIssue {
                                            path: dir_path.clone(),
                                            message: format!("Win32 error {code}"),
                                        });
                                    }
                                }
                            }
                        }

                        // Push discovered subdirectories and decrement active workers
                        {
                            let (lock, cv) = &*shared;
                            let mut st = lock.lock();
                            st.active_workers -= 1;
                            if !local_next_dirs.is_empty()
                                && !control.cancelled.load(Ordering::Relaxed)
                            {
                                st.pending.append(&mut local_next_dirs);
                                cv.notify_all();
                            } else if st.pending.is_empty() && st.active_workers == 0 {
                                st.done = true;
                                cv.notify_all();
                            }
                        }
                    }
                })
                .expect("spawn disk scanner worker");
            handles.push(h);
        }

        for h in handles {
            let _ = h.join();
        }

        let mut final_tree = Arc::try_unwrap(tree)
            .ok()
            .expect("unique tree ownership")
            .into_inner();
        final_tree.was_cancelled = control.cancelled.load(Ordering::Relaxed);
        final_tree.aggregate_totals();
        final_tree.elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        final_tree
    }
}
