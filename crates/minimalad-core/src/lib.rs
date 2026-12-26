//! Core configuration, themes, localization, paths, formatting, and zero-alloc data structures
//! shared across all MinimalAD Rust Native crates.

pub mod config;
pub mod format;
pub mod i18n;
pub mod paths;
pub mod ring_buffer;
pub mod theme;

pub const APP_NAME: &str = "MinimalAD";
pub const APP_DISPLAY_NAME: &str = "MinimalAD Rust Native";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const SERVICE_NAME: &str = "MinimalADService";
pub const SERVICE_DISPLAY_NAME: &str = "MinimalAD Lightweight Antivirus Service";
pub const PIPE_NAME: &str = r"\\.\pipe\MinimalAD.Service.Ipc.v1";
pub const GITHUB_REPO: &str = "xyufr/MinimalAD";
