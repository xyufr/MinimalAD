//! GitHub release check, verified download and hand-over.
//!
//! Everything here blocks, so the UI calls it on a worker thread. The usual order is
//! [`Updater::find`] → [`Updater::download`] → [`start_installer`] → exit, or [`replace_portable`] in portable mode.

mod apply;
mod http;
mod lock;
mod release;
mod settings;
mod signature;
mod updater;
mod version;

pub use apply::{
    PORTABLE_BACKUP_SUFFIX, installer_arguments, remove_portable_backup, replace_portable, start_installer,
};
pub use http::{Body, Transport, WinHttp};
pub use lock::UpdateLock;
pub use release::{AppRelease, MAX_DOWNLOAD_BYTES};
pub use settings::AutoCheck;
pub use signature::{Signature, check_signature, require_same_signer, subject};
pub use updater::{CHECK_INTERVAL, FIRST_CHECK_DELAY, Updater, VerifiedUpdate, open_verified};
pub use version::Version;

/// Why an update did not happen. The texts are for `UpdateFailedFmt`; [`UpdateError::is_silent`] tells which are none.
#[derive(Debug)]
pub enum UpdateError {
    /// No connection, a timeout or an HTTP error.
    Network(String),
    /// The answer or the file cannot be trusted.
    Invalid(String),
    Io(std::io::Error),
    Cancelled,
    /// Another MinimalAD is updating right now.
    Busy,
    /// The administrator prompt was declined.
    Declined,
    Launch(String),
}

impl UpdateError {
    /// The user stopped it, so there is nothing to report.
    pub fn is_silent(&self) -> bool {
        matches!(self, Self::Cancelled | Self::Declined)
    }
}

impl std::fmt::Display for UpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Network(text) | Self::Invalid(text) | Self::Launch(text) => f.write_str(text),
            Self::Io(e) => write!(f, "{e}"),
            Self::Cancelled => f.write_str("The download was cancelled."),
            Self::Busy => f.write_str("Another update is already running."),
            Self::Declined => f.write_str("The administrator prompt was declined."),
        }
    }
}

impl std::error::Error for UpdateError {}

impl From<std::io::Error> for UpdateError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, UpdateError>;

#[cfg(test)]
pub(crate) mod test_support {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A folder of its own for one test, removed afterwards.
    pub struct TestDir(PathBuf);

    impl TestDir {
        pub fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let name = format!("minimalad-update-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
            let path = std::env::temp_dir().join(name);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
