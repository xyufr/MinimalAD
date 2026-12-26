//! Everything is created and deleted inside a folder made for the test.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use crate::*;

struct TestFolder {
    base: PathBuf,
    root: PathBuf,
    outside: PathBuf,
}

impl TestFolder {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("minimalad-disk-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let base = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&base).unwrap();
        let base = resolve(&base);
        let (root, outside) = (base.join("root"), base.join("outside"));
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&outside).unwrap();
        Self { base, root, outside }
    }

    fn file(&self, relative: impl AsRef<Path>, size: usize) -> PathBuf {
        let path = self.root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, vec![0; size]).unwrap();
        path
    }

    fn junction(&self, name: &str) {
        junction(&self.root.join(name), &self.outside);
    }

    fn scan(&self) -> DiskScanTree {
        scan_folder(&self.root)
    }
}

impl Drop for TestFolder {
    fn drop(&mut self) {
        delete(&self.base);
        if !std::thread::panicking() {
            assert!(!self.base.exists());
        }
    }
}

fn junction(link: &Path, target: &Path) {
    let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(link).arg(target).output().unwrap();
    assert!(made.status.success());
}

fn scan_folder(path: &Path) -> DiskScanTree {
    scan(path, &ScanControl::new(), None).unwrap()
}

fn children(tree: &DiskScanTree, index: NodeId, sort: DiskSort) -> Vec<NodeId> {
    tree.children(index, sort, true, None, usize::MAX).items
}

fn find(tree: &DiskScanTree, relative: &str) -> NodeId {
    relative.split('\\').fold(ROOT, |index, name| {
        children(tree, index, DiskSort::Name).into_iter().find(|i| tree.name_of(*i) == name).expect(name)
    })
}

fn names(tree: &DiskScanTree, items: &[NodeId]) -> Vec<String> {
    items.iter().map(|i| tree.name_of(*i)).collect()
}

/// The totals of every folder must always be those of its content.
fn assert_consistent(tree: &DiskScanTree, folder: NodeId) {
    let node = tree.node(folder);
    let mut sums = (0, 1, 0, 0);
    for child in children(tree, folder, DiskSort::Name) {
        let c = tree.node(child);
        assert_eq!(c.parent, Some(folder));
        sums = (sums.0 + c.files, sums.1 + c.folders, sums.2 + c.size, sums.3 + c.allocated);
        if c.is_folder {
            assert_consistent(tree, child);
        }
    }
    assert_eq!(sums, (node.files, node.folders, node.size, node.allocated));
}

#[test]
fn reads_extensions() {
    for (name, expected) in [
        ("movie.MP4", ".mp4"),
        ("archive.tar.gz", ".gz"),
        (".VolumeIcon.icns", ".icns"),
        (".gitignore", ""),
        ("Makefile", ""),
        ("trailing.", ""),
        ("1. first chapter", ""),
        ("name.averyveryverylongending", ""),
        ("été.ÉTÉ", ".été"),
    ] {
        assert_eq!(extension_from(OsStr::new(name)), expected, "{name}");
    }
}

#[test]
fn counts_hard_links_once_and_does_not_follow_links() {
    let test = TestFolder::new();
    let video = test.file(r"Videos\clip.mp4", 65536);
    test.file(r"Videos\readme", 8192);
    test.file(r"Archives\backup.zip", 16384);
    std::fs::hard_link(video, test.root.join(r"Archives\clip2.mp4")).unwrap();
    std::fs::write(test.outside.join("huge.iso"), vec![0; 131_072]).unwrap();
    test.junction("link");

    let tree = test.scan();
    assert_eq!(tree.root_path(), test.root);
    assert!(!tree.was_cancelled());
    assert_eq!(tree.issue_count(), 0);
    let root = tree.node(ROOT);
    assert_eq!(root.size, 65536 + 8192 + 16384);
    assert!((root.size..=root.size + 4 * 65536).contains(&root.allocated));
    assert_eq!(root.files, 4);
    assert_eq!(root.folders, 4); // The root, Videos, Archives and the link.
    assert_consistent(&tree, ROOT);
    let link = find(&tree, "link");
    assert!(tree.node(link).is_link && tree.node(link).is_folder);
    assert!(!tree.has_children(link));

    let types = tree.file_types(ROOT);
    assert_eq!(types.iter().map(|t| &*t.extension).collect::<Vec<_>>(), [".mp4", ".zip", ""]);
    assert_eq!(types[0].files, 2);
    assert!((types.iter().map(|t| t.percent).sum::<f64>() - 100.0).abs() < 0.001);

    let largest = tree.largest_files(ROOT, None, "", 250);
    assert_eq!(tree.node(largest[0]).size, 65536);
    assert_eq!(names(&tree, &tree.largest_files(ROOT, Some(".zip"), "", 250)), ["backup.zip"]);
    assert_eq!(names(&tree, &tree.largest_files(ROOT, Some(""), "", 250)), ["readme"]);
    assert_eq!(names(&tree, &tree.largest_files(ROOT, None, "BACK", 250)), ["backup.zip"]);
    assert!(tree.largest_files(ROOT, Some(".none"), "", 250).is_empty());
    assert_eq!(tree.largest_files(ROOT, None, "", 2), largest[..2]);
    assert_eq!(tree.path_of(find(&tree, r"Archives\backup.zip")), test.root.join(r"Archives\backup.zip"));

    // Through the link, it is the chosen folder itself that counts.
    let through = scan_folder(&test.root.join("link"));
    assert_eq!(through.root_path(), test.outside);
    assert_eq!(through.node(ROOT).size, 131_072);
}

#[test]
fn updates_totals_after_deleting_and_rescanning() {
    let test = TestFolder::new();
    let zip = test.file(r"a\b\old.zip", 16384);
    test.file(r"a\keep.txt", 8192);
    test.file("top.bin", 8192);
    let mut tree = test.scan();

    let index = find(&tree, r"a\b\old.zip");
    tree.remove(index);
    tree.remove(index);
    assert!(!tree.exists(index));
    assert_eq!(tree.node(ROOT).size, 16384);
    assert_eq!(tree.node(ROOT).files, 2);
    assert!(!tree.has_children(find(&tree, r"a\b")));
    assert_consistent(&tree, ROOT);

    std::fs::remove_file(zip).unwrap();
    test.file(r"a\b\c\new.dat", 32768);
    let folder = find(&tree, "a");
    let old = find(&tree, r"a\keep.txt");
    let again = scan_folder(&tree.path_of(folder));
    tree.replace(folder, &again).unwrap();

    assert!(!tree.exists(old));
    assert_eq!(tree.node(ROOT).size, 8192 + 8192 + 32768);
    assert_eq!(tree.node(ROOT).files, 3);
    assert_eq!(tree.node(ROOT).folders, 4);
    assert_consistent(&tree, ROOT);
    let added = find(&tree, r"a\b\c\new.dat");
    assert_eq!(tree.path_of(added), test.root.join(r"a\b\c\new.dat"));
    assert_eq!(tree.path_below(added, folder), r"b\c\new.dat");
    assert_eq!(tree.extension_of(added), ".dat");
    assert_eq!(tree.largest_files(ROOT, None, "", 250)[0], added);
    assert_eq!(tree.file_types(folder)[0].extension, ".dat");

    // A folder that becomes empty.
    delete(&test.root.join(r"a\b"));
    std::fs::remove_file(test.root.join(r"a\keep.txt")).unwrap();
    let again = scan_folder(&tree.path_of(folder));
    tree.replace(folder, &again).unwrap();
    assert!(!tree.has_children(folder));
    assert_eq!(tree.node(ROOT).size, 8192);
    assert_consistent(&tree, ROOT);
}

#[test]
fn search_shows_matches_with_their_folders() {
    let test = TestFolder::new();
    test.file(r"a\b\Report.pdf", 10);
    test.file(r"a\other.txt", 10);
    test.file(r"reports\inside.txt", 10);
    test.file(r"c\Übersicht.txt", 10);
    let tree = test.scan();
    let show = tree.search("report");
    assert!(show.contains(find(&tree, "a")));
    assert!(show.contains(find(&tree, r"a\b\Report.pdf")));
    assert!(!show.contains(find(&tree, r"a\other.txt")));
    assert!(show.contains(find(&tree, r"reports\inside.txt")));
    assert!(!show.contains(find(&tree, "c")));
    assert!(!show.contains(1_000_000));
    assert!(tree.search("üBER").contains(find(&tree, r"c\Übersicht.txt")));
    let page = tree.children(ROOT, DiskSort::Name, true, Some(&show), 1);
    assert_eq!((names(&tree, &page.items), page.total), (vec!["a".to_owned()], 2));
}

#[test]
fn names_come_back_exactly() {
    let test = TestFolder::new();
    // The last one is not valid Unicode, but Windows allows it.
    let broken: Vec<u16> = "broken".encode_utf16().chain([0xD800]).chain(".txt".encode_utf16()).collect();
    let mut expected: BTreeSet<OsString> =
        ["plain.txt", "\u{E9}t\u{E9}\u{FF}.txt", "\u{786C}\u{76D8}.txt", "\u{1F600}.txt"].map(OsString::from).into();
    expected.insert(OsString::from_wide(&broken));
    for name in &expected {
        test.file(Path::new("names").join(name), 10);
    }
    let long = "\u{786C}".repeat(200);
    test.file(Path::new("long").join(&long), 10);
    for i in 0..9000 {
        std::fs::File::create(test.root.join(format!("file {i} with a name that fills more than one block.txt")))
            .unwrap();
    }
    let mut tree = test.scan();
    let folder = find(&tree, "names");
    let again = scan_folder(&tree.path_of(folder));
    tree.replace(folder, &again).unwrap();
    let paths: Vec<PathBuf> = children(&tree, folder, DiskSort::Name).into_iter().map(|i| tree.path_of(i)).collect();
    assert_eq!(paths.iter().map(|p| p.file_name().unwrap().to_owned()).collect::<BTreeSet<_>>(), expected);
    assert!(paths.iter().all(|p| p.exists()));
    assert_eq!(tree.name_of(find(&tree, &format!(r"long\{long}"))), long);
    assert_eq!(tree.node(ROOT).files, 9006);
    let files = names(&tree, &children(&tree, ROOT, DiskSort::Name));
    assert_eq!(files.iter().filter(|n| n.starts_with("file ")).count(), 9000);
}

#[test]
fn sorts_equal_values_by_name() {
    let test = TestFolder::new();
    for (name, size) in [("b.txt", 5000), ("C.txt", 5000), ("a.txt", 5000), ("small.txt", 10), ("z.bin", 90_000)] {
        test.file(name, size);
    }
    let tree = test.scan();
    let sorted = |sort, ascending, limit| {
        let page = tree.children(ROOT, sort, ascending, None, limit);
        assert_eq!(page.total, 5);
        names(&tree, &page.items)
    };
    assert_eq!(sorted(DiskSort::Size, false, 9), ["z.bin", "a.txt", "b.txt", "C.txt", "small.txt"]);
    assert_eq!(sorted(DiskSort::Size, true, 9), ["small.txt", "a.txt", "b.txt", "C.txt", "z.bin"]);
    assert_eq!(sorted(DiskSort::Size, false, 2), ["z.bin", "a.txt"]);
    assert_eq!(sorted(DiskSort::Name, true, 9), ["a.txt", "b.txt", "C.txt", "small.txt", "z.bin"]);
    assert_eq!(sorted(DiskSort::Name, false, 1), ["z.bin"]);
    assert_eq!(names(&tree, &tree.largest_files(ROOT, None, "", 4)), ["z.bin", "a.txt", "b.txt", "C.txt"]);
}

#[test]
fn stops_when_cancelled_and_reports_missing_folders() {
    let test = TestFolder::new();
    test.file("file.txt", 10);
    let control = ScanControl::new();
    control.cancel();
    assert!(scan(&test.root, &control, None).unwrap().was_cancelled());

    let missing = scan_folder(&test.root.join("missing"));
    assert_eq!(missing.issue_count(), 1);
    assert!(!missing.issues()[0].reason.is_empty());
    assert!(!missing.has_children(ROOT));
}

#[test]
fn pauses_and_resumes() {
    let test = TestFolder::new();
    for i in 0..50 {
        test.file(format!(r"{i}\file.txt"), 10);
    }
    let control = ScanControl::new();
    let begin = std::time::Instant::now();
    control.pause();
    let (path, other) = (test.root.clone(), control.clone());
    let paused = std::thread::spawn(move || scan(&path, &other, None).unwrap());
    std::thread::sleep(Duration::from_millis(200));
    assert!(!paused.is_finished());
    control.resume();
    let tree = paused.join().unwrap();
    assert_eq!(tree.node(ROOT).files, 50);
    // The pause does not count, however slow the PC is.
    assert!(begin.elapsed() - tree.duration() >= Duration::from_millis(200));

    // Cancelling also ends a scan that is paused.
    control.pause();
    let (path, other) = (test.root.clone(), control.clone());
    let paused = std::thread::spawn(move || scan(&path, &other, None).unwrap());
    std::thread::sleep(Duration::from_millis(50));
    control.cancel();
    assert!(paused.join().unwrap().was_cancelled());
}

fn run(program: &str, args: &[&OsStr]) -> bool {
    std::process::Command::new(program).args(args).output().is_ok_and(|o| o.status.success())
}

#[test]
fn counts_the_real_space_of_sparse_and_compressed_files() {
    let test = TestFolder::new();
    let sparse = test.file("sparse.bin", 0);
    let made = run("fsutil", &["sparse".as_ref(), "setflag".as_ref(), sparse.as_ref()]);
    std::fs::OpenOptions::new().write(true).open(&sparse).unwrap().set_len(1 << 20).unwrap();
    let packed = test.file("packed.txt", 1 << 20);
    let compressed = run("compact", &["/c".as_ref(), packed.as_ref()]);
    let tree = test.scan();
    assert_eq!(tree.node(ROOT).size, 2 << 20);
    for (name, applies) in [("sparse.bin", made), ("packed.txt", compressed)] {
        // Not every drive can do it.
        if applies {
            let node = tree.node(find(&tree, name));
            let mark = if name == "sparse.bin" { DiskMarks::SPARSE } else { DiskMarks::COMPRESSED };
            assert!(node.marks.has(mark) && !node.marks.has(DiskMarks::HARD_LINK), "{name}");
            assert!(node.size == 1 << 20 && node.allocated < 1 << 18, "{name}: {}", node.allocated);
        }
    }
}

#[test]
fn every_thread_count_gives_the_same_totals() {
    let test = TestFolder::new();
    for i in 0..300 {
        test.file(format!(r"{}\{}\{i}.dat", i % 7, i % 31), i * 100);
    }
    let expected = test.scan().node(ROOT);
    for threads in [1, 2, 8] {
        let tree = scan_with(&test.root, &ScanControl::new(), None, threads).unwrap();
        assert_eq!(tree.node(ROOT), expected);
        assert_consistent(&tree, ROOT);
    }
}

#[test]
fn protects_windows_and_the_profile() {
    let variable = |name: &str| PathBuf::from(std::env::var_os(name).unwrap());
    let (windows, profile, programs) = (variable("SystemRoot"), variable("USERPROFILE"), variable("ProgramFiles"));
    let drive = windows.parent().unwrap();
    for path in [
        drive.to_owned(),
        windows.clone(),
        windows.to_str().unwrap().to_uppercase().into(),
        windows.join(r"Temp\x"),
        profile.clone(),
        profile.parent().unwrap().to_owned(),
        programs.clone(),
        profile.join("AppData"),
        profile.join(r"AppData\Local"),
        drive.join("pagefile.sys"),
        r"D:\$RECYCLE.BIN\S-1-5-21".into(),
        r"D:\".into(),
        // Not what a scan returns.
        "".into(),
        "D:".into(),
        r"D:relative".into(),
        r"folder\file".into(),
        r"\\server\share".into(),
        r"\\server\share\".into(),
        r"\\?\D:\Backup".into(),
        r"D:\Backup\..\Windows".into(),
        "D:/Backup".into(),
        format!(r"{}\\System32", windows.display()).into(),
    ] {
        assert!(is_protected(&path), "{}", path.display());
    }
    for path in [
        PathBuf::from(format!("{}.old", windows.display())),
        profile.join(r"Downloads\huge.iso"),
        programs.join("Old program"),
        profile.join(r"AppData\Local\Old program"),
        r"D:\Backup".into(),
        r"\\server\share\folder".into(),
    ] {
        assert!(!is_protected(&path), "{}", path.display());
    }
    let missing = windows.join("minimalad-missing");
    assert_eq!(delete(&missing).status, DiskDeleteStatus::Protected);
    assert_eq!(recycle(&missing, 0).status, DiskDeleteStatus::Protected);
    let long = PathBuf::from(format!(r"D:\{}\{}", "x".repeat(150), "y".repeat(150)));
    assert_eq!(recycle(&long, 0).status, DiskDeleteStatus::PathTooLong);
}

#[test]
fn removes_read_only_files_and_links_but_not_their_targets() {
    let test = TestFolder::new();
    let precious = test.outside.join("precious.txt");
    std::fs::write(&precious, "keep").unwrap();
    let read_only = test.file(r"folder\sub\readonly.txt", 10);
    let mut permissions = std::fs::metadata(&read_only).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&read_only, permissions).unwrap();
    // Too long for the usual limit.
    let deep = test.root.join("folder").join("x".repeat(200)).join("y".repeat(200));
    let deep = PathBuf::from(format!(r"\\?\{}", deep.display()));
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::write(deep.join("file.txt"), "x").unwrap();
    test.junction(r"folder\link");
    test.junction("link");

    let tree = test.scan();
    assert!(tree.can_delete(find(&tree, "folder")) && !tree.can_delete(ROOT));
    for name in ["folder", "link", "missing"] {
        assert_eq!(delete(&test.root.join(name)), DiskDeleteStatus::Deleted.into(), "{name}");
    }
    assert_eq!(std::fs::read_dir(&test.root).unwrap().count(), 0);
    assert_eq!(std::fs::read_to_string(precious).unwrap(), "keep");
}

#[test]
fn delete_reports_files_in_use() {
    let test = TestFolder::new();
    let used = test.file(r"folder\used.txt", 10);
    let free = test.file(r"folder\free.txt", 10);
    let open = std::fs::OpenOptions::new().read(true).share_mode(0).open(&used).unwrap();
    let result = delete(&test.root.join("folder"));
    drop(open);
    assert_eq!(result.status, DiskDeleteStatus::Failed);
    assert!(result.message.unwrap().contains("used.txt"));
    assert!(used.exists());
    assert!(!free.exists());
}

#[test]
fn a_selection_has_nothing_twice() {
    let test = TestFolder::new();
    test.file(r"a\b\large.bin", 50_000);
    test.file(r"c.bin", 90_000);
    let mut tree = test.scan();
    let (a, large, c) = (find(&tree, "a"), find(&tree, r"a\b\large.bin"), find(&tree, "c.bin"));
    assert_eq!(tree.top_level([a, large, c, large]), [c, a]);
    tree.remove(a);
    assert_eq!(tree.top_level([a, large, c]), [c]);
}

#[test]
fn treemap_areas_match_the_space_and_stay_inside() {
    let test = TestFolder::new();
    for i in 1..40 {
        test.file(format!(r"{}\{i}.bin", i % 4), i * 8192);
    }
    test.file("tiny.txt", 5000);
    let tree = test.scan();
    let area = Rect { x: 10.0, y: 20.0, width: 800.0, height: 500.0 };
    let options = TreemapOptions { min_area: 0.0, padding: 0.0, header: 0.0, ..Default::default() };
    let all = layout(&tree, ROOT, area, &options);
    assert_eq!(all.len(), 44);
    let total = tree.allocated(ROOT) as f32;
    let rect_of = |id| all.iter().find(|r| r.id == id).unwrap().rect;
    for item in &all {
        let expected = area.area() * tree.allocated(item.id) as f32 / total;
        assert!((item.rect.area() - expected).abs() < expected * 0.01 + 0.5, "{item:?} {expected}");
        let outer = match tree.node(item.id).parent {
            Some(ROOT) | None => area,
            Some(parent) => rect_of(parent),
        };
        assert!(item.rect.x >= outer.x - 0.1 && item.rect.x + item.rect.width <= outer.x + outer.width + 0.1);
        assert!(item.rect.y >= outer.y - 0.1 && item.rect.y + item.rect.height <= outer.y + outer.height + 0.1);
    }
    // Files do not overlap.
    let files: Vec<_> = all.iter().filter(|r| !tree.is_folder(r.id)).collect();
    for (i, a) in files.iter().enumerate() {
        let (x, y) = (a.rect.x + a.rect.width / 2.0, a.rect.y + a.rect.height / 2.0);
        assert!(files.iter().enumerate().all(|(j, b)| i == j || !b.rect.contains(x, y)));
    }

    let limited = layout(&tree, ROOT, area, &TreemapOptions { max_items: 10, ..Default::default() });
    assert!(limited.len() <= 10);
    let coarse = layout(&tree, ROOT, area, &TreemapOptions { min_area: 5000.0, ..options });
    assert!(coarse.len() < all.len() && coarse.iter().all(|r| r.rect.area() >= 4990.0));
    assert!(layout(&tree, ROOT, Rect::default(), &options).is_empty());
}

#[test]
fn reads_the_drives() {
    let volumes = DiskVolume::read_all();
    let system = std::env::var("SystemDrive").unwrap() + "\\";
    let volume = volumes.iter().find(|v| v.path == Path::new(&system)).unwrap();
    assert!(volume.total > volume.free && volume.used_percent() > 0.0 && volume.used_percent() < 100.0);
    assert_ne!(drive_kind(Path::new(&system)), DriveKind::Network);
    assert_eq!(drive_kind(Path::new(r"\\server\share")), DriveKind::Network);
}

#[test]
fn normalizes_paths() {
    assert_eq!(normalize(Path::new(r"C:\")).unwrap(), Path::new(r"C:\"));
    assert_eq!(normalize(Path::new(r"C:\a\b\..\")).unwrap().as_os_str(), r"C:\a");
    assert!(normalize(Path::new("")).is_err());
    assert_eq!(
        crate::directory::long_path(Path::new(r"\\a\b")),
        OsStr::new("\\\\?\\UNC\\a\\b\0").encode_wide().collect::<Vec<_>>()
    );
}

#[test]
fn the_measure_decides_about_shares_and_order() {
    let test = TestFolder::new();
    let long = test.file("long.bin", 0);
    if !run("fsutil", &["sparse".as_ref(), "setflag".as_ref(), long.as_ref()]) {
        return;
    }
    std::fs::OpenOptions::new().write(true).open(&long).unwrap().set_len(1 << 20).unwrap();
    test.file("full.bin", 100_000);
    std::fs::hard_link(&long, test.root.join("other.bin")).unwrap();
    let mut tree = test.scan();
    assert_eq!(names(&tree, &tree.largest_files(ROOT, None, "", 1)), ["full.bin"]);
    let share = |tree: &DiskScanTree| tree.percent_of_parent(tree.largest_files(ROOT, None, "", 1)[0]);
    assert!(share(&tree) > 90.0);
    tree.set_measure(Measure::Size);
    let largest = tree.largest_files(ROOT, None, "", 1)[0];
    assert_ne!(tree.name_of(largest), "full.bin");
    assert!(share(&tree) > 90.0 && tree.file_types(ROOT)[0].percent > 99.0);
    let all = tree.children(ROOT, DiskSort::Name, true, None, 9).items;
    assert_eq!(all.iter().filter(|i| tree.node(**i).marks.has(DiskMarks::HARD_LINK)).count(), 1);
    let area = Rect { x: 0.0, y: 0.0, width: 300.0, height: 200.0 };
    assert_eq!(layout(&tree, ROOT, area, &TreemapOptions::default())[0].id, largest);
}
