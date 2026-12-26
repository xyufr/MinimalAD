//! What the pages of the other crates need from the application.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use minimalad_antivirus::models::{ScanVerdict, ServiceTelemetrySnapshot};
use minimalad_core::config::MinimalAdConfig;
use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_ipc::MinimalAdClient;
use minimalad_toolkit::defer;
use minimalad_view_security::{Host, SaveDone};
use minimalad_view_tools::ToolsHost;

use crate::app::App;
use crate::shell::PageId;

/// For the "Antivirus" page.
pub struct SecurityHost(pub Rc<App>);

impl Host for SecurityHost {
    fn client(&self) -> Arc<MinimalAdClient> {
        self.0.client.clone()
    }

    fn read_config(&self, read: &mut dyn FnMut(&MinimalAdConfig)) {
        read(&self.0.config.borrow());
    }

    fn change_config(&self, change: Box<dyn FnOnce(&mut MinimalAdConfig)>, done: SaveDone) {
        self.0.change_config(change, |app, result| {
            done(result);
            app.refresh_window();
        });
    }

    fn read_telemetry(&self, read: &mut dyn FnMut(Option<&ServiceTelemetrySnapshot>)) {
        read(self.0.telemetry.borrow().as_ref());
    }

    fn telemetry_changed(&self) {
        self.0.refresh_telemetry();
    }

    fn set_status(&self, text: String) {
        self.0.set_status(text);
    }

    fn sync_defender(&self) {
        self.0.optimize_defender(true);
    }

    fn is_defender_busy(&self) -> bool {
        self.0.defender_busy.get()
    }

    fn show_page(&self) {
        // Showing the window reaches the page, which may be the caller.
        let app = self.0.clone();
        defer(move || app.show_page(PageId::Antivirus));
    }
}

/// For the pages about the disk, cleanup and startup items.
pub fn tools(app: &Rc<App>) -> ToolsHost {
    let (for_status, for_scan) = (app.clone(), app.clone());
    ToolsHost {
        status: Rc::new(move |text| for_status.set_status(text)),
        scan_file: Rc::new(move |file, malware_found| scan_file(&for_scan, file, malware_found)),
    }
}

/// The user stays on the page, and the result appears in the status line.
fn scan_file(app: &Rc<App>, file: PathBuf, malware_found: Rc<dyn Fn()>) {
    type Waiting = Vec<(u64, Rc<dyn Fn()>)>;
    thread_local! {
        static WAITING: std::cell::RefCell<Waiting> = const { std::cell::RefCell::new(Vec::new()) };
        static NUMBER: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }
    app.set_status(tf!("ScanningFileFmt", file.display().to_string()));
    // Callbacks stay on this thread. Each scan finds its own by number.
    let number = NUMBER.replace(NUMBER.get() + 1);
    WAITING.with_borrow_mut(|w| w.push((number, malware_found)));
    app.spawn(
        move |client| client.scan_file(&file, &AtomicBool::new(false)),
        move |app, result| {
            let own = |w: &mut Waiting| w.iter().position(|(n, _)| *n == number).map(|i| w.swap_remove(i).1);
            let malware_found = WAITING.with_borrow_mut(own);
            let result = match result {
                Ok(result) => result,
                Err(error) => return app.set_status(error.to_string()),
            };
            let verdict = t(match result.verdict {
                ScanVerdict::Clean => "ShellVerdictClean",
                ScanVerdict::MalwareDetected => "ShellVerdictThreat",
                ScanVerdict::Skipped => "ShellVerdictSkipped",
                ScanVerdict::Error => "ShellVerdictError",
            });
            let threat = result.threat_name.as_deref().unwrap_or("");
            let text = tf!("FileScanDoneFmt", verdict, threat, result.elapsed.as_secs_f64() * 1000.0);
            app.set_status(text.as_str());
            if result.verdict == ScanVerdict::MalwareDetected {
                app.warn(text);
                if let Some(call) = malware_found {
                    call();
                }
            }
            app.refresh_telemetry();
        },
    );
}
