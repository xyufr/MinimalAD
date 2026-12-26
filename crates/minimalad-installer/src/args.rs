//! The command line of MinimalAD.exe.

use std::path::PathBuf;

/// What the program was started for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Show the user interface.
    #[default]
    Run,
    /// `--startup-switch`: the elevated helper of the startup manager. Its arguments are parsed by that crate.
    StartupSwitch,
    /// `--system-cleanup`: the elevated helper of the clean-up.
    SystemCleanup,
    CheckService,
    Uninstall,
    /// `--install`, or `--install-service-only` as the C# version calls it.
    Install,
    /// Started by the previous version, which exits once the administrator prompt is accepted.
    Update,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandLine {
    pub mode: Mode,
    pub portable: bool,
    pub minimized: bool,
    pub silent: bool,
    pub no_auto_install: bool,
    pub purge_data: bool,
    pub test_instance: bool,
    pub show_performance: bool,
    /// `--no-service` and `--no-startup` carry the choices of the setup window to the elevated process.
    pub no_service: bool,
    pub no_startup: bool,
    /// This is the process that was started with administrator rights. It must not ask for them again.
    pub helper: bool,
    pub install_dir: Option<PathBuf>,
    pub status_file: Option<PathBuf>,
    pub wait_pid: Option<u32>,
    pub expect_sha256: Option<String>,
    pub progress_pipe: Option<String>,
}

impl CommandLine {
    /// `args` without the program name. Unknown arguments are ignored, as in the C# version.
    pub fn parse(args: &[String]) -> Self {
        let mut line = Self::default();
        // Matched exactly and only in the first place, because these come with free text.
        match args.first().map(String::as_str) {
            Some("--startup-switch") => return Self { mode: Mode::StartupSwitch, ..line },
            Some("--system-cleanup") => return Self { mode: Mode::SystemCleanup, ..line },
            _ => {}
        }
        let (mut check, mut uninstall, mut install, mut update) = (false, false, false, false);
        let mut rest = args.iter();
        while let Some(argument) = rest.next() {
            match argument.to_ascii_lowercase().as_str() {
                "--portable" => line.portable = true,
                "--minimized" => line.minimized = true,
                "--silent" => line.silent = true,
                "--no-auto-install" => line.no_auto_install = true,
                "--purge-data" => line.purge_data = true,
                "--test-instance" => line.test_instance = true,
                "--show-performance" => line.show_performance = true,
                "--no-service" => line.no_service = true,
                "--no-startup" => line.no_startup = true,
                "--check-service" => check = true,
                "--uninstall" => uninstall = true,
                "--helper" => line.helper = true,
                "--install" => install = true,
                "--install-service-only" => (install, line.helper) = (true, true),
                "--update" => update = true,
                "--install-dir" => line.install_dir = rest.next().filter(|v| !v.is_empty()).map(PathBuf::from),
                "--status-file" => line.status_file = rest.next().filter(|v| !v.is_empty()).map(PathBuf::from),
                "--wait-pid" => line.wait_pid = rest.next().and_then(|v| v.parse().ok()),
                "--expect-sha256" => line.expect_sha256 = rest.next().cloned(),
                "--progress-pipe" => line.progress_pipe = rest.next().filter(|v| is_pipe_id(v)).cloned(),
                _ => {}
            }
        }
        // The order of the C# version, for command lines with more than one.
        line.mode = match (check, uninstall, install, update) {
            (true, ..) => Mode::CheckService,
            (_, true, ..) => Mode::Uninstall,
            (_, _, true, _) => Mode::Install,
            (.., true) => Mode::Update,
            _ => Mode::Run,
        };
        line
    }

    pub fn from_environment() -> Self {
        let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
        Self::parse(&args)
    }
}

/// Only a number, so that the elevated process cannot be pointed at any other pipe.
pub(crate) fn is_pipe_id(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &[&str]) -> CommandLine {
        CommandLine::parse(&text.iter().map(|t| (*t).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn reads_every_option() {
        assert_eq!(parse(&[]), CommandLine::default());
        let line = parse(&["--Minimized", "--PORTABLE", "--test-instance", "--show-performance", "--no-auto-install"]);
        assert!(line.minimized && line.portable && line.test_instance && line.show_performance && line.no_auto_install);
        assert_eq!(line.mode, Mode::Run);
        assert_eq!(
            parse(&["--uninstall", "--install-dir", r"C:\A b", "--purge-data", "--silent"]),
            CommandLine {
                mode: Mode::Uninstall,
                install_dir: Some(r"C:\A b".into()),
                purge_data: true,
                silent: true,
                ..Default::default()
            }
        );
        let line = parse(&["--check-service", "--status-file", "x.txt"]);
        assert_eq!((line.mode, line.status_file), (Mode::CheckService, Some("x.txt".into())));
        assert_eq!(parse(&["--install"]).mode, Mode::Install);
        assert_eq!(parse(&["--install-service-only"]).mode, Mode::Install);
        let line = parse(&["--install", "--no-service", "--no-startup"]);
        assert!(line.no_service && line.no_startup);
    }

    #[test]
    fn reads_the_update_hand_over_of_both_editions() {
        let line = parse(&["--update", "--wait-pid", "123"]);
        assert_eq!((line.mode, line.wait_pid, line.expect_sha256), (Mode::Update, Some(123), None));
        let own = minimalad_update::installer_arguments("ab", None);
        let line = parse(&own.split(' ').collect::<Vec<_>>());
        assert_eq!(line.wait_pid, Some(std::process::id()));
        assert_eq!(line.expect_sha256.as_deref(), Some("ab"));
    }

    #[test]
    fn helpers_count_only_as_first_argument() {
        assert_eq!(parse(&["--startup-switch", "Task", "LS11bmluc3RhbGw=", "off"]).mode, Mode::StartupSwitch);
        assert_eq!(parse(&["--system-cleanup", "scan", "x", "--uninstall"]).mode, Mode::SystemCleanup);
        assert_eq!(parse(&["--minimized", "--startup-switch"]).mode, Mode::Run);
        assert_eq!(parse(&["--STARTUP-SWITCH"]).mode, Mode::Run);
    }

    #[test]
    fn a_value_is_never_taken_for_an_option() {
        assert_eq!(parse(&["--install-dir", "--uninstall"]).mode, Mode::Run);
        assert_eq!(parse(&["--install-dir"]).install_dir, None);
        assert_eq!(parse(&["--wait-pid", "x"]).wait_pid, None);
        assert_eq!(parse(&["--progress-pipe", r"..\other"]).progress_pipe, None);
        assert!(parse(&["--progress-pipe", &"a1".repeat(16)]).progress_pipe.is_some());
        assert_eq!(parse(&["--install", "--uninstall"]).mode, Mode::Uninstall);
    }
}
