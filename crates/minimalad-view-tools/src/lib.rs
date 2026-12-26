//! Pages for disk usage, cleanup and startup items.
//!
//! The program must answer two command lines of its elevated copy before it opens a window:
//! `minimalad_cleanup::run_helper(args)` for `--system-cleanup` and `minimalad_startup::run_helper(args)` for
//! `--startup-switch`. Both return the exit code.

mod cleanup;
mod disk;
mod parts;
mod startup;
mod timer;

use std::path::PathBuf;
use std::rc::Rc;

pub use cleanup::{CleanupPage, RunCleanup};
pub use disk::DiskUsagePage;
pub use startup::{StartupPage, StartupSystem};

/// What the pages need from the program. All callbacks run on the UI thread, while the page is borrowed.
#[derive(Clone)]
pub struct ToolsHost {
    /// A text for the status line of the window.
    pub status: Rc<dyn Fn(String)>,
    /// Scans one file like a manual scan. When malware was found, call the second argument at the end, because the file
    /// may be in quarantine and the list of startup items is out of date.
    pub scan_file: Rc<dyn Fn(PathBuf, Rc<dyn Fn()>)>,
}

impl ToolsHost {
    fn say(&self, text: impl Into<String>) {
        (self.status)(text.into());
    }
}
