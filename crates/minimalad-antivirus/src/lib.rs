//! MinimalAD Antivirus Engine — ClamAV-compatible built-in engine, external ClamAV integration,
//! scan cache, developer build-artifact filter, XOR quarantine vault, real-time monitor,
//! Defender optimizer, and read-only WSC compliance inspector.

pub mod cache;
pub mod dev_filter;
pub mod engine;
pub mod models;
pub mod quarantine;
pub mod realtime;
pub mod signatures;
pub mod wsc;

pub use cache::FileScanCache;
pub use dev_filter::{DevEnvironmentDetector, DevEnvironmentFilter};
pub use engine::{
    BuiltinClamFormatEngine, ClamAvExternalEngine, CompositeAntivirusEngine, SignatureUpdater,
};
pub use models::*;
pub use quarantine::QuarantineManager;
pub use realtime::RealTimeMonitor;
pub use signatures::SignatureDatabase;
pub use wsc::{DefenderOptimizer, WscComplianceInspector};
