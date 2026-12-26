//! Screen capture, annotation raster work, scrolling stitcher and PDF export.
//!
//! No windows are created here. Everything is a plain blocking function or struct for the UI to call.

pub mod annotation;
pub mod bitmap;
pub mod choices;
pub mod clipboard;
mod compress;
pub mod duplication;
pub mod effects;
pub mod encode;
mod error;
pub mod geometry;
pub mod grab;
pub mod hotkey;
pub mod output;
pub mod pdf;
pub mod screen;
pub mod scroll;
pub mod settings;
pub mod simd;
pub mod stitcher;
mod strips;
pub mod undo;

pub use bitmap::{Bitmap, PixelRows};
pub use choices::ToolChoices;
pub use error::{CaptureError, Result};
pub use geometry::PixelRect;
pub use hotkey::Hotkey;
pub use screen::{MonitorArea, ScreenCapture};
pub use settings::{FolderKind, HotkeyKind, Settings};
pub use stitcher::ScrollStitcher;
pub use undo::UndoHistory;

#[cfg(test)]
mod test_page;
