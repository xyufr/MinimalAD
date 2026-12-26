//! Offline text recognition through Windows.Media.Ocr. Pictures never leave the PC.
//!
//! The recognizer is created for each call and released with it, so nothing stays in memory between two uses.

mod engine;
pub mod text;

pub use engine::{Language, OcrError, languages, recognize};
pub use text::choose_language;
