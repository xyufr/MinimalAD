//! Event-driven native UI toolkit.
//!
//! A [`View`] describes its whole window in [`View::ui`] each time something happened: input, new data, or a running
//! animation. The description becomes a scene, and only the area that differs from the last scene is drawn. Between
//! events nothing runs at all.
//!
//! Widgets are addressed by [`Id`]. State that belongs to the toolkit (scroll positions, animations, focus, carets) is
//! kept by id between frames; everything else lives in the view.

pub mod access;
pub mod charts;
pub mod dialogs;
pub mod executor;
pub mod icons;
pub mod overlay;
pub mod table;
pub mod text_box;
pub mod theme;
pub mod tray;
pub mod ui;
pub mod widgets;
pub mod window;

pub use executor::{Task, UiHandle, Waker, defer};
pub use minimalad_renderer as renderer;
pub use minimalad_renderer::{Align, Color, Fill, FontFace, Point, Rect, Scene, Size, TextStyle, pt, rect};
pub use overlay::{MenuItem, Prompt, PromptKind};
pub use table::{Column, TableResponse, TableState};
pub use theme::{Palette, Theme, palette};
pub use ui::{Event, Flow, Id, Key, MouseButton, Node, Response, Role, Ui};
pub use widgets::ButtonKind;
pub use window::{Frame, Page, View, Window, WindowOptions, run};
