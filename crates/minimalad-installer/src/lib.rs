//! Single-file install, uninstall, rollback and settings migration.
//!
//! No user interface here. The usual entry points are [`CommandLine::parse`], [`decide`] and, in the process that has
//! administrator rights, [`execute`]. The UI starts that process with [`run_elevated_setup`].

mod args;
mod elevate;
mod install;
mod migrate;
mod portable;
mod security;
mod service;
mod system;
mod target;
mod uninstall;

pub use args::{CommandLine, Mode};
pub use elevate::{
    Action, Facts, Outcome, Removed, check_service, decide, execute, run_elevated_setup, run_elevated_uninstall,
    start_unelevated,
};
pub use install::{Options, Plan, Report, install, plan};
pub use migrate::{ConfigState, MigrationReport, migrate};
pub use portable::{MARKER_FILE, activate_portable, is_portable};
pub use security::{FolderSecurity, WindowsSecurity};
pub use service::{FailureActions, ServiceConfig, ServiceControl, ServiceState, WindowsServices};
pub use system::{Edition, Installed, Processes, RegistryRoot, System, WindowsProcesses};
pub use target::{PathProblem, SystemFolders, check_target};
pub use uninstall::{UninstallReport, schedule_self_delete, uninstall};

use serde::{Deserialize, Serialize};

pub const PROGRAM_NAME: &str = "MinimalAD.exe";
pub const SERVICE_FOLDER: &str = "service";
pub const SERVICE_PROGRAM_NAME: &str = "MinimalAD.Service.exe";

/// What is being done, for the progress display. Installing uses all of them in this order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    Check,
    StopService,
    CopyFiles,
    MigrateSettings,
    Signatures,
    RegisterService,
    StartService,
    Register,
    CleanUp,
}

impl Step {
    pub const ALL: [Step; 9] = [
        Step::Check,
        Step::StopService,
        Step::CopyFiles,
        Step::MigrateSettings,
        Step::Signatures,
        Step::RegisterService,
        Step::StartService,
        Step::Register,
        Step::CleanUp,
    ];

    /// How much is done when this step starts.
    pub fn percent(self) -> u8 {
        (self as usize * 100 / Self::ALL.len()) as u8
    }
}

/// Why setup failed. After [`SetupError::Failed`] everything was put back, except what `left_behind` lists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SetupError {
    /// Administrator rights are missing.
    NotElevated,
    /// The administrator prompt was declined.
    Declined,
    Cancelled,
    InvalidFolder(PathProblem),
    /// A newer version is installed already.
    NewerInstalled(String),
    Failed {
        step: Step,
        message: String,
        left_behind: Vec<String>,
    },
}

impl SetupError {
    /// Exit code of the elevated process. Windows error numbers, as far as there is one that fits.
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Failed { .. } => 1,
            Self::NotElevated => 5,
            Self::InvalidFolder(_) => 87,
            Self::Cancelled => 1602,
            Self::NewerInstalled(_) => 1638,
            Self::Declined => 1223,
        }
    }
}

impl std::fmt::Display for SetupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotElevated => f.write_str("Administrator rights are required."),
            Self::Declined => f.write_str("The administrator prompt was declined."),
            Self::Cancelled => f.write_str("Setup was cancelled. Nothing was changed."),
            Self::InvalidFolder(problem) => write!(f, "{problem}"),
            Self::NewerInstalled(version) => write!(f, "MinimalAD {version} is installed, which is newer."),
            Self::Failed { message, left_behind, .. } => {
                f.write_str(message)?;
                if !left_behind.is_empty() {
                    write!(f, "\nNot everything could be put back: {}", left_behind.join("; "))?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for SetupError {}

#[cfg(test)]
pub(crate) mod test_support;
