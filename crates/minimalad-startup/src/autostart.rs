//! Whether MinimalAD itself starts with Windows. Two entries can do that: the installation writes one for all users,
//! and the switch in the program writes one for the signed-in user. Names and commands are those of the C# version.

use std::path::Path;

use minimalad_win32::registry::{Hive, Key, View};
use windows::core::Result;

use crate::inventory::parse_approval;
use crate::model::StartupState;
use crate::switch::{
    APPROVED_PATH, StartupSwitch, StartupSwitchKind, StartupSwitchResult, set_enabled, write_approval,
};

const RUN: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
const USER_VALUE: &str = "MinimalADMonitor";
const MACHINE_VALUE: &str = "MinimalADTray";

/// One Run entry and the switch of Task Manager that belongs to it.
struct Entry {
    hive: Hive,
    run: String,
    approved: String,
    name: &'static str,
}

impl Entry {
    fn is_on(&self) -> bool {
        let command = Key::open(self.hive, &self.run).and_then(|key| key.text(self.name));
        let approval = Key::open(self.hive, &self.approved).and_then(|key| key.value(self.name));
        command.is_some_and(|c| !c.trim().is_empty()) && parse_approval(approval.as_ref()) != StartupState::Disabled
    }
}

pub struct Autostart {
    user: Entry,
    machine: Entry,
}

impl Default for Autostart {
    fn default() -> Self {
        let entry = |hive, name| Entry { hive, run: RUN.into(), approved: format!("{APPROVED_PATH}Run"), name };
        Self { user: entry(Hive::CurrentUser, USER_VALUE), machine: entry(Hive::LocalMachine, MACHINE_VALUE) }
    }
}

impl Autostart {
    pub fn is_enabled(&self) -> bool {
        self.user.is_on() || self.machine.is_on()
    }

    /// Needs no administrator. One entry is enough: with two, the program would be started twice.
    pub fn enable(&self, program: &Path) -> Result<()> {
        if self.machine.is_on() {
            return self.remove_user_entry();
        }
        let command = format!("\"{}\" --minimized --no-auto-install", program.display());
        Key::create(self.user.hive, &self.user.run, View::Default)?.set_text(self.user.name, &command)?;
        if self.user.is_on() {
            return Ok(());
        }
        // It was turned off in Task Manager.
        write_approval(&Key::create(self.user.hive, &self.user.approved, View::Default)?, self.user.name, true)
    }

    /// Returns whether MinimalAD still starts for all users, which [`disable_for_all_users`] changes.
    pub fn disable(&self) -> Result<bool> {
        self.remove_user_entry()?;
        Ok(self.machine.is_on())
    }

    /// Removes the entry of the user when the one for all users does the same.
    pub fn remove_duplicate(&self) -> Result<()> {
        if self.machine.is_on() { self.remove_user_entry() } else { Ok(()) }
    }

    fn remove_user_entry(&self) -> Result<()> {
        if Key::open(self.user.hive, &self.user.run).is_none_or(|key| key.value(self.user.name).is_none()) {
            return Ok(());
        }
        Key::create(self.user.hive, &self.user.run, View::Default)?.delete_value(self.user.name)
    }
}

/// Turns the entry of the installation off as Task Manager does. Asks for administrator approval and blocks until then.
pub fn disable_for_all_users() -> StartupSwitchResult {
    set_enabled(&StartupSwitch::new(StartupSwitchKind::MachineRun, MACHINE_VALUE), false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use minimalad_win32::registry::delete_tree;

    /// Both entries in keys of the test below HKEY_CURRENT_USER.
    struct Lab(String, Autostart);

    impl Lab {
        fn new(name: &str) -> Self {
            let root = format!(r"Software\MinimalAD-Test-Autostart-{}-{name}", std::process::id());
            let entry = |place: &str, name| Entry {
                hive: Hive::CurrentUser,
                run: format!(r"{root}\{place}\Run"),
                approved: format!(r"{root}\{place}\Approved"),
                name,
            };
            let autostart = Autostart { user: entry("User", USER_VALUE), machine: entry("Machine", MACHINE_VALUE) };
            Self(root, autostart)
        }

        fn install(&self) {
            let key = Key::create(Hive::CurrentUser, &self.1.machine.run, View::Default).unwrap();
            key.set_text(MACHINE_VALUE, "\"C:\\MinimalAD.exe\" --minimized").unwrap();
        }

        fn approve(&self, entry: &Entry, on: bool) {
            let key = Key::create(Hive::CurrentUser, &entry.approved, View::Default).unwrap();
            write_approval(&key, entry.name, on).unwrap();
        }

        fn command(&self) -> Option<String> {
            Key::open(Hive::CurrentUser, &self.1.user.run)?.text(USER_VALUE)
        }
    }

    impl Drop for Lab {
        fn drop(&mut self) {
            let _ = delete_tree(Hive::CurrentUser, &self.0);
        }
    }

    const PROGRAM: &str = r"C:\Program Files\MinimalAD\MinimalAD.exe";

    #[test]
    fn writes_the_command_of_the_csharp_version() {
        let lab = Lab::new("command");
        assert!(!lab.1.disable().unwrap() && !lab.1.is_enabled());
        lab.1.enable(Path::new(PROGRAM)).unwrap();
        assert!(lab.1.is_enabled());
        let expected = r#""C:\Program Files\MinimalAD\MinimalAD.exe" --minimized --no-auto-install"#;
        assert_eq!(lab.command().as_deref(), Some(expected));
        lab.1.remove_duplicate().unwrap();
        assert!(lab.1.is_enabled(), "the only entry stays");
        assert!(!lab.1.disable().unwrap() && !lab.1.is_enabled());
    }

    #[test]
    fn an_installed_program_has_one_entry() {
        let lab = Lab::new("installed");
        lab.1.enable(Path::new(PROGRAM)).unwrap();
        lab.install();
        lab.1.remove_duplicate().unwrap();
        assert!(lab.1.is_enabled() && lab.command().is_none());
        lab.1.enable(Path::new(PROGRAM)).unwrap();
        assert!(lab.command().is_none(), "it starts already");
        assert!(lab.1.disable().unwrap(), "the entry for all users is left");
    }

    #[test]
    fn follows_the_switches_of_task_manager() {
        let lab = Lab::new("approval");
        lab.install();
        lab.approve(&lab.1.machine, false);
        assert!(!lab.1.is_enabled());
        lab.1.enable(Path::new(PROGRAM)).unwrap();
        assert!(lab.1.is_enabled() && lab.command().is_some(), "without an administrator");
        lab.approve(&lab.1.user, false);
        assert!(!lab.1.is_enabled());
        lab.1.enable(Path::new(PROGRAM)).unwrap();
        assert!(lab.1.is_enabled());
        assert!(!lab.1.disable().unwrap());
    }
}
