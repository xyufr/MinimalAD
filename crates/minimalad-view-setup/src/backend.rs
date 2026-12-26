//! What the windows need from the PC. All functions are called on worker threads and may block.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use minimalad_installer::{CommandLine, Mode, Options, Plan, Removed, SetupError, Step, System};
use minimalad_update::{AppRelease, Signature, UpdateError, Updater, VerifiedUpdate, Version};

pub trait SetupBackend: Send + Sync + 'static {
    /// What the window starts with.
    fn options(&self) -> Options;
    /// Whether this build contains the Windows service.
    fn has_service(&self) -> bool;
    /// Judges the options without changing anything.
    fn plan(&self, options: &Options) -> Result<Plan, SetupError>;
    fn install(&self, options: &Options, on_step: &mut dyn FnMut(Step)) -> Result<(), SetupError>;
    fn uninstall(&self, purge: bool) -> Result<Removed, SetupError>;
}

/// The real one. Installing and uninstalling show the administrator prompt.
pub struct ThisPc {
    line: CommandLine,
    service_program: &'static [u8],
}

impl ThisPc {
    pub fn new(line: &CommandLine, service_program: &'static [u8]) -> Self {
        Self { line: line.clone(), service_program }
    }

    fn system() -> Result<System<'static>, SetupError> {
        System::of_this_pc().map_err(|e| SetupError::Failed {
            step: Step::Check,
            message: e.to_string(),
            left_behind: Vec::new(),
        })
    }
}

impl SetupBackend for ThisPc {
    fn options(&self) -> Options {
        Self::system().map(|s| Options::from_command_line(&s, &self.line)).unwrap_or_default()
    }

    fn has_service(&self) -> bool {
        !self.service_program.is_empty()
    }

    fn plan(&self, options: &Options) -> Result<Plan, SetupError> {
        minimalad_installer::plan(&Self::system()?, options, self.service_program)
    }

    fn install(&self, options: &Options, on_step: &mut dyn FnMut(Step)) -> Result<(), SetupError> {
        minimalad_installer::run_elevated_setup(options, on_step)
    }

    fn uninstall(&self, purge: bool) -> Result<Removed, SetupError> {
        let line = CommandLine {
            mode: Mode::Uninstall,
            purge_data: purge,
            install_dir: self.line.install_dir.clone(),
            ..CommandLine::default()
        };
        minimalad_installer::run_elevated_uninstall(&line)
    }
}

/// A checked download, kept locked until it is dropped.
pub trait Package: Send + 'static {
    fn signature(&self) -> &Signature;
    /// Starts the installer, or replaces the program file.
    fn apply(&self) -> Result<(), UpdateError>;
}

pub trait UpdateBackend: Send + Sync + 'static {
    fn known(&self) -> Option<AppRelease>;
    fn find(&self) -> Result<Option<AppRelease>, UpdateError>;
    /// Removes what an earlier update left. With `automatic` it also looks for a version not seen before.
    fn check_quietly(&self, automatic: bool) -> Option<Version>;
    fn download(
        &self,
        release: &AppRelease,
        progress: &mut dyn FnMut(u8),
        cancel: &AtomicBool,
    ) -> Result<Box<dyn Package>, UpdateError>;
    /// True when the installer does the update, with administrator rights. Otherwise only the file is replaced.
    fn is_installed(&self) -> bool;
}

/// What an update replaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateTarget {
    /// The installation in this folder, through the elevated installer.
    Installed(PathBuf),
    /// Only this program file: a portable copy, or one that runs without being installed.
    File(PathBuf),
}

impl UpdateTarget {
    /// Reads the registry, so call it once at the start.
    pub fn of(system: &System) -> Self {
        match system.installed() {
            Some(i) if i.holds(&system.program) && !minimalad_core::paths::is_redirected() => Self::Installed(i.folder),
            _ => Self::File(system.program.clone()),
        }
    }
}

pub struct RealUpdates {
    updater: Arc<Updater>,
    target: UpdateTarget,
}

impl RealUpdates {
    pub fn new(updater: Arc<Updater>, target: UpdateTarget) -> Self {
        Self { updater, target }
    }
}

struct RealPackage {
    update: VerifiedUpdate,
    target: UpdateTarget,
}

impl Package for RealPackage {
    fn signature(&self) -> &Signature {
        &self.update.signature
    }

    fn apply(&self) -> Result<(), UpdateError> {
        match &self.target {
            UpdateTarget::Installed(folder) => {
                minimalad_update::start_installer(&self.update, Some(Path::new(folder))).map(drop)
            }
            UpdateTarget::File(program) => minimalad_update::replace_portable(&self.update, program),
        }
    }
}

impl UpdateBackend for RealUpdates {
    fn known(&self) -> Option<AppRelease> {
        self.updater.known()
    }

    fn find(&self) -> Result<Option<AppRelease>, UpdateError> {
        self.updater.find()
    }

    fn check_quietly(&self, automatic: bool) -> Option<Version> {
        if let UpdateTarget::File(program) = &self.target {
            minimalad_update::remove_portable_backup(program);
        }
        self.updater.check_quietly(automatic)
    }

    fn download(
        &self,
        release: &AppRelease,
        progress: &mut dyn FnMut(u8),
        cancel: &AtomicBool,
    ) -> Result<Box<dyn Package>, UpdateError> {
        let update = self.updater.download(release, progress, cancel)?;
        Ok(Box::new(RealPackage { update, target: self.target.clone() }))
    }

    fn is_installed(&self) -> bool {
        matches!(self.target, UpdateTarget::Installed(_))
    }
}
