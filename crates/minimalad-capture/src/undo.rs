//! Undo and redo. Like the C# version it keeps the annotations themselves, never copies of the screenshot.

use crate::bitmap::Bitmap;
use crate::error::Result;
use crate::geometry::PixelRect;

/// Ordered list of applied items with undo and redo. Adding an item discards the redo branch.
#[derive(Clone, Debug)]
pub struct UndoHistory<T> {
    applied: Vec<T>,
    undone: Vec<T>,
}

impl<T> Default for UndoHistory<T> {
    fn default() -> Self {
        Self { applied: Vec::new(), undone: Vec::new() }
    }
}

impl<T> UndoHistory<T> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn items(&self) -> &[T] {
        &self.applied
    }

    pub fn can_undo(&self) -> bool {
        !self.applied.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.undone.is_empty()
    }

    pub fn add(&mut self, item: T) {
        self.applied.push(item);
        self.undone.clear();
    }

    pub fn undo(&mut self) -> bool {
        self.applied.pop().map(|item| self.undone.push(item)).is_some()
    }

    pub fn redo(&mut self) -> bool {
        self.undone.pop().map(|item| self.applied.push(item)).is_some()
    }
}

/// The pixels one raster effect replaced. Swapping them in again undoes the effect, a second time redoes it.
#[derive(Clone, Debug)]
pub struct RegionPatch {
    area: PixelRect,
    pixels: Vec<u32>,
}

impl RegionPatch {
    /// Remembers `area` before it is changed. `None` when it lies outside the picture.
    pub fn take(image: &Bitmap, area: PixelRect) -> Result<Option<Self>> {
        let area = area.intersect(image.bounds());
        Ok(image.crop(area)?.map(|part| Self { area, pixels: part.pixels().to_vec() }))
    }

    pub fn area(&self) -> PixelRect {
        self.area
    }

    /// Exchanges the remembered pixels with those of the picture, which must have the size it had in `take`.
    pub fn swap(&mut self, image: &mut Bitmap) {
        if self.area.intersect(image.bounds()) != self.area {
            return;
        }
        let (stride, width) = (image.width(), self.area.width as usize);
        let pixels = image.make_mut();
        for (y, row) in self.pixels.chunks_exact_mut(width).enumerate() {
            let start = (self.area.y as usize + y) * stride + self.area.x as usize;
            pixels[start..start + width].swap_with_slice(row);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_redo_and_new_item_drops_redo_branch() {
        let mut history = UndoHistory::new();
        assert!(!history.undo());
        assert!(!history.redo());
        history.add("a");
        history.add("b");
        assert!(history.undo());
        assert_eq!(history.items(), ["a"]);
        assert!(history.redo());
        assert_eq!(history.items(), ["a", "b"]);
        history.undo();
        history.add("c");
        assert!(!history.can_redo());
        assert_eq!(history.items(), ["a", "c"]);
    }

    #[test]
    fn patch_restores_and_reapplies_only_its_area() {
        let before: Vec<u32> = (0..100).collect();
        let mut image = Bitmap::new(10, 10, before.clone()).unwrap();
        let mut patch = RegionPatch::take(&image, PixelRect::new(8, 8, 50, 50)).unwrap().unwrap();
        assert_eq!(patch.area(), PixelRect::new(8, 8, 2, 2));
        image.make_mut()[88] = 7777;
        let after = image.pixels().to_vec();
        patch.swap(&mut image);
        assert_eq!(image.pixels(), before);
        patch.swap(&mut image);
        assert_eq!(image.pixels(), after);
    }
}
