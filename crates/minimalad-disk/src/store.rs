use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

pub const ROOT_NODE: u32 = 0;

/// Compact 48-byte node stored contiguously in a Vec arena (zero per-file heap objects).
#[derive(Debug, Clone, Copy)]
pub struct DiskNode {
    pub name_offset: u32,
    pub name_len: u16,
    pub extension_id: u16,
    pub parent: u32,      // u32::MAX for root
    pub first_child: u32, // u32::MAX if none
    pub next_sibling: u32,
    pub files: u32,
    pub folders: u32,
    pub size: u64,      // logical bytes
    pub allocated: u64, // actual on-disk bytes
    pub modified_filetime: i64,
    pub flags: u8, // bit 0: is_folder, bit 1: is_link, bit 2: is_deleted
}

impl DiskNode {
    pub const FLAG_FOLDER: u8 = 1;
    pub const FLAG_LINK: u8 = 2;
    pub const FLAG_DELETED: u8 = 4;

    #[inline]
    pub fn is_folder(&self) -> bool {
        (self.flags & Self::FLAG_FOLDER) != 0
    }
    #[inline]
    pub fn is_link(&self) -> bool {
        (self.flags & Self::FLAG_LINK) != 0
    }
    #[inline]
    pub fn is_deleted(&self) -> bool {
        (self.flags & Self::FLAG_DELETED) != 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskSort {
    Allocated,
    Size,
    Name,
    Files,
    Folders,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskFileType {
    pub extension: String,
    pub allocated: u64,
    pub size: u64,
    pub files: u64,
    pub share_percent: f64,
}

#[derive(Debug, Clone)]
pub struct DiskScanIssue {
    pub path: String,
    pub message: String,
}

/// Compact arena-backed directory tree with string pool, bottom-up totals,
/// Top-K heap large-file queries, and extension statistics.
pub struct DiskScanTree {
    pub root_path: String,
    pub nodes: Vec<DiskNode>,
    name_pool: String,
    extensions: Vec<String>,
    ext_map: HashMap<String, u16>,
    pub issues: Vec<DiskScanIssue>,
    pub total_issue_count: usize,
    pub was_cancelled: bool,
    pub elapsed_ms: f64,
}

impl DiskScanTree {
    pub fn new(root_path: String) -> Self {
        let mut tree = Self {
            root_path: root_path.clone(),
            nodes: Vec::with_capacity(4096),
            name_pool: String::with_capacity(64 * 1024),
            extensions: vec![String::new()],
            ext_map: HashMap::from([(String::new(), 0)]),
            issues: Vec::new(),
            total_issue_count: 0,
            was_cancelled: false,
            elapsed_ms: 0.0,
        };
        let root_name = root_path
            .trim_end_matches('\\')
            .rsplit('\\')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(&root_path)
            .to_string();
        tree.push_node(u32::MAX, &root_name, 0, 0, 0, true, false);
        tree
    }

    #[allow(clippy::too_many_arguments)]
    pub fn push_node(
        &mut self,
        parent: u32,
        name: &str,
        size: u64,
        allocated: u64,
        modified_filetime: i64,
        is_folder: bool,
        is_link: bool,
    ) -> u32 {
        let name_offset = self.name_pool.len() as u32;
        self.name_pool.push_str(name);
        let name_len = (self.name_pool.len() as u32 - name_offset).min(u16::MAX as u32) as u16;

        let ext_id = if is_folder {
            0
        } else {
            let ext = extension_from(name);
            if let Some(&id) = self.ext_map.get(&ext) {
                id
            } else if self.extensions.len() < u16::MAX as usize {
                let id = self.extensions.len() as u16;
                self.extensions.push(ext.clone());
                self.ext_map.insert(ext, id);
                id
            } else {
                0
            }
        };

        let mut flags = 0u8;
        if is_folder {
            flags |= DiskNode::FLAG_FOLDER;
        }
        if is_link {
            flags |= DiskNode::FLAG_LINK;
        }

        let id = self.nodes.len() as u32;
        let next_sibling = if parent != u32::MAX {
            let prev_first = self.nodes[parent as usize].first_child;
            self.nodes[parent as usize].first_child = id;
            prev_first
        } else {
            u32::MAX
        };

        self.nodes.push(DiskNode {
            name_offset,
            name_len,
            extension_id: ext_id,
            parent,
            first_child: u32::MAX,
            next_sibling,
            files: if is_folder { 0 } else { 1 },
            folders: 0,
            size,
            allocated,
            modified_filetime,
            flags,
        });
        id
    }

    /// Aggregates child totals bottom-up in O(N) time (guaranteed parent_id < child_id).
    pub fn aggregate_totals(&mut self) {
        for i in (1..self.nodes.len()).rev() {
            let n = self.nodes[i];
            if n.is_deleted() || n.parent == u32::MAX {
                continue;
            }
            let p = &mut self.nodes[n.parent as usize];
            p.size = p.size.saturating_add(n.size);
            p.allocated = p.allocated.saturating_add(n.allocated);
            p.files = p.files.saturating_add(n.files);
            p.folders = p
                .folders
                .saturating_add(n.folders + if n.is_folder() { 1 } else { 0 });
        }
    }

    #[inline]
    pub fn name_of(&self, id: u32) -> &str {
        let n = &self.nodes[id as usize];
        let start = n.name_offset as usize;
        let end = (start + n.name_len as usize).min(self.name_pool.len());
        &self.name_pool[start..end]
    }

    #[inline]
    pub fn extension_of(&self, id: u32) -> &str {
        let ext_id = self.nodes[id as usize].extension_id as usize;
        self.extensions.get(ext_id).map_or("", String::as_str)
    }

    /// Reconstructs full filesystem path on demand by walking parent IDs.
    pub fn path_of(&self, id: u32) -> String {
        if id == ROOT_NODE {
            return self.root_path.clone();
        }
        let mut parts = Vec::with_capacity(8);
        let mut cur = id;
        while cur != ROOT_NODE && cur != u32::MAX {
            parts.push(self.name_of(cur));
            cur = self.nodes[cur as usize].parent;
        }
        let mut out = self.root_path.trim_end_matches('\\').to_string();
        for part in parts.into_iter().rev() {
            out.push('\\');
            out.push_str(part);
        }
        out
    }

    pub fn children_sorted(&self, folder_id: u32, sort: DiskSort, ascending: bool) -> Vec<u32> {
        let mut list = Vec::new();
        let mut cur = self.nodes[folder_id as usize].first_child;
        while cur != u32::MAX {
            let n = &self.nodes[cur as usize];
            if !n.is_deleted() {
                list.push(cur);
            }
            cur = n.next_sibling;
        }
        list.sort_by(|&a, &b| {
            let na = &self.nodes[a as usize];
            let nb = &self.nodes[b as usize];
            let ord = match sort {
                DiskSort::Allocated => na.allocated.cmp(&nb.allocated),
                DiskSort::Size => na.size.cmp(&nb.size),
                DiskSort::Files => na.files.cmp(&nb.files),
                DiskSort::Folders => na.folders.cmp(&nb.folders),
                DiskSort::Name => self
                    .name_of(a)
                    .to_ascii_lowercase()
                    .cmp(&self.name_of(b).to_ascii_lowercase()),
            };
            let ord = if ascending { ord } else { ord.reverse() };
            ord.then_with(|| self.name_of(a).cmp(self.name_of(b)))
        });
        list
    }

    /// Finds top `limit` largest files under `folder_id` using a bounded min-heap + subtree pruning.
    pub fn largest_files(
        &self,
        folder_id: u32,
        limit: usize,
        ext_filter: Option<&str>,
        search_lower: Option<&str>,
    ) -> Vec<u32> {
        if limit == 0 || folder_id as usize >= self.nodes.len() {
            return Vec::new();
        }
        let ext_id_filter =
            ext_filter.and_then(|e| self.ext_map.get(&e.to_ascii_lowercase()).copied());
        if ext_filter.is_some() && ext_id_filter.is_none() {
            return Vec::new();
        }

        let mut heap: BinaryHeap<Reverse<(u64, u32)>> = BinaryHeap::with_capacity(limit + 1);
        let mut stack = vec![folder_id];
        while let Some(dir) = stack.pop() {
            let mut cur = self.nodes[dir as usize].first_child;
            while cur != u32::MAX {
                let n = &self.nodes[cur as usize];
                if !n.is_deleted() {
                    if n.is_folder() {
                        // Prune folders smaller than current min in full heap
                        let min_in_heap = if heap.len() >= limit {
                            heap.peek().map_or(0, |r| r.0.0)
                        } else {
                            0
                        };
                        if n.allocated > min_in_heap || heap.len() < limit {
                            stack.push(cur);
                        }
                    } else {
                        let ext_ok = ext_id_filter.is_none_or(|eid| n.extension_id == eid);
                        let search_ok = search_lower
                            .is_none_or(|q| self.name_of(cur).to_ascii_lowercase().contains(q));
                        if ext_ok && search_ok {
                            if heap.len() < limit {
                                heap.push(Reverse((n.allocated, cur)));
                            } else if let Some(&Reverse((min_alloc, _))) = heap.peek()
                                && n.allocated > min_alloc
                            {
                                heap.pop();
                                heap.push(Reverse((n.allocated, cur)));
                            }
                        }
                    }
                }
                cur = n.next_sibling;
            }
        }

        let mut res: Vec<u32> = heap.into_iter().map(|r| r.0.1).collect();
        res.sort_by(|&a, &b| {
            self.nodes[b as usize]
                .allocated
                .cmp(&self.nodes[a as usize].allocated)
                .then_with(|| self.name_of(a).cmp(self.name_of(b)))
        });
        res
    }

    /// Aggregates space by normalized file extension under `folder_id`.
    pub fn file_types(&self, folder_id: u32) -> Vec<DiskFileType> {
        if folder_id as usize >= self.nodes.len() {
            return Vec::new();
        }
        let mut totals = vec![(0u64, 0u64, 0u64); self.extensions.len()]; // (alloc, size, files)
        let mut stack = vec![folder_id];
        while let Some(dir) = stack.pop() {
            let mut cur = self.nodes[dir as usize].first_child;
            while cur != u32::MAX {
                let n = &self.nodes[cur as usize];
                if !n.is_deleted() {
                    if n.is_folder() {
                        stack.push(cur);
                    } else {
                        let slot = &mut totals[n.extension_id as usize];
                        slot.0 = slot.0.saturating_add(n.allocated);
                        slot.1 = slot.1.saturating_add(n.size);
                        slot.2 = slot.2.saturating_add(1);
                    }
                }
                cur = n.next_sibling;
            }
        }
        let folder_alloc = self.nodes[folder_id as usize].allocated.max(1) as f64;
        let mut out: Vec<DiskFileType> = totals
            .into_iter()
            .enumerate()
            .filter(|(_, (_, _, f))| *f > 0)
            .map(|(eid, (allocated, size, files))| DiskFileType {
                extension: self.extensions[eid].clone(),
                allocated,
                size,
                files,
                share_percent: (allocated as f64 / folder_alloc * 100.0).clamp(0.0, 100.0),
            })
            .collect();
        out.sort_by(|a, b| {
            b.allocated
                .cmp(&a.allocated)
                .then_with(|| b.files.cmp(&a.files))
                .then_with(|| a.extension.cmp(&b.extension))
        });
        out
    }

    /// Marks `node_id` and its descendants deleted and subtracts totals from all ancestors.
    pub fn remove_node(&mut self, node_id: u32) {
        if node_id == ROOT_NODE || node_id as usize >= self.nodes.len() {
            return;
        }
        if self.nodes[node_id as usize].is_deleted() {
            return;
        }
        let n = self.nodes[node_id as usize];
        let delta_size = n.size;
        let delta_alloc = n.allocated;
        let delta_files = n.files;
        let delta_folders = n.folders + if n.is_folder() { 1 } else { 0 };

        // Mark subtree deleted
        let mut stack = vec![node_id];
        while let Some(id) = stack.pop() {
            self.nodes[id as usize].flags |= DiskNode::FLAG_DELETED;
            let mut c = self.nodes[id as usize].first_child;
            while c != u32::MAX {
                stack.push(c);
                c = self.nodes[c as usize].next_sibling;
            }
        }

        // Subtract from ancestors
        let mut cur = n.parent;
        while cur != u32::MAX {
            let p = &mut self.nodes[cur as usize];
            p.size = p.size.saturating_sub(delta_size);
            p.allocated = p.allocated.saturating_sub(delta_alloc);
            p.files = p.files.saturating_sub(delta_files);
            p.folders = p.folders.saturating_sub(delta_folders);
            cur = p.parent;
        }
    }
}

/// Normalizes a file extension matching C# `DiskScanTree.ExtensionFrom`:
/// lowercase with leading dot, max 16 chars, no whitespace, dotfiles like `.gitignore` -> `""`.
pub fn extension_from(name: &str) -> String {
    let Some(dot) = name.rfind('.') else {
        return String::new();
    };
    if dot == 0 || dot + 1 >= name.len() {
        return String::new();
    }
    let ext = &name[dot..];
    if ext.len() > 16 || ext.bytes().any(|b| b.is_ascii_whitespace()) {
        return String::new();
    }
    ext.to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_normalization_matches_csharp() {
        assert_eq!(extension_from("video.MP4"), ".mp4");
        assert_eq!(extension_from("archive.tar.gz"), ".gz");
        assert_eq!(extension_from(".gitignore"), "");
        assert_eq!(extension_from("README"), "");
        assert_eq!(extension_from("trailing."), "");
        assert_eq!(extension_from("bad.ext name"), "");
        assert_eq!(extension_from("file.averylongextensionname"), "");
    }
}
