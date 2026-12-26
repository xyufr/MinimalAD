//! Symbols of the capture tools on a 24 x 24 grid: an outline and a filled part. Taken from the C# version, because
//! the icon font of Windows has no good ones for most of them.

use minimalad_toolkit::{Color, Rect, Scene};

#[derive(Clone, Copy, Debug)]
pub struct Symbol(pub &'static str, pub &'static str);

impl Symbol {
    pub fn draw(self, scene: &mut Scene, area: Rect, color: Color) {
        if !self.1.is_empty() {
            scene.path(area, 24.0, self.1, Some(color), None);
        }
        if !self.0.is_empty() {
            scene.path(area, 24.0, self.0, None, Some((area.w * 1.8 / 24.0, color)));
        }
    }
}

pub const SHAPE: Symbol = Symbol(
    "M10,16 H5 A2,2 0 0 1 3,14 V6 A2,2 0 0 1 5,4 H15 A2,2 0 0 1 17,6 V8.5 M21,14.5 A5.5,5.5 0 1 1 10,14.5 A5.5,5.5 0 1 1 21,14.5",
    "",
);
pub const LINE: Symbol = Symbol("M3,17 L9,10 L13,14 L20,7 M15,7 H20 V12", "");
pub const PENCIL: Symbol = Symbol("M4,20 L5,15.5 L16,4.5 L19.5,8 L8.5,19 Z M13.5,7 L17,10.5", "");
pub const MARKER: Symbol = Symbol(
    "M10,12 L15.5,4 L20.5,8 L14.5,15.5 Z M10,12 L7.5,15.5 L11,18.5 L14.5,15.5",
    "M7.5,15.5 L4,20 H9.5 L11,18.5 Z",
);
pub const MOSAIC: Symbol = Symbol("M4,4 H20 V20 H4 Z", "M4,4 H12 V12 H4 Z M12,12 H20 V20 H12 Z");
pub const MOSAIC_ELLIPSE: Symbol =
    Symbol("M21,12 A9,8 0 1 1 3,12 A9,8 0 1 1 21,12", "M6.5,6.5 H12 V12 H6.5 Z M12,12 H17.5 V17.5 H12 Z");
pub const BLACKOUT: Symbol = Symbol("", "M3,5 H21 V19 H3 Z");
pub const BLUR: Symbol = Symbol(
    "M6,8 C6,4 9,3 12,3 C15,3 18,4 18,8 M4,12 H20 M6,16 C6,20 9,21 12,21 C15,21 18,20 18,16 M5,8 H19 M5,16 H19",
    "",
);
pub const SOLID_RECTANGLE: Symbol = Symbol("M3,5 H21 V19 H3 Z", "M6.5,8.5 H17.5 V15.5 H6.5 Z");
pub const SOLID_ELLIPSE: Symbol =
    Symbol("M21,12 A9,7 0 1 1 3,12 A9,7 0 1 1 21,12", "M17,12 A5,3.5 0 1 1 7,12 A5,3.5 0 1 1 17,12");
pub const FINE: Symbol = Symbol("M4,4 H20 V20 H4 Z M8,4 V20 M12,4 V20 M16,4 V20 M4,8 H20 M4,12 H20 M4,16 H20", "");
pub const MEDIUM: Symbol = Symbol("M3,3 H21 V21 H3 Z M9,3 V21 M15,3 V21 M3,9 H21 M3,15 H21", "");
pub const COARSE: Symbol = Symbol("M4,4 H20 V20 H4 Z M12,4 V20 M4,12 H20", "");
pub const TEXT: Symbol = Symbol("M5,7.5 V5 H19 V7.5 M12,5 V19 M9,19 H15", "");
pub const ERASER: Symbol = Symbol("M9,20 L3.5,14.5 L14,4 L20.5,10.5 L11,20 Z", "M8.5,9.5 L15,16 L11,20 H9 L3.5,14.5 Z");
pub const PICKER: Symbol = Symbol(
    "M12.5,8.5 L5,16 L4,20 L8,19 L15.5,11.5 M11,7 L17,13",
    "M12.8,8.2 L16.6,4.4 C17.6,3.4 19.2,3.4 20,4.4 C20.8,5.2 20.7,6.6 19.7,7.5 L15.9,11.3 Z",
);
pub const UNDO: Symbol = Symbol("", "M10,5 V9 C17,9.5 20,13 21,19 C18,15.5 15,14 10,14 V18 L3,11.5 Z");
pub const REDO: Symbol = Symbol("", "M14,5 V9 C7,9.5 4,13 3,19 C6,15.5 9,14 14,14 V18 L21,11.5 Z");
pub const READ_TEXT: Symbol =
    Symbol("M4,8 V4 H8 M16,4 H20 V8 M20,16 V20 H16 M8,20 H4 V16 M8.5,10 V8.5 H15.5 V10 M12,8.5 V16", "");
pub const SCROLL: Symbol = Symbol("M5,8 V3 H19 V8 M5,12 V13 M19,12 V13 M12,8 V20 M7.5,15.5 L12,20 L16.5,15.5", "");
pub const CLOSE: Symbol = Symbol("M5,5 L19,19 M19,5 L5,19", "");
pub const PIN: Symbol = Symbol(
    "M9,15 L4,20",
    "M14,3 L21,10 L19.5,11.5 L18.5,11 L15,14.5 L14.8,18 L13.3,19.5 L4.5,10.7 L6,9.2 L9.5,9 L13,5.5 L12.5,4.5 Z",
);
pub const SAVE: Symbol = Symbol("M4,4 H17 L20,7 V20 H4 Z M8,4 V9 H15 V4 M7,20 V13 H17 V20", "");
pub const COPY: Symbol = Symbol("M8,8 H20 V20 H8 Z M16,8 V4 H4 V16 H8", "");
pub const RECTANGLE: Symbol = Symbol("M4,6 H20 V18 H4 Z", "");
pub const ELLIPSE: Symbol = Symbol("M21,12 A9,6.5 0 1 1 3,12 A9,6.5 0 1 1 21,12", "");
pub const ARROW: Symbol = Symbol("M4,20 L20,4 M12,4 H20 V12", "");
pub const STRAIGHT: Symbol = Symbol("M4,20 L20,4", "");
pub const AREA: Symbol = Symbol("M4,8 V4 H8 M16,4 H20 V8 M20,16 V20 H16 M8,20 H4 V16 M12,9 V15 M9,12 H15", "");
pub const SCREEN: Symbol = Symbol("M3,4 H21 V16 H3 Z M8,20 H16 M12,16 V20", "");
pub const WINDOW: Symbol = Symbol("M3,5 H21 V19 H3 Z M3,9.5 H21", "");
