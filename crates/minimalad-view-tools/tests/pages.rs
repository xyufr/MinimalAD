//! The pages in a window off the screen. Only files of the test itself are deleted.

mod fakes;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use fakes::*;
use minimalad_cleanup::{Action, CleanupCategory};
use minimalad_core::i18n::{Language, set_language, t};
use minimalad_startup::StartupSwitchResult;
use minimalad_toolkit::*;
use minimalad_view_tools::{CleanupPage, DiskUsagePage, StartupPage};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

const SIZE: Size = Size { w: 1000.0, h: 700.0 };
/// The main button of every page is at its top right.
const MAIN_BUTTON: (f32, f32) = (980.0, 32.0);

/// What F5 does.
fn refresh(d: &Driver) {
    d.main.borrow_mut().tool.page().refresh();
    d.window.refresh();
}

/// The scan button, at the left below the title.
const SCAN_BUTTON: (f32, f32) = (60.0, 90.0);

fn cleanup(fake: &Arc<FakeCleanup>) -> Driver {
    set_language(Language::from_code("en"));
    let driver = Driver::new(SIZE, |host| Tool::Cleanup(CleanupPage::with(host, fake.run())));
    driver.click(SCAN_BUTTON.0, SCAN_BUTTON.1);
    driver.wait_for("scan", || driver.status() == [t("CleanupScanDone")]);
    driver
}

#[test]
fn opening_a_page_does_not_scan() {
    set_language(Language::from_code("en"));
    let fake = Arc::new(FakeCleanup::default());
    let d = Driver::new(SIZE, |host| Tool::Cleanup(CleanupPage::with(host, fake.run())));
    d.wait(Duration::from_millis(150));
    assert!(d.window.frame_count() > 0 && fake.calls.lock().unwrap().is_empty());

    let fake = Arc::new(FakeStartup::default());
    let d = Driver::new(SIZE, |host| Tool::Startup(StartupPage::with(host, fake.clone())));
    d.wait(Duration::from_millis(150));
    assert!(d.window.frame_count() > 0 && fake.reads.load(Ordering::Relaxed) == 0);
}

#[test]
fn cleaning_needs_a_scan_and_a_confirmation() {
    let fake = Arc::new(FakeCleanup::default());
    let d = cleanup(&fake);
    assert_eq!(*fake.calls.lock().unwrap(), [(Action::Scan, false, CleanupCategory::ALL.to_vec())]);

    d.click(MAIN_BUTTON.0, MAIN_BUTTON.1);
    d.wait(Duration::from_millis(30));
    d.key(VK_ESCAPE);
    d.wait(Duration::from_millis(30));
    assert_eq!(fake.calls.lock().unwrap().len(), 1, "Escape means no");

    d.click(MAIN_BUTTON.0, MAIN_BUTTON.1);
    d.key(VK_TAB);
    d.key(VK_TAB);
    d.key(VK_ESCAPE);
    assert_eq!(fake.calls.lock().unwrap().len(), 1);
}

#[test]
fn only_default_categories_are_cleaned_unless_the_user_adds_more() {
    let fake = Arc::new(FakeCleanup::default());
    let d = cleanup(&fake);
    d.click(MAIN_BUTTON.0, MAIN_BUTTON.1);
    confirm(&d);
    d.wait_for("result", || d.status().len() == 2);
    let calls = fake.calls.lock().unwrap();
    let wanted: Vec<_> =
        CleanupCategory::ALL.into_iter().filter(|c| c.selected_by_default() && !c.needs_admin()).collect();
    assert_eq!(calls[1..], [(Action::Clean, true, wanted.clone()), (Action::Scan, false, wanted)]);
}

#[test]
fn a_declined_approval_deletes_nothing_and_says_so() {
    let fake = Arc::new(FakeCleanup::default());
    let d = cleanup(&fake);
    fake.decline.store(true, Ordering::Relaxed);
    d.click(MAIN_BUTTON.0, MAIN_BUTTON.1);
    confirm(&d);
    d.wait_for("result", || d.status().len() == 2);
    assert_eq!(d.status()[1], t("CleanupDeclined"));
    assert_eq!(fake.calls.lock().unwrap().len(), 2, "no scan afterwards");
}

/// Presses the button of a question that does it. The one that does nothing has the focus at first.
fn confirm(d: &Driver) {
    d.wait(Duration::from_millis(30));
    d.key(VK_TAB);
    d.key(VK_RETURN);
}

fn startup(fake: &Arc<FakeStartup>) -> Driver {
    set_language(Language::from_code("en"));
    let driver = Driver::new(SIZE, |host| Tool::Startup(StartupPage::with(host, fake.clone())));
    driver.click(MAIN_BUTTON.0, MAIN_BUTTON.1);
    driver.wait_for("list", || fake.reads.load(Ordering::Relaxed) == 1);
    driver.wait(Duration::from_millis(100));
    driver
}

/// Opens the menu of the row that a search leaves over, and takes its first entry.
fn toggle(d: &Driver, name: &str) {
    d.click(120.0, 90.0);
    d.write(name);
    d.wait(Duration::from_millis(30));
    // The first row, below one line of numbers and one warning.
    d.right_click(100.0, 240.0);
    d.key(VK_DOWN);
    d.key(VK_RETURN);
    d.wait(Duration::from_millis(50));
}

#[test]
fn a_startup_item_is_switched_and_a_task_asks_first() {
    let fake = Arc::new(FakeStartup::default());
    let d = startup(&fake);
    toggle(&d, "Example Drive");
    d.wait_for("result", || !d.status().is_empty());
    assert_eq!(*fake.switched.lock().unwrap(), [("Example Drive".to_owned(), false)]);
    assert!(d.status()[0].contains("Enabled only"), "{:?}", d.status());

    let d = startup(&Arc::new(FakeStartup::default()));
    toggle(&d, "Example Updater");
    d.wait(Duration::from_millis(50));
    assert!(d.status().is_empty(), "the question is open");
    confirm(&d);
    d.wait_for("result", || d.status().len() == 1);
}

#[test]
fn a_declined_switch_changes_nothing() {
    let fake = Arc::new(FakeStartup { answer: StartupSwitchResult::Cancelled, ..Default::default() });
    let d = startup(&fake);
    toggle(&d, "Example Drive");
    d.wait_for("result", || !d.status().is_empty());
    assert!(d.status()[0].contains("Example Drive") && d.status()[0].contains("declined"), "{:?}", d.status());
}

fn disk(folder: &Folder) -> Driver {
    set_language(Language::from_code("en"));
    let path = folder.0.clone();
    let driver = Driver::new(SIZE, |host| {
        let mut page = DiskUsagePage::new(host);
        page.scan(path);
        Tool::Disk(page)
    });
    driver.wait_for("scan", || driver.status().len() == 1);
    driver.wait(Duration::from_millis(100));
    driver
}

#[test]
fn scans_a_folder_and_drops_the_result() {
    let folder = Folder::sample();
    let d = disk(&folder);
    let name = folder.0.display().to_string();
    assert!(d.status()[0].contains(&name), "{:?}", d.status());
    let Tool::Disk(page) = &mut d.main.borrow_mut().tool else { unreachable!() };
    assert!(!window::Page::is_busy(page));
    page.release();
}

/// The rows of the tree, largest first: Videos, Pictures, Archives, Projects, Documents, readme.
const FIRST_ROW: f32 = 354.0;
const LAST_ROW: f32 = FIRST_ROW + 5.0 * 34.0;

#[test]
fn deletes_only_what_was_checked_and_confirmed() {
    let folder = Folder::sample();
    let d = disk(&folder);
    let readme = folder.0.join("readme");
    d.click(36.0, LAST_ROW);
    // "Delete permanently" in the bar at the bottom.
    d.click(760.0, 692.0);
    d.wait(Duration::from_millis(50));
    d.key(VK_ESCAPE);
    d.wait(Duration::from_millis(100));
    assert!(readme.exists() && d.status().len() == 1, "Escape means no");

    d.click(760.0, 692.0);
    confirm(&d);
    d.wait_for("result", || d.status().len() == 2);
    assert!(!readme.exists());
    assert!(folder.0.join(r"Videos\Birthday.mp4").exists());
    assert_eq!(std::fs::read_dir(&folder.0).unwrap().count(), 5);
    assert!(d.status()[1].contains('1') && d.status()[1].contains("4 KB"), "{:?}", d.status());
}

#[test]
fn a_folder_that_cannot_go_completely_is_read_again() {
    let folder = Folder::sample();
    let d = disk(&folder);
    let kept = folder.0.join(r"Videos\Birthday.mp4");
    let open = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).share_mode(1).open(&kept).unwrap()
    };
    d.click(36.0, FIRST_ROW);
    d.click(760.0, 692.0);
    confirm(&d);
    d.wait_for("result", || d.status().len() == 2);
    drop(open);
    assert!(kept.exists() && !folder.0.join(r"Videos\Raw").exists());
    assert!(d.status()[1].contains("Birthday.mp4"), "says what stayed: {:?}", d.status());
}

#[test]
fn drawing_every_page_in_every_language_and_size_works() {
    let folder = Folder::sample();
    for code in ["en", "fr", "zh"] {
        for size in [Size { w: 730.0, h: 560.0 }, SIZE, Size { w: 1800.0, h: 1000.0 }] {
            let tools: [fn(&Folder, minimalad_view_tools::ToolsHost) -> Tool; 3] = [
                |folder, host| {
                    let mut page = DiskUsagePage::new(host);
                    page.scan(folder.0.clone());
                    Tool::Disk(page)
                },
                |_, host| Tool::Cleanup(CleanupPage::with(host, Arc::new(FakeCleanup::default()).run())),
                |_, host| Tool::Startup(StartupPage::with(host, Arc::new(FakeStartup::default()))),
            ];
            for make in tools {
                set_language(Language::from_code(code));
                let d = Driver::new(size, |host| make(&folder, host));
                d.wait(Duration::from_millis(50));
                // Before the first scan, and with the result.
                refresh(&d);
                d.wait(Duration::from_millis(150));
                assert!(d.window.frame_count() > 0);
            }
        }
    }
}

#[test]
fn refreshing_reads_the_lists_again() {
    let fake = Arc::new(FakeCleanup::default());
    let d = cleanup(&fake);
    refresh(&d);
    d.wait_for("second scan", || fake.calls.lock().unwrap().len() == 2);
    assert_eq!(fake.calls.lock().unwrap()[1].0, Action::Scan);

    let fake = Arc::new(FakeStartup::default());
    let d = startup(&fake);
    refresh(&d);
    d.wait_for("second list", || fake.reads.load(Ordering::Relaxed) == 2);
}

#[test]
fn a_scan_that_ends_behind_another_page_does_not_stay_busy() {
    use minimalad_toolkit::window::Page;
    let folder = Folder::sample();
    let d = disk(&folder);
    let Tool::Disk(page) = &mut d.main.borrow_mut().tool else { unreachable!() };
    page.visible(false);
    page.scan(folder.0.clone());
    page.window_closed();
    page.wake();
    assert!(!page.is_busy());
}
