//! Turns a startup item on or off the way Task Manager and Task Scheduler do. The item itself is never removed.

use minimalad_core::time::Ticks;
use minimalad_win32::process::{LaunchError, quote_argument, run_elevated};
use minimalad_win32::registry::{Hive, Key, Value, View};
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, ERROR_INVALID_PARAMETER, ERROR_PATH_NOT_FOUND,
    ERROR_WRITE_FAULT,
};
use windows::Win32::System::Registry::REG_BINARY;
use windows::core::Result;

use crate::inventory::parse_approval;
use crate::model::StartupState;
use crate::tasks;

pub(crate) const APPROVED_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupSwitchKind {
    UserRun,
    UserRun32,
    UserFolder,
    MachineRun,
    MachineRun32,
    MachineFolder,
    Task,
}

impl StartupSwitchKind {
    const ALL: [(Self, &'static str); 7] = [
        (Self::UserRun, "UserRun"),
        (Self::UserRun32, "UserRun32"),
        (Self::UserFolder, "UserFolder"),
        (Self::MachineRun, "MachineRun"),
        (Self::MachineRun32, "MachineRun32"),
        (Self::MachineFolder, "MachineFolder"),
        (Self::Task, "Task"),
    ];
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupSwitch {
    pub kind: StartupSwitchKind,
    /// Registry value name, file name in the startup folder, or full task path.
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupSwitchResult {
    Done,
    /// The user did not give administrator approval.
    Cancelled,
    NotFound,
    Failed,
}

impl StartupSwitch {
    pub const ARGUMENT: &'static str = "--startup-switch";

    pub fn new(kind: StartupSwitchKind, name: impl Into<String>) -> Self {
        Self { kind, name: name.into() }
    }

    /// Settings of the current user. These must not be changed from an elevated process, which may run as someone else.
    pub fn is_per_user(&self) -> bool {
        use StartupSwitchKind::{UserFolder, UserRun, UserRun32};
        matches!(self.kind, UserRun | UserRun32 | UserFolder)
    }

    /// Changes the setting and checks that Windows kept it.
    fn set(&self, enabled: bool) -> Result<()> {
        use StartupSwitchKind::{MachineRun, MachineRun32, Task, UserRun, UserRun32};
        let list = match self.kind {
            Task => return tasks::set_enabled(&self.name, enabled),
            UserRun | MachineRun => "Run",
            UserRun32 | MachineRun32 => "Run32",
            _ => "StartupFolder",
        };
        let hive = if self.is_per_user() { Hive::CurrentUser } else { Hive::LocalMachine };
        let key = Key::create(hive, &format!("{APPROVED_PATH}{list}"), View::Default)?;
        write_approval(&key, &self.name, enabled)
    }

    /// Arguments for the elevated helper. The name is encoded, because anyone can choose it and it must not be mistaken
    /// for another option.
    pub fn to_arguments(&self, enabled: bool) -> [String; 4] {
        let kind = StartupSwitchKind::ALL.iter().find(|(kind, _)| *kind == self.kind).map_or("", |(_, name)| name);
        let state = if enabled { "on" } else { "off" };
        [Self::ARGUMENT.into(), kind.into(), base64_encode(self.name.as_bytes()), state.into()]
    }

    pub fn from_arguments<S: AsRef<str>>(args: &[S]) -> Option<(Self, bool)> {
        let [argument, kind, name, state] = args else { return None };
        if argument.as_ref() != Self::ARGUMENT {
            return None;
        }
        let enabled = match state.as_ref() {
            "on" => true,
            "off" => false,
            _ => return None,
        };
        let (kind, _) = StartupSwitchKind::ALL.into_iter().find(|(_, name)| *name == kind.as_ref())?;
        let name = String::from_utf8(base64_decode(name.as_ref())?).ok()?;
        (!name.is_empty()).then_some((Self { kind, name }, enabled))
    }
}

pub(crate) fn write_approval(key: &Key, name: &str, enabled: bool) -> Result<()> {
    let data = create_approval(key.value(name).as_ref(), enabled, Ticks::now());
    key.set(name, &Value { kind: REG_BINARY, data: data.to_vec() })?;
    let wanted = if enabled { StartupState::Enabled } else { StartupState::Disabled };
    // A missing value would also mean enabled, but it was just written.
    match key.value(name) {
        Some(value) if parse_approval(Some(&value)) == wanted => Ok(()),
        _ => Err(ERROR_WRITE_FAULT.into()),
    }
}

/// The first byte is 2 (on) or 3 (off), sometimes with other bits, which are kept. Off is followed by the time.
pub(crate) fn create_approval(previous: Option<&Value>, enabled: bool, now: Ticks) -> [u8; 12] {
    let previous = previous.filter(|v| v.kind == REG_BINARY).and_then(|v| v.data.first()).copied().unwrap_or(2);
    let mut data = [0; 12];
    data[0] = if enabled { previous & !1 } else { previous | 1 };
    if !enabled {
        data[4..].copy_from_slice(&(now.0 - Ticks::from_filetime(0).0).to_le_bytes());
    }
    data
}

/// Turns an item on or off, asking for administrator approval only when Windows requires it. Blocks until done.
pub fn set_enabled(switch: &StartupSwitch, enabled: bool) -> StartupSwitchResult {
    let mut code = apply(switch, enabled);
    if code == ERROR_ACCESS_DENIED.0 && !switch.is_per_user() {
        code = apply_elevated(switch, enabled);
    }
    match code {
        0 => StartupSwitchResult::Done,
        c if c == ERROR_FILE_NOT_FOUND.0 => StartupSwitchResult::NotFound,
        c if c == ERROR_CANCELLED.0 => StartupSwitchResult::Cancelled,
        _ => StartupSwitchResult::Failed,
    }
}

/// Runs in the elevated copy of the program. Returns its exit code.
pub fn run_helper<S: AsRef<str>>(args: &[S]) -> i32 {
    match StartupSwitch::from_arguments(args) {
        Some((switch, enabled)) if !switch.is_per_user() => apply(&switch, enabled) as i32,
        _ => ERROR_INVALID_PARAMETER.0 as i32,
    }
}

fn apply(switch: &StartupSwitch, enabled: bool) -> u32 {
    match switch.set(enabled) {
        Ok(()) => 0,
        Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => ERROR_ACCESS_DENIED.0,
        Err(e) if [ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND].iter().any(|c| c.to_hresult() == e.code()) => {
            ERROR_FILE_NOT_FOUND.0
        }
        Err(_) => 1,
    }
}

fn apply_elevated(switch: &StartupSwitch, enabled: bool) -> u32 {
    let Ok(program) = std::env::current_exe() else { return 1 };
    let arguments = switch.to_arguments(enabled).map(|a| quote_argument(&a)).join(" ");
    match run_elevated(&program, &arguments, true) {
        Ok(helper) => helper.wait(u32::MAX).unwrap_or(1),
        Err(LaunchError::Declined) => ERROR_CANCELLED.0,
        Err(LaunchError::Failed(_)) => 1,
    }
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(data: &[u8]) -> String {
    let mut text = String::with_capacity(data.len().div_ceil(3) * 4);
    for part in data.chunks(3) {
        let bits = part.iter().fold(0u32, |bits, b| bits << 8 | u32::from(*b)) << (8 * (3 - part.len()));
        for i in 0..4 {
            let digit = BASE64[(bits >> (18 - 6 * i) & 63) as usize];
            text.push(if i <= part.len() { char::from(digit) } else { '=' });
        }
    }
    text
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(4) {
        return None;
    }
    let digits = text.trim_end_matches('=');
    if text.len() - digits.len() > 2 {
        return None;
    }
    let mut data = Vec::with_capacity(text.len() / 4 * 3);
    for part in digits.as_bytes().chunks(4) {
        let mut bits = 0;
        for digit in part {
            bits = bits << 6 | BASE64.iter().position(|d| d == digit)? as u32;
        }
        bits <<= 6 * (4 - part.len());
        data.extend_from_slice(&bits.to_be_bytes()[1..part.len()]);
    }
    Some(data)
}
