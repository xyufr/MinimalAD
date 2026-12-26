//! Back ends that change nothing on the PC, for the tests and for the pictures of the example.
#![allow(dead_code, reason = "the tests and the example use different parts")]

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use minimalad_installer::{Edition, Installed, Options, PathProblem, Plan, Removed, SetupError, Step};
use minimalad_update::{AppRelease, Signature, UpdateError, Version};
use minimalad_view_setup::backend::{Package, SetupBackend, UpdateBackend};

pub struct FakeSetup {
    pub has_service: bool,
    pub upgrade: bool,
    /// How long each step takes.
    pub pause: Duration,
    /// What the next installation or uninstallation ends with; after that they work.
    pub error: Mutex<Option<SetupError>>,
    pub removed: Removed,
    pub installed: Mutex<Vec<Options>>,
    pub purged: Mutex<Vec<bool>>,
}

impl Default for FakeSetup {
    fn default() -> Self {
        Self {
            has_service: true,
            upgrade: false,
            pause: Duration::ZERO,
            error: Mutex::default(),
            removed: Removed::default(),
            installed: Mutex::default(),
            purged: Mutex::default(),
        }
    }
}

impl SetupBackend for FakeSetup {
    fn options(&self) -> Options {
        Options { install_dir: r"C:\Program Files\MinimalAD".into(), ..Options::default() }
    }

    fn has_service(&self) -> bool {
        self.has_service
    }

    /// The names of the folders decide, so that nothing depends on this PC.
    fn plan(&self, options: &Options) -> Result<Plan, SetupError> {
        let text = options.install_dir.to_string_lossy().into_owned();
        for (part, problem) in [
            ("Windows", PathProblem::SystemFolder),
            ("Public", PathProblem::UserWritable),
            ("Documents", PathProblem::NotEmpty),
        ] {
            if text.contains(part) {
                return Err(SetupError::InvalidFolder(problem));
            }
        }
        if !text.starts_with(r"C:\") {
            return Err(SetupError::InvalidFolder(PathProblem::NotAbsolute));
        }
        let folder = options.install_dir.clone();
        let version = Some(Version::new(1, 0, 11));
        Ok(Plan {
            folder: folder.clone(),
            upgrade_from: self.upgrade.then_some(Installed { folder, version, edition: Edition::CSharp }),
            existing_service: self.upgrade,
            bytes_needed: 9_437_184,
            bytes_free: Some(126_000_000_000),
        })
    }

    fn install(&self, options: &Options, on_step: &mut dyn FnMut(Step)) -> Result<(), SetupError> {
        self.installed.lock().unwrap().push(options.clone());
        for step in Step::ALL {
            std::thread::sleep(self.pause);
            on_step(step);
        }
        self.error.lock().unwrap().take().map_or(Ok(()), Err)
    }

    fn uninstall(&self, purge: bool) -> Result<Removed, SetupError> {
        self.purged.lock().unwrap().push(purge);
        std::thread::sleep(self.pause);
        self.error.lock().unwrap().take().map_or_else(|| Ok(self.removed.clone()), Err)
    }
}

pub fn failed(left_behind: &[&str]) -> SetupError {
    SetupError::Failed {
        step: Step::StartService,
        message: "The service stopped right after its start (code 1053).".into(),
        left_behind: left_behind.iter().map(|s| (*s).into()).collect(),
    }
}

pub struct FakeUpdates {
    pub installed: bool,
    pub signature: Signature,
    pub nothing_new: bool,
    pub notes: String,
    /// Between two percents.
    pub pause: Duration,
    pub apply_pause: Duration,
    /// Errors of the next calls.
    pub find_error: Mutex<Option<UpdateError>>,
    pub download_error: Mutex<Option<UpdateError>>,
    pub apply_error: Mutex<Option<UpdateError>>,
    /// The download stands still at this percent until it is cancelled.
    pub stop_at: Option<u8>,
    pub downloads: AtomicU32,
    pub quiet: Mutex<Vec<bool>>,
    pub applied: std::sync::Arc<AtomicU32>,
}

impl Default for FakeUpdates {
    fn default() -> Self {
        Self {
            installed: true,
            signature: Signature::Unsigned,
            nothing_new: false,
            notes: "Fixes and small improvements.".into(),
            pause: Duration::ZERO,
            apply_pause: Duration::ZERO,
            find_error: Mutex::default(),
            download_error: Mutex::default(),
            apply_error: Mutex::default(),
            stop_at: None,
            downloads: AtomicU32::new(0),
            quiet: Mutex::default(),
            applied: Default::default(),
        }
    }
}

struct FakePackage {
    signature: Signature,
    error: Mutex<Option<UpdateError>>,
    applied: std::sync::Arc<AtomicU32>,
    pause: Duration,
}

impl Package for FakePackage {
    fn signature(&self) -> &Signature {
        &self.signature
    }

    fn apply(&self) -> Result<(), UpdateError> {
        std::thread::sleep(self.pause);
        self.applied.fetch_add(1, Ordering::SeqCst);
        self.error.lock().unwrap().take().map_or(Ok(()), Err)
    }
}

impl UpdateBackend for FakeUpdates {
    fn known(&self) -> Option<AppRelease> {
        (!self.nothing_new).then(|| AppRelease {
            version: Version::new(2, 1, 0),
            url: "https://github.com/xyufr/MinimalAD/releases/download/v2.1.0/MinimalAD.exe".into(),
            size: 8_912_345,
            sha256: "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08".into(),
            notes: self.notes.clone(),
        })
    }

    fn find(&self) -> Result<Option<AppRelease>, UpdateError> {
        std::thread::sleep(self.pause * 20);
        self.find_error.lock().unwrap().take().map_or_else(|| Ok(self.known()), Err)
    }

    fn check_quietly(&self, automatic: bool) -> Option<Version> {
        self.quiet.lock().unwrap().push(automatic);
        self.known().filter(|_| automatic).map(|r| r.version)
    }

    fn download(
        &self,
        _: &AppRelease,
        progress: &mut dyn FnMut(u8),
        cancel: &AtomicBool,
    ) -> Result<Box<dyn Package>, UpdateError> {
        self.downloads.fetch_add(1, Ordering::SeqCst);
        for percent in 0..=100 {
            progress(percent);
            std::thread::sleep(self.pause);
            while self.stop_at == Some(percent) && !cancel.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(5));
            }
            if cancel.load(Ordering::Relaxed) {
                return Err(UpdateError::Cancelled);
            }
        }
        if let Some(error) = self.download_error.lock().unwrap().take() {
            return Err(error);
        }
        Ok(Box::new(FakePackage {
            signature: self.signature.clone(),
            error: Mutex::new(self.apply_error.lock().unwrap().take()),
            applied: self.applied.clone(),
            pause: self.apply_pause,
        }))
    }

    fn is_installed(&self) -> bool {
        self.installed
    }
}

pub fn folder(text: &str) -> PathBuf {
    text.into()
}
