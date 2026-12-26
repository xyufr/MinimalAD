//! Configuration, localization, paths and small helpers shared by every MinimalAD crate.

pub mod config;
pub mod dev_environment;
pub mod format;
pub mod i18n;
pub mod paths;
pub mod text;
pub mod time;

/// Version shown in the UI and compared with GitHub releases.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub const SERVICE_NAME: &str = "MinimalADService";
pub const SERVICE_DISPLAY_NAME: &str = "MinimalAD Lightweight Antivirus Service";
