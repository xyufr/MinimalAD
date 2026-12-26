//! High-performance Windows Screenshot, Annotation, SIMD Image Processing, Scrolling Stitcher,
//! and Lossless FlateDecode A4 PDF Exporter.

pub mod annotations;
pub mod capture;
pub mod geometry;
pub mod pdf;
pub mod scroll;
pub mod simd_ops;

pub use annotations::{
    AnnotationItem, AnnotationTool, LineKind, MosaicMode, ShapeKind, ToolChoices, UndoHistory,
    render_annotations_onto_bgra,
};
pub use capture::{
    BgraFrame, capture_region_bgra, capture_virtual_desktop, copy_bgra_to_clipboard,
    get_active_window_bounds, save_bgra_as_image,
};
pub use geometry::{PixelRect, SelectionEdge, place_toolbar};
pub use pdf::{split_rows, write_bgra_pdf};
pub use scroll::{MAX_IMAGE_PIXELS, ScrollMismatch, ScrollStep, ScrollStitcher};
pub use simd_ops::{
    SimdCapability, apply_blackout, apply_blur_rect, apply_mosaic_rect, apply_solid_rect,
    detect_simd_capability, row_abs_diff, row_abs_diff_scalar,
};
