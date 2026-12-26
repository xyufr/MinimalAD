//! Hardware accelerated screen recording to MP4 (H.264 and AAC).
//!
//! [`Recorder`] records an area of the screen with the sound of the PC on its own threads. The picture stays on the
//! graphics card from the screen to the encoder: Desktop Duplication, shaders for the pointer and its highlights, the
//! video processor and then the encoder of the card. Where one of them is missing, a slower way replaces it.

mod audio_timeline;
mod cursor;
mod encoder;
mod geometry;
mod gpu;
mod media;
mod monitors;
mod mouse_buttons;
mod pointer_effects;
mod recorder;
mod screen_source;
pub mod settings;
mod system_sound;
#[cfg(test)]
mod tests;
mod video_format;

pub use geometry::{Edges, PixelRect, move_area, resize_area};
pub use monitors::{Monitor, monitor_of, monitors};
pub use pointer_effects::MouseEffect;
pub use recorder::{
    CancelMode, EncoderChoice, Outcome, Recorder, RecordingError, RecordingOptions, RecordingResult, Stats,
};
pub use video_format::{FrameRate, MIN_SIZE, VideoFormat};
