use crate::switch::StartupSwitch;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupSource {
    RunCurrentUser,
    RunAllUsers,
    RunOnceCurrentUser,
    RunOnceAllUsers,
    FolderCurrentUser,
    FolderAllUsers,
    TaskAtLogon,
    TaskAtBoot,
}

impl StartupSource {
    pub fn text_key(self) -> &'static str {
        match self {
            StartupSource::RunCurrentUser => "StartupSource_RunCurrentUser",
            StartupSource::RunAllUsers => "StartupSource_RunAllUsers",
            StartupSource::RunOnceCurrentUser => "StartupSource_RunOnceCurrentUser",
            StartupSource::RunOnceAllUsers => "StartupSource_RunOnceAllUsers",
            StartupSource::FolderCurrentUser => "StartupSource_FolderCurrentUser",
            StartupSource::FolderAllUsers => "StartupSource_FolderAllUsers",
            StartupSource::TaskAtLogon => "StartupSource_TaskAtLogon",
            StartupSource::TaskAtBoot => "StartupSource_TaskAtBoot",
        }
    }

    pub fn is_task(self) -> bool {
        matches!(self, StartupSource::TaskAtLogon | StartupSource::TaskAtBoot)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupState {
    /// The setting that turns the item on or off could not be read.
    Unknown,
    Enabled,
    Disabled,
}

impl StartupState {
    pub fn text_key(self) -> &'static str {
        match self {
            StartupState::Unknown => "StartupState_Unknown",
            StartupState::Enabled => "StartupState_Enabled",
            StartupState::Disabled => "StartupState_Disabled",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignatureState {
    /// There is no file to check, or it could not be read.
    NotChecked,
    Valid,
    NotSigned,
    /// There is a signature, but Windows does not accept it.
    Invalid,
}

/// Facts worth a look. None of them means that an item is malicious.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StartupNotes(u8);

impl StartupNotes {
    pub const NONE: Self = Self(0);
    pub const FILE_MISSING: Self = Self(1);
    /// The command does not lead to a file that can be named.
    pub const FILE_UNKNOWN: Self = Self(2);
    pub const NOT_SIGNED: Self = Self(4);
    pub const INVALID_SIGNATURE: Self = Self(8);
    /// The file exists, but its signature could not be checked.
    pub const SIGNATURE_UNCHECKED: Self = Self(16);
    pub const TEMP_FOLDER: Self = Self(32);
    /// The file is on another computer and was not opened.
    pub const NETWORK_FILE: Self = Self(64);
    /// A Windows program such as PowerShell runs whatever the command line says.
    pub const RUNS_COMMAND: Self = Self(128);

    const KEYS: [(Self, &'static str); 8] = [
        (Self::FILE_MISSING, "StartupNote_FileMissing"),
        (Self::FILE_UNKNOWN, "StartupNote_FileUnknown"),
        (Self::NOT_SIGNED, "StartupNote_NotSigned"),
        (Self::INVALID_SIGNATURE, "StartupNote_InvalidSignature"),
        (Self::SIGNATURE_UNCHECKED, "StartupNote_SignatureUnchecked"),
        (Self::TEMP_FOLDER, "StartupNote_TempFolder"),
        (Self::NETWORK_FILE, "StartupNote_NetworkFile"),
        (Self::RUNS_COMMAND, "StartupNote_RunsCommand"),
    ];

    /// Whether all of the given notes are set.
    pub fn has(self, notes: Self) -> bool {
        self.0 & notes.0 == notes.0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The translation keys of the notes that are set.
    pub fn text_keys(self) -> impl Iterator<Item = &'static str> {
        Self::KEYS.into_iter().filter(move |(note, _)| self.has(*note)).map(|(_, key)| key)
    }
}

impl std::ops::BitOr for StartupNotes {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupItem {
    pub name: String,
    pub source: StartupSource,
    /// Registry key, folder or task path the item comes from.
    pub location: String,
    pub command: String,
    /// The program, or the script or library that a Windows host program loads.
    pub file_path: Option<String>,
    pub state: StartupState,
    pub signature: SignatureState,
    /// The signer when `signature` is valid; otherwise the unverified name in the file.
    pub publisher: Option<String>,
    pub notes: StartupNotes,
    /// How to turn the item on or off; `None` when Windows has no switch that would do it.
    pub switch: Option<StartupSwitch>,
}

impl StartupItem {
    /// Windows' own tasks are left alone, because turning them off can break Windows.
    pub fn can_switch(&self) -> bool {
        self.switch.is_some() && self.state != StartupState::Unknown && !self.is_windows_task()
    }

    /// A task in Windows' own task folder that runs a file signed by Windows and has nothing to point out. There are
    /// dozens of them, so the list can leave them out.
    pub fn is_windows_task(&self) -> bool {
        const FOLDER: &str = r"\Microsoft\Windows\";
        self.source.is_task()
            && self.location.get(..FOLDER.len()).is_some_and(|f| f.eq_ignore_ascii_case(FOLDER))
            && self.signature == SignatureState::Valid
            && self.publisher.as_deref().is_some_and(|p| p.starts_with("Microsoft Windows"))
            && self.notes.is_empty()
    }

    /// Whether there is a local file to show or scan.
    pub fn has_file(&self) -> bool {
        let without = [StartupNotes::FILE_MISSING, StartupNotes::FILE_UNKNOWN, StartupNotes::NETWORK_FILE];
        self.file_path.is_some() && !without.into_iter().any(|n| self.notes.has(n))
    }
}

/// A place that could not be read, so its items are missing from the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupReadError {
    pub location: String,
    pub access_denied: bool,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StartupReport {
    pub items: Vec<StartupItem>,
    pub errors: Vec<StartupReadError>,
    /// Without administrator rights, Task Scheduler leaves out tasks the user may not see and does not say so.
    pub tasks_may_be_hidden: bool,
}

/// The rows to show, as places in [`StartupReport::items`], and the numbers of the summary.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StartupView {
    /// Items that are off come last.
    pub rows: Vec<usize>,
    pub enabled: usize,
    pub with_notes: usize,
    pub hidden_disabled: usize,
    pub hidden_windows: usize,
}

impl StartupReport {
    pub fn view(&self, hide_windows_tasks: bool, enabled_only: bool) -> StartupView {
        let mut view = StartupView::default();
        let mut disabled = Vec::new();
        for (i, item) in self.items.iter().enumerate() {
            let is_disabled = item.state == StartupState::Disabled;
            if hide_windows_tasks && item.is_windows_task() {
                view.hidden_windows += 1;
                continue;
            }
            // An unknown state is shown, because the item may well be on.
            if enabled_only && is_disabled {
                view.hidden_disabled += 1;
                continue;
            }
            view.enabled += usize::from(item.state == StartupState::Enabled);
            view.with_notes += usize::from(!item.notes.is_empty());
            if is_disabled { disabled.push(i) } else { view.rows.push(i) }
        }
        view.rows.append(&mut disabled);
        view
    }

    /// Notes a switch that was changed, so that the slow signature checks need not run again.
    pub fn set_state(&mut self, switch: &StartupSwitch, enabled: bool) {
        for item in self.items.iter_mut().filter(|i| i.switch.as_ref() == Some(switch)) {
            item.state = if enabled { StartupState::Enabled } else { StartupState::Disabled };
        }
    }
}
