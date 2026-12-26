//! Direct2D / DirectWrite renderer.
//!
//! A frame is a [`Scene`]: a flat list of drawing commands. Comparing it with the previous one gives the area that
//! changed, so only that part is drawn and presented. Nothing here runs on its own: a surface draws when it is told to.

pub mod geometry;
pub mod gpu;
pub mod layered;
pub mod paint;
pub mod path;
pub mod scene;
pub mod surface;
pub mod text;

pub use geometry::{Point, Rect, Size, pt, rect};
pub use scene::{Brushed, Color, Fill, Picture, Scene};
pub use text::{Align, FontFace, TextEngine, TextStyle};
