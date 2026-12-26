//! Joins pictures of a scrolling area into one tall picture.
//!
//! Fixed headers, footers and sidebars are handled because only pixels that changed decide how far the content moved.

use std::collections::HashSet;

use rayon::prelude::*;

use crate::bitmap::{Bitmap, PixelRows};
use crate::error::{CaptureError, Result};
use crate::simd::{self, Level, Samples, count_different, count_matches, different_mask, mask_words, same};
use crate::strips::Strips;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollStep {
    /// The content moved up and the new part was added.
    Added,
    /// The content did not move.
    Unchanged,
    /// The picture changed, but it does not overlap the previous one.
    NoOverlap,
    /// Only a part scrolled, such as a code box inside the page. Nothing was added.
    Partial,
}

/// Why a picture does not continue the joined one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollMismatch {
    /// Scrolled too far in either direction, or something else is shown.
    Unknown,
    /// The content is a little above the end of the joined picture.
    ScrolledUp,
    /// Nothing scrolled, but a part looks different, such as a menu, an animation or a loaded image.
    ContentChanged,
}

const COLOR_TOLERANCE: u8 = 10;
const EDGE_CONTRAST: u8 = 24;
const MAX_SAMPLES: usize = 6000;
const MIN_SAMPLES: usize = 30;
const MIN_SCORE: f64 = 0.75;

// A large floating banner hides most of what both pictures show. A few exact matches are enough if nothing else fits.
const MIN_CLEAR_SCORE: f64 = 0.12;
const MIN_CLEAR_MATCHES: usize = 60;
const MIN_CLEAR_ROWS: usize = 12;
const CELLS_PER_SIDE: usize = 8;
const MIN_SAME_CELLS: f64 = 0.6;

/// Joins pictures that all have one width, and one height until [`ScrollStitcher::resize`].
pub struct ScrollStitcher {
    level: Level,
    width: usize,
    height: usize,
    /// The joined picture. It always ends with the rows of the previous picture.
    joined: Strips,
    /// Fixed header and footer: the fewest rows that stayed the same in any step.
    fixed: Option<(usize, usize)>,
    previous: Bitmap,
    /// Rows of the previous picture above this are not in the joined one; older pictures show them better.
    previous_seam: usize,
    /// Same position as `previous`, but with changed content. Never part of the result itself.
    changed: Option<Bitmap>,
    last_shift: usize,
    last_still_part: f64,
}

impl ScrollStitcher {
    pub fn new(first: Bitmap) -> Result<Self> {
        Self::with_level(first, Level::best())
    }

    pub fn with_level(first: Bitmap, level: Level) -> Result<Self> {
        let mut joined = Strips::new(first.width());
        joined.append(first.pixels())?;
        Ok(Self {
            level,
            width: first.width(),
            height: first.height(),
            joined,
            fixed: None,
            previous: first,
            previous_seam: 0,
            changed: None,
            last_shift: 0,
            last_still_part: 0.0,
        })
    }

    pub fn width(&self) -> usize {
        self.width
    }

    /// Rows of one picture.
    pub fn frame_height(&self) -> usize {
        self.height
    }

    /// Rows joined so far.
    pub fn height(&self) -> usize {
        self.joined.height()
    }

    /// How far the content moved in the last `Added` step.
    pub fn last_shift(&self) -> usize {
        self.last_shift
    }

    /// Part of the content outside a fixed header and footer that did not move in the last step, from 0 to 1.
    pub fn last_still_part(&self) -> f64 {
        self.last_still_part
    }

    /// Bytes used for the joined picture at the moment.
    pub fn memory(&self) -> usize {
        self.joined.memory()
    }

    /// Frees the copies kept for reading, for example after an export.
    pub fn release_cache(&self) {
        self.joined.release_cache();
    }

    /// `expected_shift` decides between equally good positions in repeating content, and must fit if only little of
    /// the content does; 0 if unknown. With more unmoved content than `max_still_part` the result is `Partial`.
    pub fn add(&mut self, frame: &Bitmap, expected_shift: usize, max_still_part: f64) -> Result<ScrollStep> {
        self.check(frame)?;
        let previous = self.previous.clone();
        let step = self.add_after(&previous, frame, expected_shift, max_still_part)?;
        match self.changed.clone() {
            Some(changed) if step == ScrollStep::NoOverlap => {
                self.add_after(&changed, frame, expected_shift, max_still_part)
            }
            _ => Ok(step),
        }
    }

    /// Explains `NoOverlap`. After `ContentChanged` the next pictures can also continue from `frame`.
    /// `max_still_part` is that of `add`: this much stays still in a normal scroll.
    pub fn explain(&mut self, frame: &Bitmap, max_still_part: f64) -> Result<ScrollMismatch> {
        self.check(frame)?;
        let limit = MIN_SAME_CELLS.max(max_still_part);
        if self.measure_same_cells(&self.previous, frame) > limit
            || self.changed.as_ref().is_some_and(|changed| self.measure_same_cells(changed, frame) > limit)
        {
            self.changed = Some(frame.clone());
            return Ok(ScrollMismatch::ContentChanged);
        }
        // Seen backwards, scrolling up is scrolling down.
        let footer = self.count_unchanged_rows(&self.previous, frame, false);
        Ok(match self.find_shift(frame, &self.previous, footer, 0) {
            Shift::Found { .. } => ScrollMismatch::ScrolledUp,
            _ => ScrollMismatch::Unknown,
        })
    }

    /// Changes the height of the pictures after the user moved the lower edge of the area. The joined picture gets
    /// longer or shorter with it. The content must be where it was in the last picture.
    pub fn resize(&mut self, frame: &Bitmap) -> Result<()> {
        if frame.width() != self.width {
            return Err(CaptureError::WrongSize);
        }
        // The distance to the lower edge is another one now; the next step finds it again.
        self.fixed = None;
        // Replaces the lower half as well, because the old edge can be faded.
        let seam = self.height.min(frame.height()) / 2;
        self.joined.remove_bottom(self.height - seam)?;
        self.height = frame.height();
        self.append_from(frame, seam)?;
        self.previous = frame.clone();
        self.changed = None;
        Ok(())
    }

    fn check(&self, frame: &Bitmap) -> Result<()> {
        if (frame.width(), frame.height()) == (self.width, self.height) { Ok(()) } else { Err(CaptureError::WrongSize) }
    }

    fn append_from(&mut self, frame: &Bitmap, row: usize) -> Result<()> {
        self.joined.append(&frame.pixels()[row * self.width..])?;
        // Only the rows of the last picture can still be replaced. A long page would need gigabytes uncompressed.
        self.joined.settle(self.joined.height().saturating_sub(2 * self.height));
        Ok(())
    }

    fn add_after(
        &mut self,
        previous: &Bitmap,
        frame: &Bitmap,
        expected_shift: usize,
        max_still_part: f64,
    ) -> Result<ScrollStep> {
        // Rows at the bottom that did not change can be a fixed footer. They cannot show where the content went, and
        // they are replaced instead of kept.
        let footer = self.count_unchanged_rows(previous, frame, false);
        let header = self.count_unchanged_rows(previous, frame, true);
        let shift = match self.find_shift(previous, frame, footer, expected_shift) {
            Shift::None(step) => return Ok(step),
            Shift::Found { rows, still_part } => {
                self.last_still_part = still_part;
                rows
            }
        };
        if self.last_still_part > max_still_part {
            return Ok(ScrollStep::Partial);
        }
        self.fixed = Some(self.fixed.map_or((header, footer), |(top, bottom)| (top.min(header), bottom.min(footer))));

        // Both pictures show the rows up to here. Joining them in the middle of these avoids everything that sticks to
        // the edges, such as a header, a footer, a floating button or a fade.
        let overlap = self.height - shift;
        let last = overlap - footer.min(overlap);
        let first = header.min(last);
        let seam = self.find_seam(previous, frame, shift, first, last);
        self.previous_seam = seam;
        self.joined.remove_bottom(overlap - seam)?;
        self.append_from(frame, seam)?;
        self.previous = frame.clone();
        self.changed = None;
        self.last_shift = shift;
        Ok(ScrollStep::Added)
    }

    /// Part of the cells with content that look exactly the same. Whole cells, because table lines and regular text
    /// fit in many places after a scroll as well.
    fn measure_same_cells(&self, before: &Bitmap, after: &Bitmap) -> f64 {
        const CELLS: usize = CELLS_PER_SIDE * CELLS_PER_SIDE;
        // A fixed header and footer look the same wherever the page is.
        let (top, bottom) = self.fixed.unwrap_or_default();
        let rows = self.height.saturating_sub(bottom + top);
        let columns: Vec<_> = (0..CELLS_PER_SIDE)
            .map(|c| (c * self.width).div_ceil(CELLS_PER_SIDE)..((c + 1) * self.width).div_ceil(CELLS_PER_SIDE))
            .collect();
        let (mut has_content, mut differs) = ([false; CELLS], [false; CELLS]);
        let (mut content, mut difference) = (self.mask(), self.mask());
        for y in 1..rows {
            let row = after.row(top + y);
            different_mask(self.level, row, after.row(top + y - 1), EDGE_CONTRAST, &mut content);
            different_mask(self.level, before.row(top + y), row, COLOR_TOLERANCE, &mut difference);
            let first = y * CELLS_PER_SIDE / rows * CELLS_PER_SIDE;
            for (cell, range) in columns.iter().enumerate() {
                has_content[first + cell] |= any_bit(&content, range);
                differs[first + cell] |= any_bit(&difference, range);
            }
        }
        let count = |test: fn(bool, bool) -> bool| {
            has_content.iter().zip(&differs).filter(|(content, differs)| test(**content, **differs)).count()
        };
        let total = count(|content, differs| content || differs);
        if total == 0 { 0.0 } else { count(|content, differs| content && !differs) as f64 / total as f64 }
    }

    fn mask(&self) -> Vec<u64> {
        vec![0; mask_words(self.width)]
    }

    /// The middle of the largest part that looks the same in both pictures. Floating banners and half-transparent
    /// headers do not, and would otherwise be repeated in every step.
    fn find_seam(&self, before: &Bitmap, after: &Bitmap, shift: usize, first: usize, last: usize) -> usize {
        if last <= first {
            return first;
        }
        let rows = last - first;
        // Above the seam everything comes from the previous picture, possibly with a floating banner, and below it
        // from the new one, possibly with a header. Edges that stayed in place give them away.
        let mut counts = vec![(0i64, 0i64, 0i64); rows]; // different, banner, header
        counts.par_iter_mut().enumerate().with_min_len(32).for_each_init(
            || [self.mask(), self.mask(), self.mask()],
            |[difference, edges, buffer], (y, (different, banner, header))| {
                let row = first + y;
                different_mask(self.level, before.row(row + shift), after.row(row), COLOR_TOLERANCE, difference);
                *different = difference.iter().map(|w| w.count_ones() as i64).sum();
                if *different == 0 {
                    return;
                }
                if row + shift >= self.previous_seam {
                    *banner = self.count_fixed_edges(before, after, row + shift, difference, edges, buffer);
                }
                *header = self.count_fixed_edges(before, after, row, difference, edges, buffer);
            },
        );
        // Cut where the fewest of these end up in the picture.
        let mut kept = Vec::with_capacity(rows + 1);
        kept.push(counts.iter().map(|c| c.2).sum::<i64>());
        for (y, (_, banner, header)) in counts.iter().enumerate() {
            kept.push(kept[y] + banner - header);
        }
        let least = kept.iter().copied().min().unwrap_or(0);
        let margin = (self.width / 50) as i64;
        // Something fixed at the side, such as the scroll bar, differs in every row.
        let mut sorted: Vec<i64> = counts.iter().map(|c| c.0).collect();
        sorted.sort_unstable();
        let allowed = sorted[sorted.len() / 10] + margin;
        let (mut best_start, mut best_length, mut start) = (0, 0, 0);
        for i in 0..=rows {
            if i < rows && counts[i].0 <= allowed && kept[i] <= least + margin {
                continue;
            }
            if i - start > best_length {
                (best_start, best_length) = (start, i - start);
            }
            start = i + 1;
        }
        first
            + if best_length > 0 {
                best_start + best_length / 2
            } else {
                kept.iter().position(|k| *k == least).unwrap_or(0)
            }
    }

    /// Counts the pixels in `of` that belong to an edge at the same place in both pictures.
    fn count_fixed_edges(
        &self,
        before: &Bitmap,
        after: &Bitmap,
        row: usize,
        of: &[u64],
        edges: &mut [u64],
        buffer: &mut [u64],
    ) -> i64 {
        if row == 0 {
            return 0;
        }
        different_mask(self.level, after.row(row), after.row(row - 1), EDGE_CONTRAST, edges);
        for y in [row, row - 1] {
            different_mask(self.level, before.row(y), after.row(y), COLOR_TOLERANCE, buffer);
            for (edge, moved) in edges.iter_mut().zip(&*buffer) {
                *edge &= !moved;
            }
        }
        edges.iter().zip(of).map(|(a, b)| (a & b).count_ones() as i64).sum()
    }

    /// Counts from the top or bottom edge until the first row that differs from the previous picture.
    fn count_unchanged_rows(&self, previous: &Bitmap, frame: &Bitmap, from_top: bool) -> usize {
        // The scroll bar moves next to a fixed header or footer.
        let allowed = self.width / 50;
        let changed = |rows: &usize| {
            let y = if from_top { *rows } else { self.height - 1 - rows };
            count_different(self.level, previous.row(y), frame.row(y), COLOR_TOLERANCE, allowed) > allowed
        };
        (0..self.height).find(changed).unwrap_or(self.height)
    }

    fn find_shift(&self, before: &Bitmap, after: &Bitmap, footer: usize, expected: usize) -> Shift {
        let (width, height) = (self.width, self.height);
        let (a, b) = (before.pixels(), after.pixels());
        let (tolerance, contrast) = (COLOR_TOLERANCE.into(), EDGE_CONTRAST.into());

        // Horizontal edges such as the top and bottom of letters show a vertical move best; flat areas match anywhere.
        let (mut changed, mut still) = (Vec::new(), Vec::new());
        let column_step = (width / 400).max(1);
        for y in 1..height {
            let (row, up) = (after.row(y), after.row(y - 1));
            let (old, old_up) = (before.row(y), before.row(y - 1));
            // Shifting the start of each row covers all columns over several rows.
            for x in (y % column_step..width).step_by(column_step) {
                if same(row[x], up[x], contrast) {
                    continue;
                }
                let moved = !same(old[x], row[x], tolerance) || !same(old_up[x], up[x], tolerance);
                if moved { &mut changed } else { &mut still }.push((y * width + x) as u32);
            }
        }
        let edges = changed.len() + still.len();

        if changed.len() >= MIN_SAMPLES {
            let end = a.len() - footer * width;
            // Many programs fade the content out at the top and bottom, so the middle is compared first.
            let margin = height / 8;
            let matcher = Matcher::new(self.level, width, height, a, b, &changed);
            for exact in [true, false] {
                for ignored in [margin, 0] {
                    let shift = matcher.find(ignored, end.saturating_sub(ignored * width), exact, expected);
                    if shift > 0 {
                        let still_part = self.measure_still_part(a, b, &changed, &still, shift);
                        return Shift::Found { rows: shift, still_part };
                    }
                }
            }
        }
        // A blinking cursor or a small animation is not a scroll.
        let little = changed.len() < MIN_SAMPLES || (changed.len() as f64) < edges as f64 * 0.05;
        Shift::None(if little { ScrollStep::Unchanged } else { ScrollStep::NoOverlap })
    }

    /// Text with regular lines often looks the same after a scroll, so pixels that fit both are ignored.
    fn measure_still_part(&self, before: &[u32], after: &[u32], changed: &[u32], still: &[u32], shift: usize) -> f64 {
        // Rows below came into view with this step and have nothing to compare with.
        let (top, bottom) = self.fixed.unwrap_or_default();
        let (first, end) = (top * self.width, self.height.saturating_sub(bottom.max(shift)) * self.width);
        let (offset, tolerance) = (shift * self.width, COLOR_TOLERANCE.into());
        let inside = |i: &&u32| (first..end).contains(&(**i as usize));
        let moved = changed.iter().filter(inside).count();
        let stayed = still
            .iter()
            .filter(inside)
            .filter(|i| {
                let i = **i as usize;
                !(same(before[i + offset], after[i], tolerance)
                    && same(before[i + offset - self.width], after[i - self.width], tolerance))
            })
            .count();
        if moved + stayed == 0 { 0.0 } else { stayed as f64 / (moved + stayed) as f64 }
    }
}

impl PixelRows for ScrollStitcher {
    fn width(&self) -> usize {
        self.width
    }

    fn height(&self) -> usize {
        self.joined.height()
    }

    fn copy_rows(&self, first_row: usize, rows: usize, target: &mut [u32]) -> Result<()> {
        self.joined.copy_rows(first_row, rows, target)
    }
}

enum Shift {
    Found { rows: usize, still_part: f64 },
    None(ScrollStep),
}

fn any_bit(mask: &[u64], range: &std::ops::Range<usize>) -> bool {
    if range.is_empty() {
        return false;
    }
    let (first, last) = (range.start / 64, (range.end - 1) / 64);
    let (from, to) = (u64::MAX << (range.start % 64), u64::MAX >> (63 - (range.end - 1) % 64));
    if first == last {
        return mask[first] & from & to != 0;
    }
    mask[first] & from != 0 || mask[last] & to != 0 || mask[first + 1..last].iter().any(|w| *w != 0)
}

/// Compares a selection of the changed pixels at every possible shift.
struct Matcher<'a> {
    level: Level,
    width: usize,
    height: usize,
    before: &'a [u32],
    samples: Samples,
    needed: usize,
}

impl<'a> Matcher<'a> {
    fn new(level: Level, width: usize, height: usize, before: &'a [u32], after: &[u32], changed: &[u32]) -> Self {
        let stride = (changed.len() / MAX_SAMPLES).max(1);
        let index: Vec<u32> = changed.iter().copied().step_by(stride).collect();
        let samples = Samples {
            pixel: index.iter().map(|i| after[*i as usize]).collect(),
            above: index.iter().map(|i| after[*i as usize - width]).collect(),
            index,
        };
        let needed = (MIN_SAMPLES / 2).max(changed.len() / stride / 20);
        Self { level, width, height, before, samples, needed }
    }

    /// Samples from this row on whose shifted position lies before `end`. They are sorted from top to bottom.
    fn range(&self, first_row: usize, end: usize, shift: usize) -> std::ops::Range<usize> {
        let index = &self.samples.index;
        let start = index.partition_point(|i| (*i as usize) < first_row * self.width);
        let stop = index.partition_point(|i| *i as usize + shift * self.width < end);
        start..stop.max(start)
    }

    /// The best shift, or 0 if none is convincing. Not `exact` also accepts content that moved by a fraction of a
    /// pixel.
    fn find(&self, first_row: usize, end: usize, exact: bool, expected: usize) -> usize {
        let height = self.height;
        let results: Vec<(f64, usize)> = (0..height)
            .into_par_iter()
            .with_min_len(16)
            .map(|shift| {
                let range = self.range(first_row, end, shift);
                let tested = range.len();
                if shift == 0 || tested < self.needed {
                    return (0.0, 0);
                }
                let matched = if exact {
                    count_matches(
                        self.level,
                        self.before,
                        &self.samples,
                        range,
                        shift * self.width,
                        self.width,
                        COLOR_TOLERANCE,
                    )
                } else {
                    self.count_between_rows(range, shift)
                };
                (matched as f64 / tested as f64, matched)
            })
            .collect();
        let score = |shift: usize| results[shift].0;
        let best = results.iter().map(|r| r.0).fold(0.0, f64::max);
        if best < MIN_SCORE {
            return if exact { self.find_clear(first_row, end, &results, expected) } else { 0 };
        }

        let mut found = 0usize;
        for shift in 1..height {
            if score(shift) >= best - 0.02 && (found == 0 || shift.abs_diff(expected) < found.abs_diff(expected)) {
                found = shift;
            }
        }
        // Being close to the expected position must not cost a row.
        for shift in found.saturating_sub(3).max(1)..=(found + 3).min(height - 1) {
            if score(shift) > score(found) {
                found = shift;
            }
        }
        // This comparison is loose, so the position must stand out from all others.
        let stands_out = || (1..height).all(|s| s.abs_diff(found) <= 4 || 1.0 - score(s) >= 0.1 + 2.5 * (1.0 - best));
        if exact || stands_out() { found } else { 0 }
    }

    fn count_between_rows(&self, range: std::ops::Range<usize>, shift: usize) -> usize {
        let Samples { index, pixel, above } = &self.samples;
        range
            .filter(|n| {
                let at = index[*n] as usize + shift * self.width;
                is_between_rows(self.before, at, self.width, pixel[*n])
                    && is_between_rows(self.before, at - self.width, self.width, above[*n])
            })
            .count()
    }

    /// The shift with the most matches, if it fits far better than all others and in enough rows. One line that fits
    /// by chance is not enough.
    fn find_clear(&self, first_row: usize, end: usize, results: &[(f64, usize)], expected: usize) -> usize {
        let matches = |shift: usize| results[shift].1;
        let score = |shift: usize| results[shift].0;
        let count = results.len();
        // The first of equally good ones.
        let found = (1..count).fold(0, |found, shift| if matches(shift) > matches(found) { shift } else { found });
        if expected > 0 {
            // Sections that open or close by themselves move parts of the page. The wheel says which part to follow.
            let mut nearby = expected;
            for shift in expected.saturating_sub(3).max(1)..=(expected + 3).min(count - 1) {
                if matches(shift) > matches(nearby.min(count - 1)) {
                    nearby = shift;
                }
            }
            let mut sorted: Vec<usize> = results.iter().map(|r| r.1).collect();
            sorted.sort_unstable();
            if nearby < count
                && matches(nearby) >= MIN_CLEAR_MATCHES.max(5 * sorted[count / 2])
                && matches(nearby) >= matches(found) / 4
                && score(nearby) >= MIN_CLEAR_SCORE
                && self.count_matching_rows(first_row, end, nearby) >= MIN_CLEAR_ROWS
            {
                return nearby;
            }
            if found.abs_diff(expected) > (expected / 50).max(3) {
                // Too uncertain. A shorter step shows more of the same content.
                return 0;
            }
        }
        if matches(found) < MIN_CLEAR_MATCHES || score(found) < MIN_CLEAR_SCORE {
            return 0;
        }
        let rival =
            |s: usize| s.abs_diff(found) > 3 && (score(s) > score(found) / 2.0 || matches(s) > matches(found) / 2);
        if (1..count).any(rival) || self.count_matching_rows(first_row, end, found) < MIN_CLEAR_ROWS {
            return 0;
        }
        found
    }

    fn count_matching_rows(&self, first_row: usize, end: usize, shift: usize) -> usize {
        let one = |n: usize| {
            count_matches(
                Level::Scalar,
                self.before,
                &self.samples,
                n..n + 1,
                shift * self.width,
                self.width,
                COLOR_TOLERANCE,
            )
        };
        let rows: HashSet<usize> = self
            .range(first_row, end, shift)
            .filter(|n| one(*n) == 1)
            .map(|n| self.samples.index[n] as usize / self.width)
            .collect();
        rows.len()
    }
}

/// True if the colour can be a mix of the pixel and the one above or below it.
fn is_between_rows(pixels: &[u32], index: usize, width: usize, color: u32) -> bool {
    let middle = pixels[index];
    let above = if index >= width { pixels[index - width] } else { middle };
    let below = pixels.get(index + width).copied().unwrap_or(middle);
    let tolerance = COLOR_TOLERANCE as u32;
    [0, 8, 16].iter().all(|bits| {
        let [m, u, d, value] = [middle, above, below, color].map(|p| p >> bits & 0xFF);
        value + tolerance >= m.min(u).min(d) && value <= m.max(u).max(d) + tolerance
    })
}

/// Compares two pictures of the same part of the screen.
pub fn is_same_picture(a: &[u32], b: &[u32]) -> bool {
    a.len() == b.len() && simd::count_different(Level::best(), a, b, 0, 0) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_page::*;

    const WIDTH: usize = PAGE_WIDTH;
    use ScrollStep::*;

    fn stitcher(first: &Bitmap) -> ScrollStitcher {
        ScrollStitcher::new(first.clone()).unwrap()
    }

    fn read(stitcher: &ScrollStitcher, first: usize, rows: usize) -> Vec<u32> {
        let mut pixels = vec![0; rows * WIDTH];
        stitcher.copy_rows(first, rows, &mut pixels).unwrap();
        pixels
    }

    /// The rows without the scroll bar.
    fn assert_rows(actual: &[u32], expected: &[u32], rows: std::ops::Range<usize>, columns: usize) {
        for y in rows {
            assert_eq!(actual[y * WIDTH..][..columns], expected[y * WIDTH..][..columns], "row {y}");
        }
    }

    #[test]
    fn reports_partial_when_only_an_inner_part_scrolls() {
        let page = create_page(1500);
        let first = take_frame(&page, 0, 300, 0, 0);
        let moved = take_frame(&page, 60, 300, 0, 0);
        let mut inner = first.clone();
        inner.make_mut()[100 * WIDTH..220 * WIDTH].copy_from_slice(&moved.pixels()[100 * WIDTH..220 * WIDTH]);

        let mut s = stitcher(&first);
        assert_eq!(s.add(&inner, 0, 0.2).unwrap(), Partial);
        assert_eq!(s.height(), 300);
        assert!((0.25..=0.8).contains(&s.last_still_part()), "{}", s.last_still_part());
        assert_eq!(s.add(&moved, 0, 0.2).unwrap(), Added);
        assert!(s.last_still_part() <= 0.05);
        assert_eq!(s.height(), 360);
    }

    #[test]
    fn keeps_long_pages_and_reads_any_rows() {
        let page = create_page(8000);
        let mut s = stitcher(&take_frame(&page, 0, 300, 0, 0));
        for scroll in (130..=7000).step_by(130) {
            assert_eq!(s.add(&take_frame(&page, scroll, 300, 0, 0), 130, 1.0).unwrap(), Added);
        }
        assert!(s.memory() < s.height() * WIDTH * 4 / 3, "{}", s.memory());
        for first in [6500, 0, 3333, 120, s.height() - 500] {
            assert_rows(&read(&s, first, 500), &page[first * WIDTH..], 0..500, WIDTH - 3);
        }
    }

    #[test]
    fn rebuilds_page_and_keeps_fixed_parts_once_on_every_level() {
        let view = 300;
        let page = create_page(1500);
        for level in Level::available() {
            for (header, footer) in [(0, 0), (30, 0), (30, 24)] {
                let first = take_frame(&page, 0, view, header, footer);
                let mut s = ScrollStitcher::with_level(first, level).unwrap();
                for scroll in [120, 125, 290, 440, 640, 700, 900] {
                    let previous = s.height();
                    assert_eq!(s.add(&take_frame(&page, scroll, view, header, footer), 0, 1.0).unwrap(), Added);
                    assert_eq!(s.height(), previous + s.last_shift());
                }
                assert_eq!(s.add(&take_frame(&page, 900, view, header, footer), 0, 1.0).unwrap(), Unchanged);
                assert_eq!(s.height(), 900 + view);
                assert_rows(&read(&s, 0, s.height()), &page, header..s.height() - footer, WIDTH - 3);
            }
        }
    }

    #[test]
    fn accepts_faded_edges_and_fractional_shift() {
        let (view, fade_rows) = (400, 50);
        let page = create_page(1200);
        for (fade, fraction) in [(true, 0.0), (false, 0.5), (true, 0.4)] {
            let take = |scroll: usize, part: f64| {
                let (frame, below) = (take_frame(&page, scroll, view, 0, 0), take_frame(&page, scroll + 1, view, 0, 0));
                let mixed = frame.pixels().iter().zip(below.pixels()).enumerate().map(|(i, (a, b))| {
                    let edge = (i / WIDTH).min(view - 1 - i / WIDTH);
                    let visible = if fade && edge < fade_rows { edge as f64 / fade_rows as f64 } else { 1.0 };
                    let (a, b) = (a.to_le_bytes(), b.to_le_bytes());
                    u32::from_le_bytes(std::array::from_fn(|c| {
                        let value = a[c] as f64 * (1.0 - part) + b[c] as f64 * part;
                        (value * visible + 255.0 * (1.0 - visible)) as u8
                    }))
                });
                Bitmap::new(WIDTH, view, mixed.collect()).unwrap()
            };
            let mut s = stitcher(&take(0, 0.0));
            assert_eq!(s.add(&take(200, 0.0), 0, 1.0).unwrap(), Added);
            assert_eq!(s.last_shift(), 200);
            assert_eq!(s.add(&take(330, fraction), 0, 1.0).unwrap(), Added);
            assert!((130..=131).contains(&s.last_shift()));
            // The joins are not faded.
            let rows = read(&s, 0, 440);
            for y in fade_rows..440 {
                for x in 0..150 {
                    assert!(same(rows[y * WIDTH + x], page[y * WIDTH + x], 0), "{x} {y}");
                }
            }
        }
    }

    #[test]
    fn rejects_pictures_without_overlap_and_can_continue() {
        let page = create_page(3000);
        let mut s = stitcher(&take_frame(&page, 0, 300, 0, 0));
        assert_eq!(s.add(&take_frame(&page, 1000, 300, 0, 0), 0, 1.0).unwrap(), NoOverlap);
        assert_eq!(s.height(), 300);
        assert_eq!(s.add(&take_frame(&page, 150, 300, 0, 0), 0, 1.0).unwrap(), Added);
        assert_eq!(s.height(), 450);
        assert!(s.add(&take_frame(&page, 150, 299, 0, 0), 0, 1.0).is_err());
    }

    #[test]
    fn explains_scrolling_up_and_too_far() {
        let page = create_page(3000);
        let take = |scroll| take_frame(&page, scroll, 300, 30, 0);
        let mut s = stitcher(&take(900));
        assert_eq!(s.add(&take(1000), 0, 1.0).unwrap(), Added);
        for (scroll, expected) in
            [(900, ScrollMismatch::ScrolledUp), (100, ScrollMismatch::Unknown), (2000, ScrollMismatch::Unknown)]
        {
            assert_eq!(s.add(&take(scroll), 0, 0.5).unwrap(), NoOverlap);
            assert_eq!(s.explain(&take(scroll), 0.5).unwrap(), expected);
        }
        assert_eq!(s.add(&take(1120), 0, 0.5).unwrap(), Added);
        assert_eq!(s.height(), 520);
    }

    #[test]
    fn continues_after_changed_content_without_keeping_it() {
        let page = create_page(3000);
        // A menu that covers a part of the page.
        let mut menu = take_frame(&page, 0, 300, 0, 0);
        for y in 20..130 {
            menu.make_mut()[y * WIDTH + 10..][..85].fill(if y % 8 < 4 { 0x4040_4040 } else { 0xC0C0_C0C0 });
        }
        let first = take_frame(&page, 0, 300, 0, 0);
        let mut s = stitcher(&first);
        assert_eq!(s.add(&menu, 0, 0.5).unwrap(), NoOverlap);
        assert_eq!(s.explain(&menu, 0.5).unwrap(), ScrollMismatch::ContentChanged);
        assert_eq!(s.height(), 300);
        assert_eq!(read(&s, 0, 300), first.pixels());
        assert_eq!(s.add(&take_frame(&page, 100, 300, 0, 0), 0, 0.5).unwrap(), Added);
        assert_eq!(s.height(), 400);
    }

    fn noise_row(y: usize) -> Vec<u32> {
        let mut random = Random::new(y as i32);
        (0..WIDTH).map(|_| random.next(0x100_0000) as u32).collect()
    }

    #[test]
    fn continues_from_changed_content_when_the_old_one_is_gone() {
        let page = create_page(3000);
        let mut other = page.clone();
        // An image loaded in the lower part: only the new content fits the next pictures.
        for y in 240..3000 {
            other[y * WIDTH..][..WIDTH].copy_from_slice(&noise_row(y));
        }
        let mut s = stitcher(&take_frame(&page, 0, 300, 0, 0));
        let changed = take_frame(&other, 0, 300, 0, 0);
        let next = take_frame(&other, 150, 300, 0, 0);
        assert_eq!(s.add(&changed, 0, 1.0).unwrap(), NoOverlap);
        assert_eq!(s.add(&next, 0, 1.0).unwrap(), NoOverlap);
        assert_eq!(s.explain(&changed, 0.3).unwrap(), ScrollMismatch::ContentChanged);
        assert_eq!(s.add(&next, 0, 1.0).unwrap(), Added);
        assert_eq!(s.last_shift(), 150);
        assert_eq!(s.height(), 450);
    }

    /// A banner that covers the lower part, animates and leaves a strip of the page free at the side.
    #[test]
    fn joins_behind_animated_banner_without_repeating_it() {
        let (view, banner, step) = (400, 130, 150);
        let page = create_page(3000);
        let take = |scroll: usize| {
            let mut frame = take_frame(&page, scroll, view, 30, 0);
            let pixels = frame.make_mut();
            for y in view - banner..view {
                let mut fixed = Random::new(y as i32);
                let mut animated = Random::new((y + scroll * 1000) as i32);
                for x in 20..WIDTH - 3 {
                    let source = if x < 80 { &mut animated } else { &mut fixed };
                    pixels[y * WIDTH + x] = source.next(0x100_0000) as u32;
                }
            }
            frame
        };
        let mut s = stitcher(&take(0));
        for scroll in (step..=1500).step_by(step) {
            assert_eq!(s.add(&take(scroll), step, 1.0).unwrap(), Added, "{scroll}");
            assert_eq!(s.last_shift(), step);
        }
        assert_eq!(s.height(), 1500 + view);
        assert_eq!(s.add(&take(1570), 70, 1.0).unwrap(), Added);
        // A step shorter than the header must not bring the header back.
        assert_eq!(s.add(&take(1577), 7, 1.0).unwrap(), Added);
        assert_eq!(s.height(), 1577 + view);
        assert_rows(&read(&s, 0, s.height()), &page, 30..s.height() - banner, 150);
    }

    /// The larger part of what both pictures show moved by itself while the page scrolled.
    #[test]
    fn follows_the_wheel_when_parts_of_the_page_move() {
        let (view, step, moved) = (400, 160, 40);
        let page = create_page(2000);
        let mut later = page.clone();
        later[(200 + moved) * WIDTH..][..80 * WIDTH].copy_from_slice(&page[200 * WIDTH..][..80 * WIDTH]);
        later[200 * WIDTH..][..moved * WIDTH].fill(0xFF_FFFF);
        let mut s = stitcher(&take_frame(&page, 0, view, 0, 0));
        // Nothing fits the distance and the rest is uncertain: better a second look than a wrong join.
        assert_eq!(s.add(&take_frame(&later, step, view, 0, 0), 240, 1.0).unwrap(), NoOverlap);
        assert_eq!(s.add(&take_frame(&later, step, view, 0, 0), step, 1.0).unwrap(), Added);
        assert_eq!(s.last_shift(), step);
        assert_eq!(s.height(), view + step);
    }

    /// The lines of a table are at the same places after a scroll; that must not look like changed content.
    #[test]
    fn does_not_take_a_scrolled_table_for_changed_content() {
        let mut page = create_page(6000);
        for y in (0..6000).step_by(20) {
            page[y * WIDTH..][..WIDTH].fill(0x404040);
        }
        let mut s = stitcher(&take_frame(&page, 0, 300, 0, 0));
        let frame = take_frame(&page, 4000, 300, 0, 0);
        assert_ne!(s.explain(&frame, 0.5).unwrap(), ScrollMismatch::ContentChanged);
    }

    #[test]
    fn resize_moves_lower_end_and_can_continue() {
        for height in [380, 300, 90] {
            let page = create_page(1500);
            let mut s = stitcher(&take_frame(&page, 0, 300, 0, 0));
            s.add(&take_frame(&page, 150, 300, 0, 0), 0, 1.0).unwrap();
            s.resize(&take_frame(&page, 150, height, 0, 0)).unwrap();
            assert_eq!(s.height(), 150 + height);
            assert_eq!(s.add(&take_frame(&page, 190, height, 0, 0), 0, 1.0).unwrap(), Added);
            assert_eq!(s.height(), 190 + height);
            assert_rows(&read(&s, 0, s.height()), &page, 0..s.height(), WIDTH - 3);
        }
    }

    #[test]
    fn uses_expected_shift_for_repeating_content() {
        let mut page = create_page(1000);
        for y in 20..1000 {
            page.copy_within(y % 20 * WIDTH..(y % 20 + 1) * WIDTH, y * WIDTH);
        }
        let mut s = stitcher(&take_frame(&page, 0, 300, 0, 0));
        // A multiple of 20 would look unchanged.
        assert_eq!(s.add(&take_frame(&page, 110, 300, 0, 0), 108, 1.0).unwrap(), Added);
        assert_eq!(s.last_shift(), 110);
    }

    #[test]
    fn finds_bits_across_words() {
        let mask = [1 << 63, 0, 1];
        for (range, expected) in
            [(0..63, false), (63..64, true), (64..128, false), (64..129, true), (0..200, true), (5..5, false)]
        {
            assert_eq!(any_bit(&mask, &range), expected, "{range:?}");
        }
    }
}
