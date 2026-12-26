use crate::store::DiskScanTree;

#[derive(Debug, Clone, Copy, Default)]
pub struct TreemapRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Debug, Clone)]
pub struct TreemapTile {
    pub node_id: u32,
    pub name: String,
    pub allocated: u64,
    pub share_percent: f64,
    pub is_folder: bool,
    pub rect: TreemapRect,
    pub color_index: usize,
}

/// Computes a squarified Treemap layout (Bruls, Huizing, van Wijk) for children of `folder_id`.
/// Minimizes tile aspect ratios so every block is clean, legible, and clickable.
pub fn compute_treemap(
    tree: &DiskScanTree,
    folder_id: u32,
    bounds: TreemapRect,
    max_tiles: usize,
) -> Vec<TreemapTile> {
    if bounds.w <= 4.0 || bounds.h <= 4.0 || folder_id as usize >= tree.nodes.len() {
        return Vec::new();
    }
    let children = tree.children_sorted(folder_id, crate::store::DiskSort::Allocated, false);
    let items: Vec<(u32, u64)> = children
        .into_iter()
        .filter_map(|id| {
            let a = tree.nodes[id as usize].allocated;
            if a > 0 { Some((id, a)) } else { None }
        })
        .take(max_tiles.max(1))
        .collect();

    let total: u64 = items.iter().map(|&(_, a)| a).sum();
    if total == 0 {
        return Vec::new();
    }

    let total_area = (bounds.w * bounds.h) as f64;
    let weighted: Vec<(u32, u64, f64)> = items
        .into_iter()
        .map(|(id, a)| (id, a, (a as f64 / total as f64) * total_area))
        .collect();

    let mut tiles = Vec::with_capacity(weighted.len());
    let mut rem = bounds;
    let mut i = 0usize;
    let mut color_idx = 0usize;

    while i < weighted.len() && rem.w > 1.0 && rem.h > 1.0 {
        let short_side = rem.w.min(rem.h) as f64;
        let mut row = vec![weighted[i]];
        let mut row_area = weighted[i].2;
        i += 1;

        while i < weighted.len() {
            let next = weighted[i];
            let cur_worst = worst_aspect(&row, row_area, short_side);
            row.push(next);
            let next_area = row_area + next.2;
            let next_worst = worst_aspect(&row, next_area, short_side);
            if next_worst <= cur_worst {
                row_area = next_area;
                i += 1;
            } else {
                row.pop();
                break;
            }
        }

        // Lay out row along the shorter edge of `rem`
        let horizontal_strip = rem.w >= rem.h;
        let strip_thickness = (row_area / short_side).max(1.0) as f32;
        let mut cursor = if horizontal_strip { rem.y } else { rem.x };

        for (id, alloc, area) in row {
            let len = (area / strip_thickness as f64).max(1.0) as f32;
            let tile_rect = if horizontal_strip {
                TreemapRect {
                    x: rem.x,
                    y: cursor,
                    w: strip_thickness.min(rem.w),
                    h: len.min((rem.y + rem.h - cursor).max(0.0)),
                }
            } else {
                TreemapRect {
                    x: cursor,
                    y: rem.y,
                    w: len.min((rem.x + rem.w - cursor).max(0.0)),
                    h: strip_thickness.min(rem.h),
                }
            };
            cursor += len;
            tiles.push(TreemapTile {
                node_id: id,
                name: tree.name_of(id).to_string(),
                allocated: alloc,
                share_percent: (alloc as f64 / total as f64) * 100.0,
                is_folder: tree.nodes[id as usize].is_folder(),
                rect: tile_rect,
                color_index: color_idx,
            });
            color_idx += 1;
        }

        if horizontal_strip {
            rem.x += strip_thickness;
            rem.w = (rem.w - strip_thickness).max(0.0);
        } else {
            rem.y += strip_thickness;
            rem.h = (rem.h - strip_thickness).max(0.0);
        }
    }

    tiles
}

fn worst_aspect(row: &[(u32, u64, f64)], row_area: f64, side: f64) -> f64 {
    if row.is_empty() || row_area <= 0.0 || side <= 0.0 {
        return f64::MAX;
    }
    let s2 = side * side;
    let a2 = row_area * row_area;
    let mut min_a = f64::MAX;
    let mut max_a = 0.0f64;
    for &(_, _, area) in row {
        if area < min_a {
            min_a = area;
        }
        if area > max_a {
            max_a = area;
        }
    }
    if min_a <= 0.0 {
        return f64::MAX;
    }
    ((s2 * max_a) / a2).max(a2 / (s2 * min_a))
}
