//! Squarified treemap: nested rectangles whose area is the space that files and folders take.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use crate::tree::{DiskScanTree, NodeId};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn area(&self) -> f32 {
        self.width * self.height
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TreemapRect {
    pub id: NodeId,
    pub rect: Rect,
    /// 0 for the direct children of the folder.
    pub depth: u16,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TreemapOptions {
    /// The largest folders are filled first, so what is left out is always small.
    pub max_items: usize,
    /// Anything smaller is left out, and the folder shows through in its place.
    pub min_area: f32,
    pub max_depth: u16,
    /// Space around the content of a folder.
    pub padding: f32,
    /// Extra space above it, for the name.
    pub header: f32,
}

impl Default for TreemapOptions {
    fn default() -> Self {
        Self { max_items: 4000, min_area: 24.0, max_depth: 12, padding: 2.0, header: 16.0 }
    }
}

/// A folder that can still be filled.
struct Open {
    id: NodeId,
    inner: Rect,
    depth: u16,
}

impl PartialEq for Open {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for Open {}
impl PartialOrd for Open {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Open {
    fn cmp(&self, other: &Self) -> Ordering {
        self.inner.area().total_cmp(&other.inner.area()).then(other.id.cmp(&self.id))
    }
}

/// Lays out the content of a folder. A folder always comes before what is inside it, so drawing in this order works, and
/// the last rectangle that contains a point is the one below the mouse.
pub fn layout(tree: &DiskScanTree, folder: NodeId, area: Rect, options: &TreemapOptions) -> Vec<TreemapRect> {
    let mut result = Vec::new();
    let mut open = BinaryHeap::from([Open { id: folder, inner: area, depth: 0 }]);
    let min_area = f64::from(options.min_area.max(0.01));
    while let Some(Open { id, inner, depth }) = open.pop() {
        let total = tree.amount(id);
        let space = f64::from(inner.width) * f64::from(inner.height);
        if total == 0 || space < min_area || inner.width <= 0.0 || inner.height <= 0.0 {
            continue;
        }
        let scale = space / total as f64;
        let mut children: Vec<(f64, NodeId)> = tree
            .existing_children(id)
            .map(|i| (tree.amount(i) as f64 * scale, i))
            .filter(|(size, _)| *size >= min_area)
            .collect();
        children.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        children.truncate(options.max_items - result.len());
        squarify(&children, inner, |id, rect| {
            result.push(TreemapRect { id, rect, depth });
            let inner = Rect {
                x: rect.x + options.padding,
                y: rect.y + options.padding + options.header,
                width: rect.width - 2.0 * options.padding,
                height: rect.height - 2.0 * options.padding - options.header,
            };
            if depth + 1 < options.max_depth && tree.is_folder(id) && inner.width > 0.0 && inner.height > 0.0 {
                open.push(Open { id, inner, depth: depth + 1 });
            }
        });
        if result.len() >= options.max_items {
            break;
        }
    }
    result
}

/// Places areas, largest first, in rows along the shorter side. A row grows as long as its rectangles come closer to
/// squares (Bruls, Huizing and van Wijk).
fn squarify(items: &[(f64, NodeId)], area: Rect, mut place: impl FnMut(NodeId, Rect)) {
    let (mut x, mut y) = (f64::from(area.x), f64::from(area.y));
    let (mut width, mut height) = (f64::from(area.width), f64::from(area.height));
    let mut rest = items;
    while !rest.is_empty() && width > 0.0 && height > 0.0 {
        let side = width.min(height);
        let (mut sum, mut worst, mut count) = (0.0, f64::INFINITY, 0);
        for (size, _) in rest {
            let next = sum + size;
            // The first is the largest of the row, this one the smallest.
            let ratio = (side * side * rest[0].0 / (next * next)).max(next * next / (side * side * size));
            if ratio > worst {
                break;
            }
            (sum, worst, count) = (next, ratio, count + 1);
        }
        let (row, later) = rest.split_at(count);
        rest = later;
        let thickness = sum / side;
        let mut at = 0.0;
        for (size, id) in row {
            let length = size / thickness;
            let (x, y, width, height) =
                if width >= height { (x, y + at, thickness, length) } else { (x + at, y, length, thickness) };
            place(*id, Rect { x: x as f32, y: y as f32, width: width as f32, height: height as f32 });
            at += length;
        }
        if width >= height {
            x += thickness;
            width -= thickness;
        } else {
            y += thickness;
            height -= thickness;
        }
    }
}
