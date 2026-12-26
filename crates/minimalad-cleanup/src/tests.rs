//! Everything is deleted inside a folder made for the test. The real categories are only looked at, never cleaned.

use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, SystemTime};

use minimalad_core::time::Ticks;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Storage::FileSystem::*;
use windows::core::PCWSTR;

use crate::cleaner::{complete, receive, serve};
use crate::file::{FileOutcome, Mode, delete, delete_empty_folder};
use crate::pipe::Pipe;
use crate::*;

const DAY: Duration = Duration::from_secs(24 * 3600);
const CATEGORY: CleanupCategory = CleanupCategory::UserTemp;

struct TestFolder {
    base: PathBuf,
    root: PathBuf,
    outside: PathBuf,
}

impl TestFolder {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("minimalad-cleanup-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let base = std::env::temp_dir().join(name);
        let (root, outside) = (base.join("root"), base.join("outside"));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir(&outside).unwrap();
        Self { base, root, outside }
    }

    fn root(&self) -> CleanupRoot {
        CleanupRoot::new(self.root.clone(), DAY)
    }

    /// Makes the folders under the root old. Adding a file makes its folder new again, so this comes last.
    fn age_folders(&self) {
        let mut pending = vec![self.root.clone()];
        while let Some(folder) = pending.pop() {
            for entry in std::fs::read_dir(long(&folder)).unwrap().flatten() {
                if entry.file_type().unwrap().is_dir() {
                    set_age(&entry.path(), 72, 72);
                    pending.push(folder.join(entry.file_name()));
                }
            }
        }
    }

    fn run(&self, delete: bool) -> CleanupResult {
        run_root(delete, &self.root())
    }
}

impl Drop for TestFolder {
    fn drop(&mut self) {
        // Links are removed, not followed.
        let removed = std::fs::remove_dir_all(long(&self.base));
        if !std::thread::panicking() {
            removed.unwrap();
        }
    }
}

fn long(path: &Path) -> PathBuf {
    let text = path.to_str().unwrap();
    if text.starts_with(r"\\?\") { path.into() } else { format!(r"\\?\{text}").into() }
}

fn hours_ago(hours: u64) -> FILETIME {
    let time = Ticks::from_system(SystemTime::now() - Duration::from_secs(hours * 3600));
    let time = (time.0 - Ticks::from_filetime(0).0) as u64;
    FILETIME { dwLowDateTime: time as u32, dwHighDateTime: (time >> 32) as u32 }
}

fn set_age(path: &Path, created: u64, written: u64) {
    use std::os::windows::io::AsRawHandle;
    let file = std::fs::OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(long(path))
        .unwrap();
    let handle = windows::Win32::Foundation::HANDLE(file.as_raw_handle());
    // SAFETY: the handle is open and the times live until the call returns.
    unsafe { SetFileTime(handle, Some(&hours_ago(created)), None, Some(&hours_ago(written))) }.unwrap();
}

fn file(path: PathBuf, size: usize, age_hours: u64) -> PathBuf {
    std::fs::create_dir_all(long(path.parent().unwrap())).unwrap();
    std::fs::write(long(&path), vec![0; size]).unwrap();
    set_age(&path, age_hours, age_hours);
    path
}

fn junction(link: &Path, target: &Path) {
    let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(link).arg(target).output().unwrap();
    assert!(made.status.success());
}

fn run_root(delete: bool, root: &CleanupRoot) -> CleanupResult {
    let cancel = AtomicBool::new(false);
    CleanupRun::new(CATEGORY, delete, Ticks::now(), &mut |_| {}, &cancel).execute(std::slice::from_ref(root))
}

fn nothing() -> CleanupResult {
    CleanupResult::new(CATEGORY, CleanupStatus::Done)
}

fn open_sharing_all(path: &Path) -> std::fs::File {
    std::fs::OpenOptions::new().read(true).share_mode(7).open(path).unwrap()
}

#[test]
fn scan_counts_old_files_and_changes_nothing() {
    let test = TestFolder::new();
    let single = file(test.root.join("a.tmp"), 100, 72);
    let nested = file(test.root.join(r"app\sub\b.tmp"), 50, 72);
    file(test.root.join("new.tmp"), 10, 1);
    test.age_folders();
    assert_eq!(test.run(false), CleanupResult { files: 2, bytes: 150, recent: 1, ..nothing() });
    assert!(single.exists() && nested.exists());
}

#[test]
fn clean_deletes_old_files_and_their_folders_but_not_the_root() {
    let test = TestFolder::new();
    file(test.root.join("a.tmp"), 100, 72);
    file(test.root.join(r"app\sub\b.tmp"), 50, 72);
    file(test.root.join(format!(r"app\{}\{}.tmp", "x".repeat(200), "y".repeat(200))), 7, 72);
    test.age_folders();
    assert_eq!(test.run(true), CleanupResult { files: 3, bytes: 157, ..nothing() });
    assert_eq!(std::fs::read_dir(&test.root).unwrap().count(), 0);
}

#[test]
fn clean_keeps_recent_files_and_everything_in_the_same_folder() {
    let test = TestFolder::new();
    let old = file(test.root.join(r"app\old.tmp"), 10, 72);
    file(test.root.join(r"app\sub\new.tmp"), 10, 1);
    // Copied today from an old archive: only the creation time tells.
    let copied = file(test.root.join("copied.tmp"), 10, 72);
    set_age(&copied, 0, 72);
    test.age_folders();
    assert_eq!(test.run(true), CleanupResult { recent: 3, ..nothing() });
    assert!(old.exists() && copied.exists());
}

#[test]
fn clean_leaves_empty_folders_and_the_low_integrity_folder() {
    let test = TestFolder::new();
    let empty = test.root.join("empty");
    std::fs::create_dir(&empty).unwrap();
    let low = file(test.root.join(r"Low\a.tmp"), 10, 72);
    test.age_folders();
    assert_eq!(test.run(true), nothing());
    assert!(empty.exists() && low.exists());
}

#[test]
fn clean_keeps_open_files_and_everything_in_the_same_folder() {
    let test = TestFolder::new();
    let open = file(test.root.join(r"app\z-open.tmp"), 10, 72);
    let neighbour = file(test.root.join(r"app\a.tmp"), 10, 72);
    let single = file(test.root.join("single.tmp"), 10, 72);
    file(test.root.join("free.tmp"), 5, 72);
    test.age_folders();
    // Sharing everything, which would let a plain delete succeed.
    let handles = [open_sharing_all(&open), open_sharing_all(&single)];
    assert_eq!(test.run(true), CleanupResult { files: 1, bytes: 5, in_use: 3, ..nothing() });
    assert!(open.exists() && neighbour.exists() && single.exists());
    drop(handles);
}

#[test]
fn clean_keeps_the_folder_of_a_loaded_library() {
    use windows::Win32::Foundation::FreeLibrary;
    use windows::Win32::System::LibraryLoader::LoadLibraryW;
    let test = TestFolder::new();
    let library = test.root.join(r"app\copy.dll");
    std::fs::create_dir(library.parent().unwrap()).unwrap();
    let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\version.dll");
    std::fs::copy(system, &library).unwrap();
    set_age(&library, 72, 72);
    let data = file(test.root.join(r"app\a.dat"), 10, 72);
    test.age_folders();
    let name = minimalad_win32::wide(&library);
    // SAFETY: a copy of a Windows library, freed below.
    let module = unsafe { LoadLibraryW(PCWSTR(name.as_ptr())) }.unwrap();
    let result = test.run(true);
    // SAFETY: loaded above and no longer used.
    unsafe { FreeLibrary(module) }.unwrap();
    assert_eq!(result, CleanupResult { in_use: 2, ..nothing() });
    assert!(library.exists() && data.exists());
}

#[test]
fn clean_never_follows_junctions() {
    let test = TestFolder::new();
    let safe = file(test.outside.join("keep.txt"), 10, 72);
    file(test.root.join(r"app\a.tmp"), 10, 72);
    let links = [test.root.join("link"), test.root.join(r"app\link")];
    links.iter().for_each(|l| junction(l, &test.outside));
    test.age_folders();
    assert_eq!(test.run(true), CleanupResult { files: 1, bytes: 10, links: 2, ..nothing() });
    assert!(safe.exists() && links.iter().all(|l| l.exists()));
}

#[test]
fn clean_touches_nothing_when_the_root_is_or_leads_through_a_link() {
    let test = TestFolder::new();
    let safe = file(test.outside.join(r"sub\keep.txt"), 10, 72);
    let link = test.base.join("link");
    junction(&link, &test.outside);
    for path in [link.clone(), link.join("sub")] {
        assert_eq!(run_root(true, &CleanupRoot::new(path, DAY)), CleanupResult { links: 1, ..nothing() });
    }
    // Not resolved, so it cannot lead out of a root either.
    let dots = format!(r"{}\..\outside", test.root.display()).into();
    assert_eq!(run_root(true, &CleanupRoot::new(dots, DAY)).files, 0);
    assert!(safe.exists());
}

#[test]
fn clean_refuses_a_file_when_its_folder_is_replaced_by_a_link_after_the_listing() {
    let test = TestFolder::new();
    let safe = file(test.outside.join("a.tmp"), 10, 72);
    let folder = test.root.join("app");
    for name in ["a.tmp", "b.tmp", "c.tmp"] {
        file(folder.join(name), 10, 72);
    }
    test.age_folders();

    // The first check comes after listing the root, the later ones while its files are handled.
    let mut swapped = false;
    let mut swap = |_: &CleanupResult| {
        if !swapped {
            swapped = true;
            std::fs::rename(&folder, test.base.join("moved")).unwrap();
            junction(&folder, &test.outside);
        }
    };
    let cancel = AtomicBool::new(false);
    let run = CleanupRun::new(CATEGORY, true, Ticks::now(), &mut swap, &cancel);
    std::thread::sleep(Duration::from_millis(250));
    let result = run.execute(&[test.root()]);

    assert!(swapped);
    assert_eq!(result.files, 0);
    assert!(safe.exists());
    assert_eq!(std::fs::read_dir(test.base.join("moved")).unwrap().count(), 3);
}

#[test]
fn deleting_through_a_linked_folder_is_refused() {
    let test = TestFolder::new();
    let safe = file(test.outside.join("a.tmp"), 10, 72);
    let link = test.root.join("app");
    junction(&link, &test.outside);
    assert_eq!(delete(&link.join("a.tmp"), i64::MAX, Mode::Commit), Err(FileOutcome::Link));
    delete_empty_folder(&link);
    assert!(safe.exists() && link.exists());
}

#[test]
fn a_hard_link_keeps_the_other_name_and_frees_no_space() {
    let test = TestFolder::new();
    let safe = file(test.outside.join("keep.bin"), 500, 72);
    std::fs::hard_link(&safe, test.root.join("a.tmp")).unwrap();
    assert_eq!(test.run(true), CleanupResult { files: 1, ..nothing() });
    assert_eq!(std::fs::metadata(safe).unwrap().len(), 500);
}

#[test]
fn clean_keeps_read_only_files() {
    let test = TestFolder::new();
    let path = file(test.root.join("a.tmp"), 10, 72);
    let mut permissions = std::fs::metadata(&path).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&path, permissions).unwrap();
    assert_eq!(test.run(true), CleanupResult { denied: 1, ..nothing() });
    assert!(std::fs::metadata(&path).unwrap().permissions().readonly());
}

#[test]
fn a_pattern_takes_only_matching_files_directly_in_the_folder() {
    let test = TestFolder::new();
    file(test.root.join("thumbcache_96.db"), 20, 0);
    let icons = file(test.root.join("iconcache_96.db"), 10, 72);
    let nested = file(test.root.join(r"sub\thumbcache_96.db"), 10, 72);
    let root = CleanupRoot {
        minimum_age: Duration::ZERO,
        pattern: "thumbcache_*.db",
        subfolders: false,
        keep_together: false,
        ..test.root()
    };
    assert_eq!(run_root(true, &root), CleanupResult { files: 1, bytes: 20, ..nothing() });
    assert!(icons.exists() && nested.exists());
}

#[test]
fn without_keeping_together_each_file_is_judged_and_the_folders_stay() {
    let test = TestFolder::new();
    file(test.root.join(r"WATCHDOG\old.dmp"), 20, 72);
    file(test.root.join(r"WATCHDOG\new.dmp"), 10, 1);
    let note = file(test.root.join(r"WATCHDOG\note.txt"), 10, 72);
    file(test.root.join(r"OTHER\old.dmp"), 5, 72);
    let root = CleanupRoot { pattern: "*.dmp", keep_together: false, ..test.root() };
    assert_eq!(run_root(true, &root), CleanupResult { files: 2, bytes: 25, recent: 1, ..nothing() });
    assert!(note.exists() && test.root.join("OTHER").exists());
}

#[test]
fn clean_can_be_cancelled_and_a_missing_folder_is_no_error() {
    let test = TestFolder::new();
    let path = file(test.root.join("a.tmp"), 10, 72);
    let cancel = AtomicBool::new(true);
    let result = CleanupRun::new(CATEGORY, true, Ticks::now(), &mut |_| {}, &cancel).execute(&[test.root()]);
    assert_eq!(result.status, CleanupStatus::Cancelled);
    assert!(path.exists());
    assert_eq!(run_root(true, &CleanupRoot::new(test.base.join("none"), DAY)), nothing());
}

#[test]
fn the_catalog_uses_only_known_folders() {
    let variable = |name: &str| PathBuf::from(std::env::var_os(name).unwrap());
    let (local, windows) = (variable("LOCALAPPDATA"), variable("SystemRoot"));
    let reports = variable("ProgramData").join(r"Microsoft\Windows\WER");
    let same = |a: &Path, b: &Path| a.to_str().unwrap().eq_ignore_ascii_case(b.to_str().unwrap());
    let inside = |path: &Path, folder: &Path| path.ancestors().skip(1).any(|a| same(a, folder));
    assert!(same(&roots(CleanupCategory::UserTemp).unwrap()[0].path, &local.join("Temp")));
    for category in CleanupCategory::ALL {
        assert_eq!(CleanupCategory::from_id(category.id()), Some(category));
        for root in roots(category).unwrap() {
            let per_user = inside(&root.path, &local);
            assert_eq!(per_user, !category.needs_admin());
            let only_dump = root.pattern == "MEMORY.DMP" && !root.subfolders && same(&root.path, &windows);
            assert!(per_user || inside(&root.path, &reports) || inside(&root.path, &windows) || only_dump, "{root:?}");
            assert!(root.minimum_age >= DAY || root.pattern == "thumbcache_*.db");
        }
    }
    assert!(!CleanupCategory::RecycleBin.selected_by_default());
    assert!(!CleanupCategory::UpdateDownloads.selected_by_default());
}

#[test]
fn requests_round_trip() {
    let categories = vec![CleanupCategory::WindowsTemp, CleanupCategory::UpdateDownloads];
    let request = CleanupRequest::new(Action::Clean, categories).unwrap();
    assert_eq!(CleanupRequest::from_arguments(&request.to_arguments()), Some(request));
}

#[test]
fn requests_reject_anything_but_system_category_names() {
    let id = "0123456789abcdef0123456789abcdef";
    let rejected = |args: &[&str]| {
        assert_eq!(CleanupRequest::from_arguments(args), None, "{args:?}");
        assert_eq!(run_helper(args), 87);
    };
    for (action, categories) in [
        ("clean", r"C:\Windows"),
        ("clean", ""),
        ("clean", "2"),
        ("clean", "windowstemp"),
        ("clean", "WindowsTemp,WindowsTemp"),
        ("clean", "WindowsTemp, UpdateDownloads"),
        // The helper may run as another user, so it must not touch per-user places.
        ("clean", "UserTemp"),
        ("clean", "WindowsTemp,RecycleBin"),
        ("delete", "WindowsTemp"),
    ] {
        rejected(&["--system-cleanup", action, id, categories]);
    }
    rejected(&["--system-cleanup", "scan", r"..\other", "WindowsTemp"]);
    rejected(&["--system-cleanup", "scan", "+123456789abcdef0123456789abcdef", "WindowsTemp"]);
    rejected(&["--system-cleanup", "scan", id, "WindowsTemp", "x"]);
    rejected(&["--other", "scan", id, "WindowsTemp"]);
}

/// Both ends in this process and without administrator rights. The helper's work is made up.
fn through_the_pipe(
    work: impl Fn(CleanupCategory, &mut dyn FnMut(&CleanupResult), &AtomicBool) -> CleanupResult + Send + Sync,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&CleanupResult),
) -> Vec<CleanupResult> {
    let categories = vec![CleanupCategory::WindowsTemp, CleanupCategory::UpdateDownloads];
    let request = CleanupRequest::new(Action::Scan, categories.clone()).unwrap();
    let pipe = Pipe::create(&request.pipe_name()).unwrap();
    assert!(Pipe::create(&request.pipe_name()).is_err());
    std::thread::scope(|scope| {
        let helper = scope.spawn(|| serve(&request, Duration::from_secs(5), &|_, c, p, x| work(c, p, x)));
        assert!(pipe.accept(Duration::from_secs(5), || false).unwrap());
        let mut results = Vec::new();
        receive(&pipe, &categories, &mut results, progress, cancel).unwrap();
        helper.join().unwrap().unwrap();
        complete(&categories, results, CleanupStatus::Failed)
    })
}

#[test]
fn the_helper_reports_through_the_pipe() {
    let mut seen = Vec::new();
    let results = through_the_pipe(
        |category, progress, _| {
            // Together more than the pipe holds.
            for files in 1..200 {
                progress(&CleanupResult { files, ..CleanupResult::new(category, CleanupStatus::Done) });
            }
            CleanupResult { files: 200, bytes: 1 << 40, ..CleanupResult::new(category, CleanupStatus::Done) }
        },
        &AtomicBool::new(false),
        &mut |r| seen.push(r.files),
    );
    assert_eq!(results.iter().map(|r| r.files).collect::<Vec<_>>(), [200, 200]);
    assert_eq!(results[1].bytes, 1 << 40);
    assert_eq!(seen, (0..200).chain(0..200).collect::<Vec<_>>());
}

#[test]
fn cancelling_reaches_the_helper() {
    let cancel = AtomicBool::new(false);
    let results = through_the_pipe(
        |category, _, stop| {
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(5));
            }
            CleanupResult::new(category, CleanupStatus::Cancelled)
        },
        &cancel,
        &mut |_| cancel.store(true, Ordering::Relaxed),
    );
    assert!(results.iter().all(|r| r.status == CleanupStatus::Cancelled));
}

#[test]
fn the_helper_stops_when_the_program_goes_away() {
    let request = CleanupRequest::new(Action::Scan, vec![CleanupCategory::WindowsTemp]).unwrap();
    let pipe = Pipe::create(&request.pipe_name()).unwrap();
    // Nobody connects.
    assert!(!pipe.accept(Duration::from_secs(5), || true).unwrap());
    std::thread::scope(|scope| {
        let helper = scope.spawn(|| {
            serve(&request, Duration::from_secs(5), &|_, category, _, stop| {
                while !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                CleanupResult::new(category, CleanupStatus::Cancelled)
            })
        });
        assert!(pipe.accept(Duration::from_secs(5), || false).unwrap());
        drop(pipe);
        helper.join().unwrap().unwrap();
    });
    assert!(serve(&request, Duration::ZERO, &|_, c, _, _| CleanupResult::new(c, CleanupStatus::Done)).is_err());
}

#[test]
fn real_categories_can_be_looked_at() {
    let mut calls = 0;
    let categories = [CleanupCategory::Thumbnails, CleanupCategory::RecycleBin, CleanupCategory::UserCrashReports];
    let results = run(Action::Scan, false, &categories, &mut |_| calls += 1, &AtomicBool::new(false));
    assert_eq!(results.iter().map(|r| r.category).collect::<Vec<_>>(), categories);
    assert!(calls >= 3);
    assert!(results.iter().all(|r| r.status == CleanupStatus::Done && r.in_use == 0));
}

#[test]
fn texts_name_everything() {
    assert_eq!(format_size(0), "0 B");
    assert_eq!(format_size(1536), "2 KB");
    assert_eq!(format_size(5 * 1024 * 1024 + 300_000), "5.3 MB");
    let result = CleanupResult { files: 1200, bytes: 2048, in_use: 3, links: 1, ..nothing() };
    assert_eq!(
        describe_cleaned(&result),
        "Your temporary files: 2 KB freed, 1,200 files deleted. 3 kept: in use, or next to a file in use; 1 links to other places, not followed"
    );
    assert_eq!(total_text(&[result]), "Freed 2 KB: 1,200 files deleted, 4 kept.");
    let bin =
        CleanupResult { files: 2, bytes: 10, ..CleanupResult::new(CleanupCategory::RecycleBin, CleanupStatus::Done) };
    let found = [result, bin].map(|r| (r.category, r)).into();
    let text = confirmation_text(&[CATEGORY, CleanupCategory::RecycleBin], &found);
    assert!(text.contains("2 KB, 1,200 files") && text.contains("Emptying cannot be stopped"));
    for category in CleanupCategory::ALL {
        assert!(!places(category).is_empty() && !category.name().is_empty() && !category.description().is_empty());
    }
}
