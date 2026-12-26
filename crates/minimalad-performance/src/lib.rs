//! High-performance native Windows system telemetry, multi-tier ring-buffer history,
//! Microsoft Defender spike tracker, Developer Performance Overlay metrics, and native
//! Windows 11 Taskbar Performance Monitor (zero DLL injection).

pub mod collector;
pub mod defender_spikes;
pub mod history;
pub mod models;
pub mod taskbar;

pub use collector::{SystemMetricsCollector, is_dev_tool_process};
pub use defender_spikes::DefenderSpikeTracker;
pub use history::MultiTierHistoryStore;
pub use models::*;
pub use taskbar::{TaskbarMonitorConfigState, TaskbarMonitorHost};
