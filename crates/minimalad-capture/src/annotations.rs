use crate::capture::BgraFrame;
use crate::geometry::PixelRect;
use crate::simd_ops::{apply_blackout, apply_blur_rect, apply_mosaic_rect, apply_solid_rect};
use minimalad_core::theme::ColorRgba;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AnnotationTool {
    Select,
    Shape,
    Line,
    Pencil,
    Highlighter,
    Mosaic,
    Text,
    Eraser,
    ColorPicker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShapeKind {
    Rectangle = 0,
    Ellipse = 1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LineKind {
    Arrow = 0,
    Straight = 1,
    PolylineArrow = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MosaicMode {
    Brush = 0,
    Rectangle = 1,
    Ellipse = 2,
    Blackout = 3,
    Blur = 4,
    SolidRectangle = 5,
    SolidEllipse = 6,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum AnnotationItem {
    Rect {
        rect: PixelRect,
        color: String,
        stroke: u32,
        ellipse: bool,
    },
    Arrow {
        points: Vec<(i32, i32)>,
        color: String,
        stroke: u32,
        arrowhead: bool,
    },
    Stroke {
        points: Vec<(i32, i32)>,
        color: String,
        stroke: u32,
        alpha: u8,
    },
    Mosaic {
        rect: PixelRect,
        mode: MosaicMode,
        strength: u32,
        color: String,
    },
    Text {
        x: i32,
        y: i32,
        text: String,
        color: String,
        size: u32,
    },
    EraserStroke {
        points: Vec<(i32, i32)>,
        radius: u32,
    },
}

/// Incremental non-destructive undo/redo history (never copies full bitmaps per edit).
#[derive(Debug, Clone)]
pub struct UndoHistory<T> {
    applied: Vec<T>,
    undone: Vec<T>,
}

impl<T> Default for UndoHistory<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> UndoHistory<T> {
    pub fn new() -> Self {
        Self {
            applied: Vec::new(),
            undone: Vec::new(),
        }
    }

    pub fn add(&mut self, item: T) {
        self.applied.push(item);
        self.undone.clear();
    }

    pub fn undo(&mut self) -> bool {
        if let Some(item) = self.applied.pop() {
            self.undone.push(item);
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        if let Some(item) = self.undone.pop() {
            self.applied.push(item);
            true
        } else {
            false
        }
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
}

/// Persisted per-tool preferences (C# `SavedToolChoices` compatible).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct ToolChoices {
    pub sizes: HashMap<String, u8>,
    pub colors: HashMap<String, String>,
    pub shape_kind: Option<u8>,
    pub line_kind: Option<u8>,
    pub mosaic_kind: Option<u8>,
    pub mosaic_strength: Option<u8>,
}

impl ToolChoices {
    pub fn parse(raw: &str) -> Self {
        let Ok(mut parsed) = serde_json::from_str::<Self>(raw) else {
            return Self::default();
        };
        parsed.sizes.retain(|_, v| *v <= 2);
        parsed
            .colors
            .retain(|_, v| ColorRgba::parse_hex(v).is_some());
        if parsed.shape_kind.is_some_and(|v| v > 1) {
            parsed.shape_kind = None;
        }
        if parsed.line_kind.is_some_and(|v| v > 2) {
            parsed.line_kind = None;
        }
        if parsed.mosaic_kind.is_some_and(|v| v > 6) {
            parsed.mosaic_kind = None;
        }
        if parsed.mosaic_strength.is_some_and(|v| v > 2) {
            parsed.mosaic_strength = None;
        }
        parsed
    }
}

/// Composites incremental annotations onto a copy of `original` BGRA frame (supports Eraser restoring original).
pub fn render_annotations_onto_bgra(original: &BgraFrame, items: &[AnnotationItem]) -> BgraFrame {
    let mut out = original.clone();
    if items.is_empty() {
        return out;
    }
    let w = out.width;
    let h = out.height;
    for item in items {
        match item {
            AnnotationItem::Mosaic {
                rect,
                mode,
                strength,
                color,
            } => {
                let c = ColorRgba::parse_hex(color).unwrap_or(ColorRgba::rgb(0, 0, 0));
                match mode {
                    MosaicMode::Blackout => {
                        apply_blackout(&mut out.data, w, h, rect.x, rect.y, rect.width, rect.height)
                    }
                    MosaicMode::SolidRectangle | MosaicMode::SolidEllipse => apply_solid_rect(
                        &mut out.data,
                        w,
                        h,
                        rect.x,
                        rect.y,
                        rect.width,
                        rect.height,
                        c.r,
                        c.g,
                        c.b,
                    ),
                    MosaicMode::Blur => apply_blur_rect(
                        &mut out.data,
                        w,
                        h,
                        rect.x,
                        rect.y,
                        rect.width,
                        rect.height,
                        (4 << (*strength).min(2)).max(4),
                    ),
                    MosaicMode::Brush | MosaicMode::Rectangle | MosaicMode::Ellipse => {
                        apply_mosaic_rect(
                            &mut out.data,
                            w,
                            h,
                            rect.x,
                            rect.y,
                            rect.width,
                            rect.height,
                            (6 << (*strength).min(2)).max(4),
                        )
                    }
                }
            }
            AnnotationItem::Rect {
                rect,
                color,
                stroke,
                ..
            } => {
                let c = ColorRgba::parse_hex(color).unwrap_or(ColorRgba::rgb(0xF5, 0x22, 0x2D));
                let s = (*stroke).max(1) as i32;
                apply_solid_rect(
                    &mut out.data,
                    w,
                    h,
                    rect.x,
                    rect.y,
                    rect.width,
                    s,
                    c.r,
                    c.g,
                    c.b,
                );
                apply_solid_rect(
                    &mut out.data,
                    w,
                    h,
                    rect.x,
                    rect.bottom() - s,
                    rect.width,
                    s,
                    c.r,
                    c.g,
                    c.b,
                );
                apply_solid_rect(
                    &mut out.data,
                    w,
                    h,
                    rect.x,
                    rect.y,
                    s,
                    rect.height,
                    c.r,
                    c.g,
                    c.b,
                );
                apply_solid_rect(
                    &mut out.data,
                    w,
                    h,
                    rect.right() - s,
                    rect.y,
                    s,
                    rect.height,
                    c.r,
                    c.g,
                    c.b,
                );
            }
            AnnotationItem::Stroke {
                points,
                color,
                stroke,
                alpha,
            } => {
                let c = ColorRgba::parse_hex(color)
                    .unwrap_or(ColorRgba::rgb(0xF5, 0x22, 0x2D))
                    .with_alpha(*alpha);
                let r = (*stroke).max(1) as i32 / 2;
                for win in points.windows(2) {
                    draw_thick_line(&mut out.data, w, h, win[0], win[1], r.max(1), c);
                }
            }
            AnnotationItem::Arrow {
                points,
                color,
                stroke,
                ..
            } => {
                let c = ColorRgba::parse_hex(color).unwrap_or(ColorRgba::rgb(0xF5, 0x22, 0x2D));
                let r = (*stroke).max(2) as i32 / 2;
                for win in points.windows(2) {
                    draw_thick_line(&mut out.data, w, h, win[0], win[1], r.max(1), c);
                }
            }
            AnnotationItem::EraserStroke { points, radius } => {
                let rad = (*radius).max(2) as i32;
                let stride = (w * 4) as usize;
                for &(px, py) in points {
                    let x0 = (px - rad).clamp(0, w as i32);
                    let x1 = (px + rad).clamp(0, w as i32);
                    let y0 = (py - rad).clamp(0, h as i32);
                    let y1 = (py + rad).clamp(0, h as i32);
                    for y in y0..y1 {
                        for x in x0..x1 {
                            if (x - px).pow(2) + (y - py).pow(2) <= rad * rad {
                                let off = y as usize * stride + x as usize * 4;
                                out.data[off..off + 4]
                                    .copy_from_slice(&original.data[off..off + 4]);
                            }
                        }
                    }
                }
            }
            AnnotationItem::Text { .. } => {}
        }
    }
    out
}

fn draw_thick_line(
    bgra: &mut [u8],
    w: u32,
    h: u32,
    p0: (i32, i32),
    p1: (i32, i32),
    radius: i32,
    c: ColorRgba,
) {
    let dx = (p1.0 - p0.0) as f32;
    let dy = (p1.1 - p0.1) as f32;
    let steps = dx.hypot(dy).ceil().max(1.0) as i32;
    let stride = (w * 4) as usize;
    let a = c.a as f32 / 255.0;
    let inv = 1.0 - a;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let cx = (p0.0 as f32 + dx * t).round() as i32;
        let cy = (p0.1 as f32 + dy * t).round() as i32;
        let x0 = (cx - radius).clamp(0, w as i32);
        let x1 = (cx + radius + 1).clamp(0, w as i32);
        let y0 = (cy - radius).clamp(0, h as i32);
        let y1 = (cy + radius + 1).clamp(0, h as i32);
        for y in y0..y1 {
            for x in x0..x1 {
                if (x - cx).pow(2) + (y - cy).pow(2) <= radius * radius {
                    let off = y as usize * stride + x as usize * 4;
                    bgra[off] = (c.b as f32 * a + bgra[off] as f32 * inv) as u8;
                    bgra[off + 1] = (c.g as f32 * a + bgra[off + 1] as f32 * inv) as u8;
                    bgra[off + 2] = (c.r as f32 * a + bgra[off + 2] as f32 * inv) as u8;
                    bgra[off + 3] = 255;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_history_and_tool_choices_work() {
        let mut h = UndoHistory::new();
        assert!(!h.undo());
        h.add(1);
        h.add(2);
        assert!(h.undo());
        assert_eq!(h.items(), &[1]);
        assert!(h.redo());
        assert_eq!(h.items(), &[1, 2]);
        h.undo();
        h.add(3);
        assert!(!h.redo());
        assert_eq!(h.items(), &[1, 3]);

        let bad =
            ToolChoices::parse(r##"{"ShapeKind": 99, "Colors": {"A": "nope", "B": "#112233"}}"##);
        assert!(bad.shape_kind.is_none());
        assert!(!bad.colors.contains_key("A"));
        assert_eq!(bad.colors.get("B").map(String::as_str), Some("#112233"));
    }
}
