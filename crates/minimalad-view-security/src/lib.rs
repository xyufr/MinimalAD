//! The "Antivirus" page: scans, quarantine, engine and signatures, developer tools, and the Security Center audit.
//!
//! The application implements [`Host`], makes one [`Antivirus`], and gives it to [`AntivirusPage::new`] whenever it
//! builds the page. The tray icon and the overview start scans through the same [`Antivirus`].

mod antivirus;
mod audit;
mod engine;
mod page;
mod quarantine;
mod scan;
mod settings;

use std::sync::Arc;

use minimalad_antivirus::models::ServiceTelemetrySnapshot;
use minimalad_core::config::MinimalAdConfig;
use minimalad_ipc::MinimalAdClient;

pub use antivirus::Antivirus;
pub use page::{AntivirusPage, Section};

pub type SaveDone = Box<dyn FnOnce(Result<(), String>) + Send>;

/// What the page needs from the application. All calls come from the UI thread.
pub trait Host {
    fn client(&self) -> Arc<MinimalAdClient>;

    /// Hands the current configuration to `read`. Called in every frame, so it must not load anything.
    fn read_config(&self, read: &mut dyn FnMut(&MinimalAdConfig));

    /// Changes the configuration, saves it on another thread and calls `done` with the outcome, on any thread. The
    /// window must be redrawn afterwards.
    fn change_config(&self, change: Box<dyn FnOnce(&mut MinimalAdConfig)>, done: SaveDone);

    /// Hands the last known state of the service to `read`, or `None` before the first answer. Called in every frame.
    fn read_telemetry(&self, read: &mut dyn FnMut(Option<&ServiceTelemetrySnapshot>));

    /// Something changed in the service, such as its signatures. Ask for its state again.
    fn telemetry_changed(&self);

    /// Text for the status line. Also redraws the main window.
    fn set_status(&self, text: String);

    /// Limits Defender's CPU use and excludes the trusted folders of the configuration, after the administrator
    /// prompt. The host reports the result.
    fn sync_defender(&self);
    fn is_defender_busy(&self) -> bool;

    /// Brings the main window to the front and switches it to this page.
    fn show_page(&self);
}
