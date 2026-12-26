//! The result of a scan, kept in memory.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::ops::Range;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use minimalad_core::time::Ticks;
use windows::Win32::Foundation::LPARAM;
use windows::Win32::Globalization::{LCMAP_SORTKEY, LCMapStringEx, NORM_IGNORECASE};
use windows::core::PCWSTR;

use crate::deletion::is_protected;
use crate::store::{Blocks, EncodedName, NamePool};

/// A place in the tree. Stays the same until the tree is dropped, also when other nodes are removed.
pub type NodeId = u32;

/// The scanned folder itself.
pub const ROOT: NodeId = 0;

const NO_PARENT: u32 = u32::MAX;
const FOLDER: u32 = 1 << 31;
const LINK: u32 = 1 << 30;
const DELETED: u32 = 1 << 29;
/// Where the [`DiskMarks`] are.
const MARKS_AT: u32 = 25;
const PLACE: u32 = (1 << MARKS_AT) - 1;
const FILETIME_MINUTE: i64 = 600_000_000;

/// Why the space of a file can be other than its size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiskMarks(u8);

impl DiskMarks {
    pub const COMPRESSED: Self = Self(1);
    pub const SPARSE: Self = Self(2);
    /// In the cloud. Opening it would download it.
    pub const CLOUD: Self = Self(4);
    /// Another name of a file that is counted elsewhere.
    pub const HARD_LINK: Self = Self(8);

    pub fn has(self, mark: Self) -> bool {
        self.0 & mark.0 != 0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub(crate) fn set(&mut self, mark: Self, on: bool) {
        self.0 |= if on { mark.0 } else { 0 };
    }

    fn bits(self) -> u32 {
        u32::from(self.0) << MARKS_AT
    }
}

/// Which number decides about shares, the largest files and the areas of the treemap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Measure {
    #[default]
    Allocated,
    Size,
}

/// 32 bytes for each file or folder, besides its name.
#[derive(Clone, Copy)]
pub(crate) struct Node {
    /// Place in the pool of names.
    pub name: u32,
    /// Always lower than the node's own index.
    pub parent: u32,
    /// For a folder, everything in it.
    pub size: u64,
    pub allocated: u64,
    /// Minutes since 1601, which is as exact as the UI shows it.
    modified: u32,
    /// Flags, and the place in the list of folders or of extensions.
    extra: u32,
}

/// What only folders need. The numbers include everything below, and the folder itself.
#[derive(Clone, Copy)]
pub(crate) struct FolderInfo {
    /// The children are stored next to each other.
    pub first_child: u32,
    pub child_count: u32,
    pub files: u32,
    pub folders: u32,
}

impl Node {
    pub fn file(name: u32, parent: u32, size: u64, allocated: u64, modified: i64, extension: u16, link: bool) -> Self {
        let extra = u32::from(extension) | if link { LINK } else { 0 };
        Self { name, parent, size, allocated, modified: minutes(modified), extra }
    }

    pub fn marked(mut self, marks: DiskMarks) -> Self {
        self.extra |= marks.bits();
        self
    }

    fn folder(name: u32, parent: u32, modified: i64, place: u32, link: bool) -> Self {
        let extra = place | FOLDER | if link { LINK } else { 0 };
        Self { name, parent, size: 0, allocated: 0, modified: minutes(modified), extra }
    }

    fn is_folder(&self) -> bool {
        self.extra & FOLDER != 0
    }

    fn is_deleted(&self) -> bool {
        self.extra & DELETED != 0
    }

    fn place(&self) -> usize {
        (self.extra & PLACE) as usize
    }
}

fn minutes(filetime: i64) -> u32 {
    u32::try_from(filetime / FILETIME_MINUTE).unwrap_or(0)
}

/// The nodes and names while they are collected.
pub(crate) struct Arena {
    pub nodes: Blocks<Node>,
    pub folders: Blocks<FolderInfo>,
    pub names: NamePool,
    /// The first entry is for files without an extension.
    pub extensions: Vec<Box<str>>,
}

impl Arena {
    pub fn new(root_name: &OsStr) -> Option<Self> {
        let mut arena = Self {
            nodes: Blocks::new(),
            folders: Blocks::new(),
            names: NamePool::new(),
            extensions: vec![Box::default()],
        };
        arena.add_folder(EncodedName::new(root_name), NO_PARENT, 0, false, DiskMarks::default())?;
        Some(arena)
    }

    pub fn has_room(&self, items: usize) -> bool {
        self.nodes.len() + items < NO_PARENT as usize && self.folders.len() + items < PLACE as usize
    }

    pub fn add_folder(
        &mut self,
        name: EncodedName,
        parent: u32,
        modified: i64,
        link: bool,
        marks: DiskMarks,
    ) -> Option<()> {
        let name = self.names.add(name)?;
        let place = self.folders.len() as u32;
        self.folders.push(FolderInfo { first_child: 0, child_count: 0, files: 0, folders: 1 });
        self.nodes.push(Node::folder(name, parent, modified, place, link).marked(marks));
        Some(())
    }

    pub fn set_children(&mut self, folder: NodeId, children: Range<u32>) {
        let place = self.nodes[folder as usize].place();
        let info = &mut self.folders[place];
        info.first_child = children.start;
        info.child_count = children.end - children.start;
    }

    pub fn name(&self, index: NodeId) -> &OsStr {
        self.names.get(self.nodes[index as usize].name).as_os_str()
    }

    /// The path below one of the folders that contain the node.
    pub fn path_below(&self, index: NodeId, folder: NodeId) -> OsString {
        let mut parts = Vec::new();
        let mut i = index;
        while i != ROOT && i != folder {
            parts.push(self.name(i));
            i = self.nodes[i as usize].parent;
        }
        let mut path = OsString::with_capacity(parts.iter().map(|p| p.len() + 1).sum());
        for part in parts.iter().rev() {
            if !path.is_empty() {
                path.push("\\");
            }
            path.push(part);
        }
        path
    }

    pub fn path(&self, root: &Path, index: NodeId) -> PathBuf {
        if index == ROOT {
            return root.to_owned();
        }
        // Put together by hand, because `PathBuf::push` gives some names a meaning.
        let mut path = root.as_os_str().to_owned();
        if !path.as_encoded_bytes().ends_with(b"\\") {
            path.push("\\");
        }
        path.push(self.path_below(index, ROOT));
        path.into()
    }

    pub fn add_extension(&mut self, extension: &str, known: &mut HashMap<Box<str>, u16>) -> u16 {
        if let Some(index) = known.get(extension) {
            return *index;
        }
        match u16::try_from(self.extensions.len()) {
            Ok(index) if index < u16::MAX => {
                self.extensions.push(extension.into());
                known.insert(extension.into(), index);
                index
            }
            _ => 0,
        }
    }
}

/// A file or folder. The numbers of a folder include everything in it, and the folder itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskNode {
    /// `None` for the root.
    pub parent: Option<NodeId>,
    pub child_count: u32,
    pub files: u32,
    pub folders: u32,
    pub size: u64,
    /// The space taken on the disk.
    pub allocated: u64,
    /// UTC, exact to the minute. `None` when the file system does not know it, and for the root.
    pub modified: Option<Ticks>,
    pub is_folder: bool,
    pub is_link: bool,
    pub marks: DiskMarks,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskScanIssue {
    pub path: PathBuf,
    /// The text of Windows in its display language.
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DiskFileType {
    /// With the dot and in lower case, or empty.
    pub extension: String,
    pub size: u64,
    pub allocated: u64,
    pub files: u32,
    /// Share of the folder's space, from 0 to 100.
    pub percent: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiskSort {
    Name,
    Size,
    #[default]
    Allocated,
    Items,
    Files,
    Folders,
}

/// The first children of a folder in some order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChildPage {
    pub items: Vec<NodeId>,
    /// How many there are without the limit.
    pub total: usize,
}

/// One bit for each node of a tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchMask(Vec<u64>);

impl SearchMask {
    /// False for nodes that were added after the search.
    pub fn contains(&self, index: NodeId) -> bool {
        self.0.get(index as usize / 64).is_some_and(|bits| bits >> (index % 64) & 1 != 0)
    }

    fn insert(&mut self, index: usize) {
        self.0[index / 64] |= 1 << (index % 64);
    }
}

/// There are more names than a tree can hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TreeFull;

/// The result of a scan. Reading is possible from several threads; for changes, the owner puts it behind a lock.
pub struct DiskScanTree {
    root_path: PathBuf,
    arena: Arena,
    issues: Vec<DiskScanIssue>,
    issue_count: usize,
    was_cancelled: bool,
    duration: Duration,
    measure: Measure,
}

impl DiskScanTree {
    pub(crate) fn new(
        root_path: PathBuf,
        mut arena: Arena,
        issues: Vec<DiskScanIssue>,
        issue_count: usize,
        was_cancelled: bool,
    ) -> Self {
        // Children come after their folder, so going backwards completes every folder before it is added to its parent.
        for i in (1..arena.nodes.len()).rev() {
            let node = arena.nodes[i];
            let (files, folders) = counts(&arena, &node);
            let parent = &mut arena.nodes[node.parent as usize];
            parent.size += node.size;
            parent.allocated += node.allocated;
            let place = parent.place();
            arena.folders[place].files += files;
            arena.folders[place].folders += folders;
        }
        Self {
            root_path,
            arena,
            issues,
            issue_count,
            was_cancelled,
            duration: Duration::ZERO,
            measure: Measure::Allocated,
        }
    }

    pub(crate) fn set_duration(&mut self, duration: Duration) {
        self.duration = duration;
    }

    pub fn root_path(&self) -> &Path {
        &self.root_path
    }

    /// The first few hundred problems. [`Self::issue_count`] has the total.
    pub fn issues(&self) -> &[DiskScanIssue] {
        &self.issues
    }

    pub fn issue_count(&self) -> usize {
        self.issue_count
    }

    pub fn was_cancelled(&self) -> bool {
        self.was_cancelled
    }

    pub fn duration(&self) -> Duration {
        self.duration
    }

    pub fn measure(&self) -> Measure {
        self.measure
    }

    pub fn set_measure(&mut self, measure: Measure) {
        self.measure = measure;
    }

    /// The size or the space on the disk, depending on [`Self::measure`].
    pub fn amount(&self, index: NodeId) -> u64 {
        self.measured(self.raw(index))
    }

    fn measured(&self, node: &Node) -> u64 {
        match self.measure {
            Measure::Allocated => node.allocated,
            Measure::Size => node.size,
        }
    }

    /// Memory taken by the tree.
    pub fn memory_bytes(&self) -> usize {
        self.arena.nodes.bytes() + self.arena.folders.bytes() + self.arena.names.bytes()
    }

    fn raw(&self, index: NodeId) -> &Node {
        &self.arena.nodes[index as usize]
    }

    fn info(&self, node: &Node) -> Option<&FolderInfo> {
        node.is_folder().then(|| &self.arena.folders[node.place()])
    }

    /// The places of all children, also of the removed ones.
    pub(crate) fn child_range(&self, index: NodeId) -> Range<u32> {
        self.info(self.raw(index)).map_or(0..0, |f| f.first_child..f.first_child + f.child_count)
    }

    pub(crate) fn existing_children(&self, index: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.child_range(index).filter(|i| !self.raw(*i).is_deleted())
    }

    pub fn node(&self, index: NodeId) -> DiskNode {
        let node = self.raw(index);
        let (files, folders) = counts(&self.arena, node);
        DiskNode {
            parent: (node.parent != NO_PARENT).then_some(node.parent),
            child_count: self.info(node).map_or(0, |f| f.child_count),
            files,
            folders,
            size: node.size,
            allocated: node.allocated,
            modified: (node.modified > 0)
                .then(|| Ticks::from_filetime(u64::from(node.modified) * FILETIME_MINUTE as u64)),
            is_folder: node.is_folder(),
            is_link: node.extra & LINK != 0,
            marks: DiskMarks((node.extra >> MARKS_AT & 0xF) as u8),
        }
    }

    pub fn exists(&self, index: NodeId) -> bool {
        (index as usize) < self.arena.nodes.len() && !self.raw(index).is_deleted()
    }

    pub fn is_folder(&self, index: NodeId) -> bool {
        self.raw(index).is_folder()
    }

    pub fn allocated(&self, index: NodeId) -> u64 {
        self.raw(index).allocated
    }

    /// The name for showing. Names that are not valid Unicode are only exact in [`Self::path_of`].
    pub fn name_of(&self, index: NodeId) -> String {
        self.arena.name(index).to_string_lossy().into_owned()
    }

    pub fn extension_of(&self, index: NodeId) -> &str {
        let node = self.raw(index);
        if node.is_folder() { "" } else { &self.arena.extensions[node.place()] }
    }

    /// The folder itself, or the folder that contains the file.
    pub fn folder_of(&self, index: NodeId) -> NodeId {
        let node = self.raw(index);
        if node.is_folder() { index } else { node.parent }
    }

    /// The folders that contain the node, from the nearest to the root.
    pub fn ancestors(&self, index: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let parent = |i: NodeId| Some(self.raw(i).parent).filter(|p| *p != NO_PARENT);
        std::iter::successors(parent(index), move |i| parent(*i))
    }

    pub fn path_of(&self, index: NodeId) -> PathBuf {
        self.arena.path(&self.root_path, index)
    }

    /// The path below one of the folders that contain the node.
    pub fn path_below(&self, index: NodeId, folder: NodeId) -> String {
        self.arena.path_below(index, folder).to_string_lossy().into_owned()
    }

    /// The share of the parent folder's space, from 0 to 100.
    pub fn percent_of_parent(&self, index: NodeId) -> f64 {
        let node = self.raw(index);
        if node.parent == NO_PARENT { 100.0 } else { percent(self.measured(node), self.amount(node.parent)) }
    }

    pub fn percent_of(&self, index: NodeId, folder: NodeId) -> f64 {
        percent(self.amount(index), self.amount(folder))
    }

    pub fn has_children(&self, index: NodeId) -> bool {
        self.existing_children(index).next().is_some()
    }

    /// Whether the user may delete this. The root and what Windows needs cannot be deleted.
    pub fn can_delete(&self, index: NodeId) -> bool {
        index != ROOT && self.exists(index) && !is_protected(&self.path_of(index))
    }

    /// The nodes of a selection that are not inside another selected folder, which they would go with. Those that take
    /// the most space come first.
    pub fn top_level(&self, selection: impl IntoIterator<Item = NodeId>) -> Vec<NodeId> {
        let wanted: HashSet<NodeId> = selection.into_iter().filter(|i| self.exists(*i)).collect();
        let mut top: Vec<_> =
            wanted.iter().copied().filter(|i| !self.ancestors(*i).any(|p| wanted.contains(&p))).collect();
        top.sort_unstable_by_key(|i| (Reverse(self.allocated(*i)), *i));
        top
    }

    /// The children in the given order; equal ones by name.
    ///
    /// `only` leaves out what a search did not find, and `limit` keeps a very long folder from being sorted by name
    /// when only its beginning is shown.
    pub fn children(
        &self,
        index: NodeId,
        sort: DiskSort,
        ascending: bool,
        only: Option<&SearchMask>,
        limit: usize,
    ) -> ChildPage {
        let children = self.existing_children(index).filter(|i| only.is_none_or(|o| o.contains(*i)));
        let direction = |order: std::cmp::Ordering| if ascending { order } else { order.reverse() };
        let mut items: Vec<NodeId>;
        if sort == DiskSort::Name {
            let mut keyed: Vec<_> = children.map(|i| (self.sort_key(i), i)).collect();
            keyed.sort_by(|a, b| direction(a.0.cmp(&b.0)));
            items = keyed.into_iter().map(|(_, i)| i).collect();
        } else {
            let mut valued: Vec<_> = children.map(|i| (self.sort_value(i, sort), i)).collect();
            valued.sort_unstable_by(|a, b| direction(a.0.cmp(&b.0)).then(a.1.cmp(&b.1)));
            let mut shown = 0;
            for run in valued.chunk_by_mut(|a, b| a.0 == b.0) {
                if shown >= limit {
                    break;
                }
                shown += run.len();
                if run.len() > 1 {
                    run.sort_by_cached_key(|(_, i)| self.sort_key(*i));
                }
            }
            items = valued.into_iter().map(|(_, i)| i).collect();
        }
        let total = items.len();
        items.truncate(limit);
        items.shrink_to_fit();
        ChildPage { items, total }
    }

    fn sort_value(&self, index: NodeId, sort: DiskSort) -> u64 {
        let node = self.raw(index);
        let (files, folders) = counts(&self.arena, node);
        match sort {
            DiskSort::Size => node.size,
            DiskSort::Allocated => node.allocated,
            DiskSort::Files => files.into(),
            DiskSort::Folders => folders.into(),
            DiskSort::Items | DiskSort::Name => u64::from(files) + u64::from(folders),
        }
    }

    /// Bytes that sort like the names in the language of the user, without regard to case.
    fn sort_key(&self, index: NodeId) -> Vec<u8> {
        let name: Vec<u16> = self.arena.name(index).encode_wide().collect();
        let mut key = [0u16; 4096];
        // SAFETY: both slices carry their length. For a sort key, that of the target counts bytes, so half stays unused.
        let length = unsafe {
            LCMapStringEx(
                PCWSTR::null(),
                LCMAP_SORTKEY | NORM_IGNORECASE.0,
                &name,
                Some(&mut key),
                None,
                None,
                LPARAM::default(),
            )
        };
        if length <= 0 {
            return name.iter().flat_map(|c| c.to_be_bytes()).collect();
        }
        key.iter().flat_map(|c| c.to_le_bytes()).take(length as usize).collect()
    }

    /// The extensions in a folder and everything below it, those that take the most space first.
    pub fn file_types(&self, folder: NodeId) -> Vec<DiskFileType> {
        let mut totals = vec![(0u64, 0u64, 0u32); self.arena.extensions.len()];
        let mut pending = Vec::from([std::ops::Range { start: folder, end: folder + 1 }]);
        while let Some(range) = pending.pop() {
            for i in range {
                let node = self.raw(i);
                if node.is_deleted() {
                    continue;
                }
                if node.is_folder() {
                    pending.push(self.child_range(i));
                } else {
                    let total = &mut totals[node.place()];
                    total.0 += node.size;
                    total.1 += node.allocated;
                    total.2 += 1;
                }
            }
        }
        let all = self.amount(folder);
        let by_size = self.measure == Measure::Size;
        let mut types: Vec<_> = totals
            .into_iter()
            .zip(&self.arena.extensions)
            .filter(|((_, _, files), _)| *files > 0)
            .map(|((size, allocated, files), extension)| DiskFileType {
                extension: extension.to_string(),
                size,
                allocated,
                files,
                percent: percent(if by_size { size } else { allocated }, all),
            })
            .collect();
        types.sort_by(|a, b| {
            let amount = |t: &DiskFileType| if by_size { t.size } else { t.allocated };
            amount(b).cmp(&amount(a)).then(b.files.cmp(&a.files)).then_with(|| a.extension.cmp(&b.extension))
        });
        types
    }

    /// The files that take the most space in a folder and everything below it, largest first.
    ///
    /// `extension` is `None` for all, or empty for files without one. `search` is a part of the name, or empty.
    pub fn largest_files(&self, folder: NodeId, extension: Option<&str>, search: &str, limit: usize) -> Vec<NodeId> {
        let wanted = match extension {
            None => None,
            Some(e) => match self.arena.extensions.iter().position(|x| **x == *e) {
                None => return Vec::new(),
                place => place,
            },
        };
        if limit == 0 {
            return Vec::new();
        }
        let search = (!search.is_empty()).then(|| Matcher::new(search));
        // The smallest file comes out first, to make room for a larger one.
        let mut largest = BinaryHeap::with_capacity(limit.min(4096) + 1);
        let mut pending = Vec::from([std::ops::Range { start: folder, end: folder + 1 }]);
        while let Some(range) = pending.pop() {
            for i in range {
                let node = self.raw(i);
                let is_small = largest.len() == limit
                    && largest.peek().is_some_and(|Reverse((smallest, _))| self.measured(node) <= *smallest);
                if node.is_deleted() || is_small {
                    continue;
                }
                if node.is_folder() {
                    pending.push(self.child_range(i));
                    continue;
                }
                if wanted.is_some_and(|w| w != node.place())
                    || search.as_ref().is_some_and(|s| !s.matches(self.arena.name(i)))
                {
                    continue;
                }
                if largest.len() == limit {
                    largest.pop();
                }
                largest.push(Reverse((self.measured(node), i)));
            }
        }
        let mut files: Vec<_> = largest.into_iter().map(|Reverse((_, i))| i).collect();
        files.sort_by_cached_key(|i| (Reverse(self.amount(*i)), self.sort_key(*i)));
        files
    }

    /// Which nodes to show for a search: those with the text in their name, the folders that lead to them, and
    /// everything in folders that match.
    pub fn search(&self, text: &str) -> SearchMask {
        let count = self.arena.nodes.len();
        let mut show = SearchMask(vec![0; count.div_ceil(64)]);
        let matcher = Matcher::new(text);
        for i in 1..count {
            let node = &self.arena.nodes[i];
            if !node.is_deleted() && (show.contains(node.parent) || matcher.matches(self.arena.name(i as u32))) {
                show.insert(i);
            }
        }
        for i in (1..count).rev() {
            if show.contains(i as u32) {
                show.insert(self.arena.nodes[i].parent as usize);
            }
        }
        show
    }

    /// Takes a deleted file or folder out of the tree and out of all totals.
    pub fn remove(&mut self, index: NodeId) {
        if index == ROOT || !self.exists(index) {
            return;
        }
        self.take_from_parents(index);
        self.mark_deleted(index..index + 1);
    }

    /// Puts the result of a new scan in the place of a folder. Fails without changing anything when there is no room.
    pub fn replace(&mut self, index: NodeId, scan: &DiskScanTree) -> Result<(), TreeFull> {
        if !self.exists(index) || !self.is_folder(index) {
            return Ok(());
        }
        if !self.arena.has_room(scan.arena.nodes.len()) || !self.arena.names.has_room_for(&scan.arena.names) {
            return Err(TreeFull);
        }
        let mut known: HashMap<Box<str>, u16> =
            self.arena.extensions.iter().enumerate().map(|(i, e)| (e.clone(), i as u16)).collect();
        let extensions: Vec<u16> =
            scan.arena.extensions.iter().map(|e| self.arena.add_extension(e, &mut known)).collect();

        // The new root is this folder, so the first new node is the one after it.
        let offset = self.arena.nodes.len() as u32 - 1;
        for i in 1..scan.arena.nodes.len() {
            let mut node = scan.arena.nodes[i];
            node.name = self.arena.names.add(scan.arena.names.get(node.name)).ok_or(TreeFull)?;
            node.parent = if node.parent == ROOT { index } else { node.parent + offset };
            let flags = node.extra & !PLACE;
            node.extra = flags
                | if node.is_folder() {
                    let mut info = scan.arena.folders[node.place()];
                    info.first_child += offset;
                    self.arena.folders.push(info);
                    self.arena.folders.len() as u32 - 1
                } else {
                    u32::from(extensions[node.place()])
                };
            self.arena.nodes.push(node);
        }

        self.take_from_parents(index);
        self.mark_deleted(self.child_range(index));
        let root = scan.arena.nodes[0];
        let mut info = scan.arena.folders[root.place()];
        info.first_child += offset;
        let target = &mut self.arena.nodes[index as usize];
        target.size = root.size;
        target.allocated = root.allocated;
        let place = target.place();
        self.arena.folders[place] = info;
        self.change_parents(index, |total, part| total + part, |total, part| total + part);
        Ok(())
    }

    fn take_from_parents(&mut self, index: NodeId) {
        self.change_parents(index, |total, part| total - part, |total, part| total - part);
    }

    fn change_parents(&mut self, index: NodeId, bytes: fn(u64, u64) -> u64, items: fn(u32, u32) -> u32) {
        let node = *self.raw(index);
        let (files, folders) = counts(&self.arena, &node);
        let mut parent = node.parent;
        while parent != NO_PARENT {
            let folder = &mut self.arena.nodes[parent as usize];
            folder.size = bytes(folder.size, node.size);
            folder.allocated = bytes(folder.allocated, node.allocated);
            parent = folder.parent;
            let info = &mut self.arena.folders[folder.place()];
            info.files = items(info.files, files);
            info.folders = items(info.folders, folders);
        }
    }

    fn mark_deleted(&mut self, nodes: Range<u32>) {
        let mut pending = vec![nodes];
        while let Some(range) = pending.pop() {
            for i in range {
                self.arena.nodes[i as usize].extra |= DELETED;
                pending.push(self.child_range(i));
            }
        }
    }
}

/// Files and folders of a node, with the node itself.
fn counts(arena: &Arena, node: &Node) -> (u32, u32) {
    if node.is_folder() {
        let info = &arena.folders[node.place()];
        (info.files, info.folders)
    } else {
        (1, 0)
    }
}

fn percent(part: u64, whole: u64) -> f64 {
    if whole > 0 { (100.0 * part as f64 / whole as f64).clamp(0.0, 100.0) } else { 0.0 }
}

/// The end of a name with the dot, when it can be an extension.
pub(crate) fn ending(name: &OsStr) -> Option<&OsStr> {
    let bytes = name.as_encoded_bytes();
    let dot = bytes.iter().rposition(|b| *b == b'.')?;
    let ending = &bytes[dot + 1..];
    // Names such as ".gitignore" have no extension.
    if dot == 0 || ending.is_empty() || ending.len() > 48 || ending.contains(&b' ') || ending.contains(&b'\t') {
        return None;
    }
    // SAFETY: cut directly before an ASCII character, which is allowed.
    let ending = unsafe { OsStr::from_encoded_bytes_unchecked(&bytes[dot..]) };
    (bytes.len() - dot <= 17 || ending.encode_wide().count() <= 17).then_some(ending)
}

/// The extension with the dot and in lower case. Empty for names such as ".gitignore", and for endings that are none.
pub fn extension_from(name: &OsStr) -> String {
    ending(name).map_or_else(String::new, |e| e.to_string_lossy().chars().map(lower).collect())
}

fn lower(c: char) -> char {
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(one), None) => one,
        _ => c,
    }
}

fn upper(c: char) -> char {
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(one), None) => one,
        _ => c,
    }
}

/// Finds a text in names without regard to case.
struct Matcher {
    ascii: Option<String>,
    folded: Vec<char>,
}

impl Matcher {
    fn new(text: &str) -> Self {
        Self { ascii: text.is_ascii().then(|| text.to_owned()), folded: text.chars().map(upper).collect() }
    }

    fn matches(&self, name: &OsStr) -> bool {
        if let Some(text) = &self.ascii {
            // Bytes of other characters are never ASCII, so there is no need to decode.
            let text = text.as_bytes();
            let Some(first) = text.first() else { return true };
            return name
                .as_encoded_bytes()
                .windows(text.len())
                .any(|w| w[0].eq_ignore_ascii_case(first) && w.eq_ignore_ascii_case(text));
        }
        let name: Vec<char> = name.to_string_lossy().chars().map(upper).collect();
        name.windows(self.folded.len()).any(|w| w == self.folded)
    }
}

/// Always the same number below `count` for the same extension, to choose a color.
pub fn extension_color(extension: &str, count: usize) -> usize {
    let hash = extension.encode_utf16().fold(2_166_136_261u32, |h, c| (h ^ u32::from(c)).wrapping_mul(16_777_619));
    hash as usize % count.max(1)
}
