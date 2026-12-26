//! Junk file preview and removal with strict safety rules.
//!
//! - Only a fixed list of folders is looked at ([`roots`]). Their paths come from Windows, never from variables, the
//!   command line or the pipe.
//! - [`scan`] changes nothing. Files are deleted only by [`clean`], by [`run`] with [`Action::Clean`] and by the
//!   elevated helper that the latter starts. The caller asks the user first; [`confirmation_text`] is the question.
//! - Every file is checked and deleted through one open handle, so a folder that is swapped for a link cannot lead the
//!   deletion to another place. Links are never followed.
//! - Recent files, files in use and everything next to them in a temporary folder stay.

mod catalog;
mod cleaner;
mod file;
mod model;
mod pipe;
mod recycle_bin;
mod request;
mod run;
mod text;

pub use catalog::{TEMP_AGE, UPDATE_AGE, clean, roots, scan};
pub use cleaner::{Action, run, run_helper};
pub use model::{CleanupCategory, CleanupResult, CleanupRoot, CleanupStatus};
pub use request::CleanupRequest;
pub use run::CleanupRun;
pub use text::{confirmation_text, describe_cleaned, describe_kept, format_size, is_cleanable, places, total_text};

#[cfg(test)]
mod tests;
