//! Thin safe wrappers over the Win32 APIs MinimalAD uses.
//!
//! Every wrapper owns what it opens and releases it on drop. Callers outside this crate, the renderer and the
//! metric collectors should rarely need `unsafe`.

pub mod handle;
pub mod process;
pub mod registry;
pub mod shell;
pub mod strings;
pub mod user_settings;

pub use handle::OwnedHandle;
pub use strings::{from_wide, wide};
pub use windows;
