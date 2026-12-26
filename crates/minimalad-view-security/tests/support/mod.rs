//! An application around the page, with its own data folder and without a service.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use minimalad_antivirus::models::ServiceTelemetrySnapshot;
use minimalad_core::config::{EngineBackendMode, MinimalAdConfig};
use minimalad_core::paths;
use minimalad_ipc::MinimalAdClient;
use minimalad_toolkit::window::Page;
use minimalad_toolkit::*;
use minimalad_view_security::{Antivirus, AntivirusPage, Host, SaveDone};

/// Harmless, but the test rule below calls it a threat.
pub const THREAT: &[u8] = b"MINIMALAD-UI-TEST-SYNTHETIC-THREAT";
const RULE: &str = "Test.Synthetic.UI:0:*:4d494e494d414c41442d55492d544553542d53594e544845544943\n";

/// A new folder that everything in this process uses as its data folder.
pub fn folder() -> &'static PathBuf {
    static FOLDER: OnceLock<PathBuf> = OnceLock::new();
    FOLDER.get_or_init(|| {
        let folder = std::env::temp_dir().join(format!("minimalad-security-ui-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("data")).unwrap();
        std::fs::write(folder.join("rule.ndb"), RULE).unwrap();
        // SAFETY: called before other threads of this program start.
        unsafe { std::env::set_var("MINIMALAD_DATA_DIR", folder.join("data")) };
        folder
    })
}

/// A folder with clean files and, with `threats`, some that the test rule finds.
#[allow(dead_code)]
pub fn sample(threats: usize) -> PathBuf {
    let sample = folder().join(format!("Téléchargements {threats}"));
    std::fs::create_dir_all(&sample).unwrap();
    for i in 0..14 {
        std::fs::write(sample.join(format!("document {i:02}.txt")), format!("nothing special {i}")).unwrap();
    }
    for i in 0..threats {
        let name = format!("setup with a rather long file name that does not fit into its column {i}.exe");
        std::fs::write(sample.join(name), THREAT).unwrap();
    }
    sample
}

pub struct FakeApp {
    client: Arc<MinimalAdClient>,
    pub config: RefCell<MinimalAdConfig>,
    telemetry: RefCell<ServiceTelemetrySnapshot>,
    pub status: RefCell<String>,
    pub synced: Cell<u32>,
    pub shown: Cell<u32>,
}

impl FakeApp {
    pub fn new() -> Rc<Self> {
        let client = {
            assert!(folder().starts_with(std::env::temp_dir()) && paths::is_redirected());
            Arc::new(MinimalAdClient::new())
        };
        let mut config = client.config();
        config.engine_mode = EngineBackendMode::BuiltinLightweight;
        config.monitored_directories = vec![r"C:\Users\Public\Downloads".into(), r"C:\Users\Public\Desktop".into()];
        config.trusted_dev_directories = vec![
            r"C:\Program Files\Microsoft Visual Studio\2022\Community".into(),
            r"D:\Work\Repositories\a-solution-with-a-very-long-name\that-does-not-fit-into-the-list".into(),
        ];
        client.save_config(&config).unwrap();
        assert!(client.import_signature_file(&folder().join("rule.ndb")).unwrap().success);
        let telemetry = RefCell::new(client.telemetry());
        Rc::new(Self {
            client,
            config: RefCell::new(config),
            telemetry,
            status: RefCell::default(),
            synced: Cell::new(0),
            shown: Cell::new(0),
        })
    }
}

impl Host for FakeApp {
    fn client(&self) -> Arc<MinimalAdClient> {
        self.client.clone()
    }
    fn read_config(&self, read: &mut dyn FnMut(&MinimalAdConfig)) {
        read(&self.config.borrow());
    }
    fn change_config(&self, change: Box<dyn FnOnce(&mut MinimalAdConfig)>, done: SaveDone) {
        change(&mut self.config.borrow_mut());
        done(self.client.save_config(&self.config.borrow()).map_err(|e| e.to_string()));
    }
    fn read_telemetry(&self, read: &mut dyn FnMut(Option<&ServiceTelemetrySnapshot>)) {
        read(Some(&self.telemetry.borrow()));
    }
    fn telemetry_changed(&self) {
        *self.telemetry.borrow_mut() = self.client.telemetry();
    }
    fn set_status(&self, text: String) {
        *self.status.borrow_mut() = text;
    }
    fn sync_defender(&self) {
        self.synced.set(self.synced.get() + 1);
    }
    fn is_defender_busy(&self) -> bool {
        false
    }
    fn show_page(&self) {
        self.shown.set(self.shown.get() + 1);
    }
}

/// The page with the margins and the status line of the main window.
pub struct Shell {
    pub app: Rc<FakeApp>,
    #[allow(dead_code)]
    pub antivirus: Rc<Antivirus>,
    pub page: AntivirusPage,
    /// Gets the keyboard focus in the next frame.
    pub focus: Cell<Option<&'static str>>,
}

impl Shell {
    pub fn new() -> Self {
        let app = FakeApp::new();
        let antivirus = Antivirus::new(app.clone());
        let page = AntivirusPage::new(antivirus.clone());
        Self { app, antivirus, page, focus: Cell::new(None) }
    }
}

impl View for Shell {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let mut area = ui.bounds();
        let c = ui.colors;
        ui.scene.fill(area, c.background);
        let line = area.cut_bottom(28.0);
        ui.label(line.inset_xy(24.0, 0.0), &*self.app.status.borrow(), widgets::SMALL, c.text_muted);
        if let Some(id) = self.focus.take() {
            ui.set_focus(id);
        }
        self.page.ui(ui, area.inset(20.0));
    }

    fn destroyed(&mut self) {
        window::quit(0);
    }
}
