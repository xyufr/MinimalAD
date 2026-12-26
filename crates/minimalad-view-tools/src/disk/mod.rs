//! The disk usage page. Scanning only reads; files are deleted after the user confirms.

mod detail;
mod map;
mod view;
mod work;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use minimalad_cleanup::format_size;
use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_disk::*;
use minimalad_toolkit::dialogs::{self, FileQuery};
use minimalad_toolkit::table::ROW_HEIGHT;
use minimalad_toolkit::window::Page;
use minimalad_toolkit::{MenuItem, Prompt, TableState, Task, Ui, icons, pt};

use crate::ToolsHost;
use crate::parts::delete_prompt;
use crate::timer::Timer;
use map::Map;
use work::{Deleted, Places, Scanned, Shared, lock};

/// Folders with more entries show the rest only on request.
const MAX_CHILDREN: usize = 1000;
const MAX_LARGE_FILES: usize = 250;
const MAX_CONFIRM_LINES: usize = 8;
/// How long a scan is kept while the window is hidden, for example during a screen recording. It can take over 50 MB.
const KEEP_HIDDEN: Duration = Duration::from_secs(5 * 60);
const SEARCH_DELAY: Duration = Duration::from_millis(300);

pub struct DiskUsagePage {
    disk: Rc<RefCell<Disk>>,
    release: Option<Timer>,
}

impl DiskUsagePage {
    pub fn new(host: ToolsHost) -> Self {
        Self { disk: Rc::new(RefCell::new(Disk::new(host))), release: None }
    }

    /// Scans a drive or folder, as if the user had chosen it.
    pub fn scan(&mut self, path: impl Into<PathBuf>) {
        *self.disk.borrow().picked.borrow_mut() = Some(path.into());
    }

    /// Drops the result and stops a scan. A deletion goes on.
    pub fn release(&mut self) {
        self.release = None;
        self.disk.borrow_mut().release();
    }
}

impl Page for DiskUsagePage {
    fn ui(&mut self, ui: &mut Ui<'_>, area: minimalad_toolkit::Rect) {
        self.disk.borrow_mut().ui(ui, area);
    }

    fn wake(&mut self) {
        self.disk.borrow_mut().collect();
    }

    fn visible(&mut self, visible: bool) {
        self.disk.borrow_mut().want_places |= visible;
    }

    fn window_closed(&mut self) {
        self.release();
    }

    fn window_visible(&mut self, visible: bool) {
        self.release = None;
        if !visible && self.disk.borrow().holds_much() {
            let weak = Rc::downgrade(&self.disk);
            self.release = Some(Timer::after(KEEP_HIDDEN, move || {
                if let Some(disk) = weak.upgrade() {
                    disk.borrow_mut().release();
                }
            }));
        }
    }

    fn is_busy(&self) -> bool {
        self.disk.borrow().deletion.is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Tree,
    Map,
    Large,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Row {
    /// For the line that shows the rest of a long folder, that folder.
    index: NodeId,
    depth: u16,
    /// More than zero for that line.
    hidden: usize,
    has_children: bool,
    is_expanded: bool,
}

/// What the user asked for. Collected while drawing and done afterwards.
#[derive(Clone, Debug, PartialEq)]
enum Action {
    Scan(PathBuf),
    ScanFolder(NodeId),
    ChooseFolder,
    Pause(bool),
    Stop,
    /// The second value: the lists follow to its folder.
    Select(NodeId, bool),
    Mode(Mode),
    Measure(Measure),
    Toggle(NodeId),
    ShowAll(NodeId),
    Sort(DiskSort, bool),
    Zoom(NodeId),
    Menu(NodeId),
    /// With the program that Windows uses for it.
    Open(NodeId),
    Reveal(NodeId),
    Copy(NodeId),
    Locate(NodeId),
    Detail(Option<NodeId>),
    Extension(Option<String>),
    ResetScope,
    Queue(NodeId, bool),
    ClearQueue,
    Delete(Vec<NodeId>, bool),
    Issues(bool),
}

struct Scan {
    control: Arc<ScanControl>,
    progress: Arc<Mutex<Option<ScanProgress>>>,
    path: PathBuf,
    task: Task<(Scanned, Places)>,
}

struct Deletion {
    to_recycle_bin: bool,
    current: Arc<Mutex<String>>,
    task: Task<Deleted>,
}

struct Question {
    prompt: Prompt,
    targets: Vec<NodeId>,
    to_recycle_bin: bool,
}

type Lists = (Vec<NodeId>, Vec<DiskFileType>);

struct Disk {
    host: ToolsHost,
    places: Places,
    places_task: Task<Places>,
    want_places: bool,
    target: Option<PathBuf>,
    /// A folder from the picker, which runs outside of `ui`.
    picked: Rc<RefCell<Option<PathBuf>>>,
    scan: Option<Scan>,
    deletion: Option<Deletion>,
    question: Option<Question>,
    tree: Option<Shared>,
    /// Counts the changes of the tree.
    version: u32,
    measure: Measure,
    mode: Mode,
    selected: NodeId,
    /// The folder that the large files and the file types belong to.
    scope: NodeId,
    /// The large file whose details are open.
    detail: Option<NodeId>,
    extension: Option<String>,
    expanded: HashSet<NodeId>,
    show_all: HashSet<NodeId>,
    /// Checked for deletion.
    queue: HashSet<NodeId>,
    deletable: HashMap<NodeId, bool>,
    sort: DiskSort,
    ascending: bool,
    rows: Vec<Row>,
    tree_table: TableState,
    show_selected: bool,
    search: String,
    search_at: Option<Instant>,
    mask: Option<SearchMask>,
    mask_task: Task<SearchMask>,
    large: Vec<NodeId>,
    types: Vec<DiskFileType>,
    lists: Task<Lists>,
    want_lists: bool,
    large_table: TableState,
    type_table: TableState,
    map: Map,
    /// The other files in the folder of the open one, and which that was.
    siblings: Vec<NodeId>,
    siblings_of: Option<(NodeId, u32)>,
    menu: Vec<Action>,
    show_issues: bool,
    reveal: Task<Option<&'static str>>,
}

impl Disk {
    fn new(host: ToolsHost) -> Self {
        Self {
            host,
            places: Places::default(),
            places_task: Task::default(),
            want_places: true,
            target: None,
            picked: Rc::default(),
            scan: None,
            deletion: None,
            question: None,
            tree: None,
            version: 0,
            measure: Measure::Allocated,
            mode: Mode::Tree,
            selected: ROOT,
            scope: ROOT,
            detail: None,
            extension: None,
            expanded: HashSet::new(),
            show_all: HashSet::new(),
            queue: HashSet::new(),
            deletable: HashMap::new(),
            sort: DiskSort::Allocated,
            ascending: false,
            rows: Vec::new(),
            tree_table: TableState::default().sorted_by(view::ALLOCATED_COLUMN, true),
            show_selected: false,
            search: String::new(),
            search_at: None,
            mask: None,
            mask_task: Task::default(),
            large: Vec::new(),
            types: Vec::new(),
            lists: Task::default(),
            want_lists: false,
            large_table: TableState::default(),
            type_table: TableState::default(),
            map: Map::default(),
            siblings: Vec::new(),
            siblings_of: None,
            menu: Vec::new(),
            show_issues: false,
            reveal: Task::default(),
        }
    }

    fn is_busy(&self) -> bool {
        self.scan.is_some() || self.deletion.is_some()
    }

    fn holds_much(&self) -> bool {
        self.tree.is_some() || self.scan.is_some()
    }

    fn release(&mut self) {
        if let Some(scan) = self.scan.take() {
            scan.control.cancel();
        }
        self.forget_tree();
        self.tree = None;
    }

    /// Everything that names places in the tree, which another tree does not have.
    fn forget_tree(&mut self) {
        self.version += 1;
        self.selected = ROOT;
        self.scope = ROOT;
        self.detail = None;
        self.extension = None;
        self.question = None;
        self.show_issues = false;
        self.menu.clear();
        self.siblings = Vec::new();
        self.expanded = HashSet::new();
        self.show_all = HashSet::new();
        self.queue = HashSet::new();
        self.deletable = HashMap::new();
        self.rows = Vec::new();
        self.large = Vec::new();
        self.types = Vec::new();
        self.mask = None;
        self.map = Map::default();
        self.mask_task.abandon();
        self.lists.abandon();
        self.tree_table.clear_selection();
        self.large_table.clear_selection();
        self.type_table.clear_selection();
    }

    // --- Background work ---

    fn poll(&mut self, ui: &mut Ui<'_>) {
        if std::mem::take(&mut self.want_places) && !self.is_busy() {
            self.places_task.start(ui.waker(), Places::read);
        }
        self.collect();
        let picked = self.picked.borrow_mut().take();
        if let Some(path) = picked {
            self.start_scan(ui, path, None);
        }
        if let Some(at) = self.search_at {
            let now = ui.now();
            if now >= at {
                self.search_at = None;
                self.start_search(ui);
            } else {
                ui.repaint_after(at - now);
            }
        }
        if std::mem::take(&mut self.want_lists)
            && let Some(tree) = self.tree.clone()
        {
            let (scope, extension, search) = (self.scope, self.extension.clone(), self.search.trim().to_owned());
            self.lists.start(ui.waker(), move || {
                let tree = tree.read();
                (tree.largest_files(scope, extension.as_deref(), &search, MAX_LARGE_FILES), tree.file_types(scope))
            });
        }
    }

    /// Takes over finished work, also while another page is in view.
    fn collect(&mut self) {
        if let Some(places) = self.places_task.poll() {
            self.set_places(places);
        }
        if let Some((result, places)) = self.scan.as_mut().and_then(|s| s.task.poll()) {
            self.scan = None;
            self.set_places(places);
            self.scanned(result);
        }
        if let Some(result) = self.deletion.as_mut().and_then(|d| d.task.poll())
            && let Some(deletion) = self.deletion.take()
        {
            self.deleted(result, deletion.to_recycle_bin);
        }
        if let Some(Some(problem)) = self.reveal.poll() {
            self.host.say(t(problem));
        }
        if let Some(mask) = self.mask_task.poll() {
            self.mask = Some(mask);
            self.rebuild();
        }
        if let Some((large, types)) = self.lists.poll() {
            (self.large, self.types) = (large, types);
            self.select_in_lists();
        }
    }

    fn set_places(&mut self, places: Places) {
        if self.target.is_none() {
            self.target = places.folders.first().cloned();
        }
        self.places = places;
    }

    fn start_scan(&mut self, ui: &Ui<'_>, path: PathBuf, folder: Option<NodeId>) {
        if self.is_busy() {
            return;
        }
        let folder = folder.and_then(|index| Some((self.tree.clone()?, index)));
        if folder.is_none() {
            self.target = Some(path.clone());
        }
        let mut scan =
            Scan { control: ScanControl::new(), progress: Arc::default(), path: path.clone(), task: Task::default() };
        let (control, progress, waker) = (scan.control.clone(), scan.progress.clone(), ui.waker().clone());
        scan.task.start(ui.waker(), move || {
            work::scan_all(&path, folder, &control, &|p| {
                *lock(&progress) = Some(p);
                waker.wake();
            })
        });
        self.show_issues = false;
        self.scan = Some(scan);
    }

    fn scanned(&mut self, result: Scanned) {
        match result {
            Scanned::New(mut tree) => {
                self.forget_tree();
                tree.set_measure(self.measure);
                let root = tree.node(ROOT);
                let path = tree.root_path().display().to_string();
                self.host.say(if tree.was_cancelled() {
                    tf!("DiskScanStoppedFmt", path, root.files)
                } else {
                    let seconds = tree.duration().as_secs_f64();
                    tf!("DiskScanDoneFmt", path, root.files, format_size(root.allocated), seconds)
                });
                self.target = Some(tree.root_path().to_owned());
                self.tree = Some(Shared::new(*tree));
                self.search_soon(Duration::ZERO);
                self.rebuild();
                self.want_lists = true;
            }
            Scanned::Folder(changed, index, duration) if self.tree.as_ref().is_some_and(|t| t.is(&changed)) => {
                {
                    let tree = changed.read();
                    let node = tree.node(index);
                    let path = tree.path_of(index).display().to_string();
                    let seconds = duration.as_secs_f64();
                    self.host.say(tf!("DiskScanDoneFmt", path, node.files, format_size(node.allocated), seconds));
                }
                self.tree_changed();
            }
            Scanned::Folder(..) | Scanned::Kept => {}
            Scanned::Failed(message) => self.host.say(tf!("DiskScanFailedFmt", message)),
        }
    }

    fn deleted(&mut self, result: Deleted, to_recycle_bin: bool) {
        self.set_places(result.places);
        self.tree_changed();
        let key = if to_recycle_bin { "DiskRecycledFmt" } else { "DiskDeletedFmt" };
        let mut text = tf!(key, result.deleted, format_size(result.bytes));
        if result.failed > 0 {
            text += " ";
            text += &tf!("DiskFailedFmt", result.failed, result.reason);
        } else if result.cancelled {
            text += " ";
            text += t("DiskDeleteStopped");
        }
        self.host.say(text);
    }

    fn search_soon(&mut self, delay: Duration) {
        self.search_at = Some(Instant::now() + delay);
    }

    fn start_search(&mut self, ui: &Ui<'_>) {
        self.detail = None;
        self.mask_task.abandon();
        let search = self.search.trim().to_owned();
        match self.tree.clone() {
            Some(tree) if !search.is_empty() => self.mask_task.start(ui.waker(), move || tree.read().search(&search)),
            _ => {
                self.mask = None;
                self.rebuild();
            }
        }
        self.want_lists = true;
    }

    // --- The lists ---

    /// Drops everything that no longer exists, and shows the rest again.
    fn tree_changed(&mut self) {
        let Some(shared) = self.tree.clone() else { return };
        let tree = shared.read();
        self.version += 1;
        self.queue.retain(|i| tree.exists(*i));
        self.expanded.retain(|i| tree.exists(*i));
        self.large.retain(|i| tree.exists(*i));
        self.deletable.clear();
        if !tree.exists(self.scope) {
            self.scope = ROOT;
        }
        if !tree.exists(self.map.root) {
            self.map.root = ROOT;
        }
        self.detail = self.detail.filter(|i| tree.exists(*i));
        if !tree.exists(self.selected) {
            self.selected = self.scope;
        }
        drop(tree);
        // New entries are unknown to the old search.
        self.search_soon(Duration::ZERO);
        self.rebuild();
        self.want_lists = true;
    }

    fn rebuild(&mut self) {
        if let Some(shared) = self.tree.clone() {
            self.rebuild_from(&shared.read());
        }
    }

    /// For callers that read the tree already. Reading it twice at once could wait forever for a deletion.
    fn rebuild_from(&mut self, tree: &DiskScanTree) {
        let mut rows = Vec::new();
        self.add_rows(tree, ROOT, 0, &mut rows);
        self.rows = rows;
        match self.rows.iter().position(|r| r.hidden == 0 && r.index == self.selected) {
            Some(row) => self.tree_table.select(row),
            None => self.tree_table.clear_selection(),
        }
    }

    fn add_rows(&self, tree: &DiskScanTree, folder: NodeId, depth: u16, rows: &mut Vec<Row>) {
        let limit = if self.show_all.contains(&folder) { usize::MAX } else { MAX_CHILDREN };
        let page = tree.children(folder, self.sort, self.ascending, self.mask.as_ref(), limit);
        let hidden = page.total - page.items.len();
        for index in page.items {
            let has_children = tree.is_folder(index) && tree.has_children(index);
            let is_expanded = has_children && self.expanded.contains(&index);
            rows.push(Row { index, depth, hidden: 0, has_children, is_expanded });
            if is_expanded {
                self.add_rows(tree, index, depth + 1, rows);
            }
        }
        if hidden > 0 {
            rows.push(Row { index: folder, depth, hidden, has_children: false, is_expanded: false });
        }
    }

    fn select_in_lists(&mut self) {
        match self.large.iter().position(|i| *i == self.selected) {
            Some(row) => self.large_table.select(row),
            None => self.large_table.clear_selection(),
        }
        match self.types.iter().position(|e| Some(&e.extension) == self.extension.as_ref()) {
            Some(row) => self.type_table.select(row),
            None => self.type_table.clear_selection(),
        }
    }

    /// Remembered, because it compares the path with all protected folders.
    fn can_delete(&mut self, tree: &DiskScanTree, index: NodeId) -> bool {
        *self.deletable.entry(index).or_insert_with(|| tree.can_delete(index))
    }

    // --- Doing what the user asked for ---

    fn apply(&mut self, ui: &mut Ui<'_>, action: Action) {
        match action {
            Action::Scan(path) => return self.start_scan(ui, path, None),
            Action::ChooseFolder => return self.choose_folder(ui),
            Action::Pause(on) => {
                if let Some(scan) = &self.scan {
                    if on { scan.control.pause() } else { scan.control.resume() }
                }
                return;
            }
            Action::Stop => {
                if let Some(scan) = &self.scan {
                    scan.control.cancel();
                }
                return;
            }
            Action::Measure(measure) => {
                self.measure = measure;
                if let Some(tree) = &self.tree {
                    tree.write().set_measure(measure);
                }
                self.want_lists = true;
                return;
            }
            _ => {}
        }
        let Some(shared) = self.tree.clone() else { return };
        let tree = shared.read();
        match action {
            Action::ScanFolder(ROOT) => self.start_scan(ui, tree.root_path().to_owned(), None),
            Action::ScanFolder(index) => self.start_scan(ui, tree.path_of(index), Some(index)),
            Action::Select(index, change_scope) => {
                self.selected = index;
                self.select_row();
                if change_scope && tree.folder_of(index) != self.scope {
                    self.scope = tree.folder_of(index);
                    self.want_lists = true;
                }
            }
            Action::Mode(mode) => self.set_mode(&tree, mode),
            Action::Toggle(index) => {
                if !self.expanded.remove(&index) {
                    self.expanded.insert(index);
                }
                self.rebuild_from(&tree);
            }
            Action::ShowAll(folder) => {
                self.show_all.insert(folder);
                self.rebuild_from(&tree);
            }
            Action::Sort(sort, ascending) => {
                (self.sort, self.ascending) = (sort, ascending);
                self.rebuild_from(&tree);
            }
            Action::Zoom(index) => {
                // Going up keeps the folder in sight that was open.
                self.selected = if tree.ancestors(self.map.root).any(|i| i == index) { self.map.root } else { index };
                self.map.root = index;
                self.scope = index;
                self.select_row();
                self.want_lists = true;
            }
            Action::Menu(index) => self.open_menu(ui, &tree, index),
            Action::Open(index) => {
                let path = tree.path_of(index);
                self.reveal.start(ui.waker(), move || work::open_path(&path));
            }
            Action::Reveal(index) => {
                let path = tree.path_of(index);
                self.reveal.start(ui.waker(), move || work::reveal(&path, index == ROOT));
            }
            Action::Copy(index) => {
                let copied = dialogs::set_clipboard_text(&tree.path_of(index).display().to_string());
                self.host.say(t(if copied { "DiskPathCopied" } else { "DiskCopyFailed" }));
            }
            Action::Locate(index) => self.locate(&tree, index),
            Action::Detail(index) => {
                self.detail = index;
                if let Some(index) = index {
                    self.selected = index;
                    ui.scroll_to("disk-detail", 0.0);
                    ui.set_focus("detail-back");
                } else {
                    ui.set_focus("disk-large");
                }
                self.select_in_lists();
            }
            Action::Extension(extension) => {
                if extension.is_some() {
                    self.set_mode(&tree, Mode::Large);
                }
                self.detail = None;
                self.extension = extension;
                self.want_lists = true;
            }
            Action::ResetScope => {
                self.scope = ROOT;
                self.set_mode(&tree, Mode::Large);
                self.want_lists = true;
            }
            Action::Queue(index, true) if self.can_delete(&tree, index) => {
                self.queue.insert(index);
            }
            Action::Queue(index, _) => {
                self.queue.remove(&index);
            }
            Action::ClearQueue => self.queue.clear(),
            Action::Delete(selection, to_recycle_bin) => self.ask(&tree, selection, to_recycle_bin),
            Action::Issues(show) => self.show_issues = show,
            Action::Scan(_) | Action::ChooseFolder | Action::Pause(_) | Action::Stop | Action::Measure(_) => {}
        }
    }

    fn select_row(&mut self) {
        if let Some(row) = self.rows.iter().position(|r| r.hidden == 0 && r.index == self.selected)
            && self.tree_table.current != Some(row)
        {
            self.tree_table.select(row);
        }
    }

    fn set_mode(&mut self, tree: &DiskScanTree, mode: Mode) {
        self.detail = None;
        if mode == Mode::Large && self.mode != Mode::Large {
            // The large files belong to the folder that is selected in the tree.
            self.selected = self.scope;
        }
        if mode == Mode::Map && self.mode != Mode::Map {
            self.map.root = ROOT;
        }
        self.mode = mode;
        self.show_selected = mode == Mode::Tree;
        self.rebuild_from(tree);
        self.select_in_lists();
    }

    fn locate(&mut self, tree: &DiskScanTree, index: NodeId) {
        self.expanded.extend(tree.ancestors(index).filter(|i| *i != ROOT));
        // Otherwise the search or a long folder could hide it.
        self.search.clear();
        self.search_at = None;
        self.mask_task.abandon();
        self.mask = None;
        if let Some(parent) = tree.node(index).parent
            && tree.node(parent).child_count as usize > MAX_CHILDREN
        {
            self.show_all.insert(parent);
        }
        self.selected = index;
        self.scope = tree.folder_of(index);
        self.want_lists = true;
        self.set_mode(tree, Mode::Tree);
    }

    fn choose_folder(&self, ui: &Ui<'_>) {
        let (picked, waker, owner, folder) = (self.picked.clone(), ui.waker().clone(), ui.hwnd(), self.target.clone());
        minimalad_toolkit::defer(move || {
            let query = FileQuery { title: t("DiskTarget"), folder: folder.as_deref(), ..Default::default() };
            if let Some(path) = dialogs::pick_folder(Some(owner), &query) {
                *picked.borrow_mut() = Some(path);
                waker.wake();
            }
        });
    }

    fn open_menu(&mut self, ui: &mut Ui<'_>, tree: &DiskScanTree, index: NodeId) {
        let node = tree.node(index);
        let mut items = vec![
            (MenuItem::new(t("DiskOpen")).icon(icons::OPEN_EXTERNAL), Action::Open(index)),
            (MenuItem::new(t("DiskReveal")).icon(icons::FOLDER_OPEN), Action::Reveal(index)),
            (MenuItem::new(t("DiskCopyPath")).icon(icons::COPY), Action::Copy(index)),
        ];
        if node.is_folder && !node.is_link {
            items.push((MenuItem::new(t("DiskRescanFolder")).icon(icons::REFRESH), Action::ScanFolder(index)));
        }
        if self.mode != Mode::Tree {
            items.push((MenuItem::new(t("DiskLocate")).icon(icons::SEARCH), Action::Locate(index)));
        }
        if self.can_delete(tree, index) {
            let queued = self.queue.contains(&index);
            let text = t(if queued { "DiskQueueRemove" } else { "DiskQueueAdd" });
            // A separator needs an action too, which is never used.
            items.push((MenuItem::separator(), Action::ClearQueue));
            items.push((MenuItem::new(text).icon(icons::CHECK), Action::Queue(index, !queued)));
            items.push((MenuItem::new(t("DiskRecycle")).icon(icons::TRASH), Action::Delete(vec![index], true)));
            items.push((MenuItem::new(t("DiskDeletePermanently")), Action::Delete(vec![index], false)));
        }
        let (items, actions) = items.into_iter().unzip();
        self.menu = actions;
        ui.open_context_menu("disk-row-menu", pt(ui.size.w / 2.0, ui.size.h / 2.0), items);
    }

    fn ask(&mut self, tree: &DiskScanTree, selection: Vec<NodeId>, to_recycle_bin: bool) {
        if self.is_busy() {
            return;
        }
        let allowed: Vec<NodeId> = selection.into_iter().filter(|i| tree.can_delete(*i)).collect();
        let targets = tree.top_level(allowed);
        if targets.is_empty() {
            return;
        }
        let mut lines: Vec<String> = targets
            .iter()
            .take(MAX_CONFIRM_LINES)
            .map(|i| format!("•  {} ({})", tree.path_of(*i).display(), format_size(tree.allocated(*i))))
            .collect();
        if targets.len() > MAX_CONFIRM_LINES {
            lines.push(tf!("DiskConfirmMoreFmt", targets.len() - MAX_CONFIRM_LINES));
        }
        let bytes = format_size(targets.iter().map(|i| tree.allocated(*i)).sum());
        let key = if to_recycle_bin { "DiskRecycleConfirmFmt" } else { "DiskDeleteConfirmFmt" };
        let text = tf!(key, targets.len(), bytes, lines.join("\n"));
        let yes = t(if to_recycle_bin { "DiskRecycle" } else { "DiskDeletePermanently" }).trim_end_matches(['.', '…']);
        self.question = Some(Question { prompt: delete_prompt(&text, yes), targets, to_recycle_bin });
    }

    fn start_deletion(&mut self, ui: &Ui<'_>, question: Question) {
        let Some(tree) = self.tree.clone().filter(|_| !self.is_busy()) else { return };
        let Question { targets, to_recycle_bin, .. } = question;
        let mut deletion = Deletion { to_recycle_bin, current: Arc::default(), task: Task::default() };
        let (current, waker, owner) = (deletion.current.clone(), ui.waker().clone(), ui.hwnd().0 as isize);
        deletion
            .task
            .start(ui.waker(), move || work::delete_all(&tree, &targets, to_recycle_bin, owner, &current, &waker));
        self.deletion = Some(deletion);
    }

    /// Where a table has to scroll to when it opens at the selection.
    fn scroll_to_selected(&mut self, ui: &mut Ui<'_>, height: f32) {
        if std::mem::take(&mut self.show_selected)
            && let Some(row) = self.tree_table.current
        {
            let top = row as f32 * ROW_HEIGHT;
            ui.scroll_into_view("disk-tree", top, top + ROW_HEIGHT, height);
        }
    }
}
