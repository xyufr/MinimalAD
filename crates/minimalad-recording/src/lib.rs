//! GPU-accelerated Windows Screen Recording engine:
//! - VideoFormat (30 FPS default + optional 60 FPS, max 4096x2304 scaling, 1-30 Mbps bitrate)
//! - RecordingArea clamping & edge resizing
//! - PointerEffects (Colors halo + expanding click rings, 1.8x Click Lens zoom)
//! - AudioTimeline A/V sync + WASAPI Loopback system audio capture (zero mic)
//! - Windows Media Foundation `IMFSinkWriter` H.264 (hardware priority: QSV/NVENC/AMD -> software fallback) + AAC 160 kbps MP4

pub mod audio;
pub mod format;
pub mod mp4;
pub mod pointer;

pub use audio::{AudioSyncAction, AudioTimeline, WasapiLoopback};
pub use format::{RecordingArea, VideoFormat};
pub use mp4::{Mp4EncoderStats, Mp4SinkWriter};
pub use pointer::{ClickKind, MouseEffect, PointerEffects};
