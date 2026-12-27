//! Native system metrics, history and Defender spike tracking.
//!
//! [`Monitor`] runs one thread that sleeps on a timer and an event. Libraries that only some metrics need (PDH, DXGI,
//! NVML, IP Helper) are loaded on demand and unloaded again, so none of them is an import of this crate.

mod collector;
mod counters;
mod defender;
mod gpu;
mod history;
mod models;
mod monitor;
mod native;
mod network;
mod pdh;
mod processes;
pub mod self_metrics;
mod spikes;
mod storage;
mod temperatures;
mod trace;

pub use collector::{Collector, Needs};
pub use history::{HistoryStore, RingBuffer, write_csv};
pub use models::*;
pub use monitor::{Monitor, PauseReason, SamplingCost};
pub use processes::is_dev_tool;
pub use spikes::{AlertSettings, SpikeTracker};
pub use temperatures::set_note_folder;
pub use trace::{SENSORS_VARIABLE, set_reporter};
