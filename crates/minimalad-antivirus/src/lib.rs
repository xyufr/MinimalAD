//! Signature engines, scan cache, quarantine, real-time monitor and read-only security audit.
//!
//! Everything here is plain blocking code: call it from a worker thread. Files named by somebody else (a client
//! of the service) are only opened through [`access::Caller`], with the rights of that client.

pub mod access;
pub mod cache;
pub mod clamav;
pub mod defender;
pub mod dev_filter;
pub mod engine;
mod hash;
mod http;
mod inflate;
pub mod models;
pub mod monitor;
pub mod quarantine;
pub mod runtime;
pub mod scanner;
pub mod signatures;
pub mod updater;
mod wmi;
pub mod wsc;

pub use access::Caller;
pub use models::{ScanResult, ScanVerdict, SignatureDatabaseInfo, SignatureUpdateResult};
pub use quarantine::QuarantineItem;
pub use runtime::AntivirusRuntime;
