//! Everything in this crate that touches the PC. Tests and examples put something harmless in its place.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use minimalad_capture::scroll::{ScreenHost, ScrollHost};
use minimalad_capture::{Bitmap, CaptureError, PixelRect, PixelRows, ScreenCapture, Settings, clipboard, screen};
use minimalad_ocr::{Language, OcrError};
use minimalad_toolkit::WindowOptions;
use minimalad_toolkit::window::Place;

type Result<T, E = CaptureError> = std::result::Result<T, E>;
type Recognize = dyn Fn(&Bitmap, &str, &AtomicBool) -> Result<String, OcrError> + Send + Sync;

#[derive(Clone)]
pub struct Services {
    pub settings: Settings,
    /// Takes the picture that the overlay shows.
    pub take: Arc<dyn Fn() -> Result<ScreenCapture> + Send + Sync>,
    pub active_window: Arc<dyn Fn() -> Option<PixelRect> + Send + Sync>,
    /// All windows a screenshot can show, front to back.
    pub windows: Arc<dyn Fn() -> Vec<screen::WindowArea> + Send + Sync>,
    pub cursor: Arc<dyn Fn() -> (i32, i32) + Send + Sync>,
    pub copy_image: Arc<dyn Fn(isize, &dyn PixelRows) -> Result<()> + Send + Sync>,
    pub copy_text: Arc<dyn Fn(isize, &str) -> Result<()> + Send + Sync>,
    pub languages: Arc<dyn Fn() -> Result<Vec<Language>, OcrError> + Send + Sync>,
    pub recognize: Arc<Recognize>,
    pub scroll_host: Arc<dyn Fn() -> Box<dyn ScrollHost> + Send + Sync>,
    /// Keep the windows of a scrolling capture out of its pictures. Off, they can be checked with a screenshot.
    pub hide_from_capture: bool,
    /// Claim shortcuts from Windows.
    pub register_hotkeys: bool,
    /// For tests: windows appear here instead of in front of the user, and never take the keyboard.
    pub hidden_place: Option<(i32, i32)>,
}

impl Services {
    pub(crate) fn window(&self, mut options: WindowOptions) -> WindowOptions {
        if let Some((x, y)) = self.hidden_place {
            options.no_activate = true;
            if matches!(options.place, Place::Center) {
                options.place = Place::At(x, y);
            }
        }
        options
    }

    /// The real screen, clipboard and settings.
    pub fn real() -> Self {
        Self {
            settings: Settings::user(),
            take: Arc::new(ScreenCapture::take_desktop),
            active_window: Arc::new(screen::active_window_bounds),
            windows: Arc::new(screen::visible_windows),
            cursor: Arc::new(screen::cursor),
            copy_image: Arc::new(clipboard::copy_image),
            copy_text: Arc::new(clipboard::copy_text),
            languages: Arc::new(minimalad_ocr::languages),
            recognize: Arc::new(minimalad_ocr::recognize),
            scroll_host: Arc::new(|| Box::new(ScreenHost::default())),
            hide_from_capture: true,
            register_hotkeys: true,
            hidden_place: None,
        }
    }
}
