//! Lists programs that Windows starts at logon or boot. Only reads; nothing is changed, and files on other computers
//! are not opened.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use minimalad_core::time::Ticks;
use minimalad_win32::process::is_elevated;
use minimalad_win32::registry::{Hive, Key, Value, View};
use minimalad_win32::shell::{COINIT_APARTMENTTHREADED, ComApartment, known_folder};
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_INVALID_DRIVE, ERROR_PATH_NOT_FOUND,
};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Registry::{KEY_READ, REG_BINARY};
use windows::Win32::UI::Shell::{
    FOLDERID_CommonStartup, FOLDERID_Startup, FOLDERID_Windows, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath,
};
use windows::core::{Error, GUID};

use crate::command::{StartupCommand, StartupTarget, is_network_path};
use crate::files::*;
use crate::model::*;
use crate::shortcut::{self, Installer};
use crate::switch::{APPROVED_PATH, StartupSwitch, StartupSwitchKind};
use crate::xml::{TaskAction, parse_task};
use crate::{signature, tasks};

/// Lists all startup items. Blocks for a few seconds, because it checks the signature of every file.
pub fn read() -> StartupReport {
    // On other threads, Windows Installer does not resolve its shortcuts.
    let thread = std::thread::Builder::new().name("startup-inventory".into()).spawn(|| {
        let _com = ComApartment::new(COINIT_APARTMENTTHREADED);
        read_here()
    });
    let failed = |message: String| StartupReport {
        errors: vec![StartupReadError { location: "MinimalAD".into(), access_denied: false, message }],
        ..Default::default()
    };
    match thread.map(|t| t.join()) {
        Ok(Ok(report)) => report,
        Ok(Err(_)) => failed(String::new()),
        Err(error) => failed(error.to_string()),
    }
}

fn read_here() -> StartupReport {
    let mut inventory = Inventory { items: Vec::new(), errors: Vec::new(), installer: None };
    inventory.read_run_keys();
    inventory.read_folder(&FOLDERID_Startup, StartupSource::FolderCurrentUser, StartupSwitchKind::UserFolder);
    inventory.read_folder(&FOLDERID_CommonStartup, StartupSource::FolderAllUsers, StartupSwitchKind::MachineFolder);
    inventory.read_tasks();
    inspect_all(&mut inventory.items);
    StartupReport { items: inventory.items, errors: inventory.errors, tasks_may_be_hidden: !is_elevated() }
}

/// Reads the switch that Task Manager and Settings use. An odd first byte means off; a missing value means the item was
/// never switched.
pub fn parse_approval(value: Option<&Value>) -> StartupState {
    match value {
        None => StartupState::Enabled,
        Some(Value { kind: REG_BINARY, data }) => match data.first() {
            Some(first) if first & 1 == 0 => StartupState::Enabled,
            Some(_) => StartupState::Disabled,
            None => StartupState::Unknown,
        },
        Some(_) => StartupState::Unknown,
    }
}

pub fn is_in_temp_folder(path: &str) -> bool {
    let path = path.to_lowercase();
    let is_under = |folder: &std::path::Path| {
        let folder = folder.to_string_lossy().to_lowercase();
        path.strip_prefix(folder.trim_end_matches('\\')).is_some_and(|rest| rest.starts_with('\\'))
    };
    path.contains(r"\appdata\local\temp\")
        || is_under(&std::env::temp_dir())
        || known_folder(&FOLDERID_Windows).is_some_and(|w| is_under(&w.join("Temp")))
}

struct Inventory {
    items: Vec<StartupItem>,
    errors: Vec<StartupReadError>,
    installer: Option<Installer>,
}

/// The switches in one `StartupApproved` key. `None` when they could not be read.
struct Approvals(Option<HashMap<String, Value>>);

impl Approvals {
    fn state(&self, name: &str) -> StartupState {
        self.0.as_ref().map_or(StartupState::Unknown, |values| parse_approval(values.get(&name.to_lowercase())))
    }
}

fn is_missing(error: &Error) -> bool {
    let missing = [ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_INVALID_DRIVE];
    missing.iter().any(|c| c.to_hresult() == error.code())
}

impl Inventory {
    /// Records a failure instead of hiding it, and lets the other places be read.
    fn failed(&mut self, location: &str, access_denied: bool, message: String) {
        if !self.errors.iter().any(|e| e.location == location) {
            self.errors.push(StartupReadError { location: location.into(), access_denied, message });
        }
    }

    fn failed_with(&mut self, location: &str, error: &Error) {
        self.failed(location, error.code() == ERROR_ACCESS_DENIED.to_hresult(), error.message());
    }

    /// `None` when the key does not exist, or after recording that it could not be read.
    fn open_key(&mut self, hive: Hive, path: &str) -> Result<Option<Key>, String> {
        let location = format!(r"{}\{path}", if hive == Hive::CurrentUser { "HKCU" } else { "HKLM" });
        match Key::open_with(hive, path, KEY_READ, View::Default) {
            Ok(key) => Ok(Some(key)),
            Err(error) if is_missing(&error) => Ok(None),
            Err(error) => {
                self.failed_with(&location, &error);
                Err(location)
            }
        }
    }

    fn read_run_keys(&mut self) {
        use StartupSource::*;
        use StartupSwitchKind::*;
        const CURRENT_VERSION_32: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion";
        for (hive, run, once, kind, kind32) in [
            (Hive::CurrentUser, RunCurrentUser, RunOnceCurrentUser, UserRun, UserRun32),
            (Hive::LocalMachine, RunAllUsers, RunOnceAllUsers, MachineRun, MachineRun32),
        ] {
            self.read_run_key(hive, &format!(r"{CURRENT_VERSION}\Run"), run, Some(("Run", kind)));
            self.read_run_key(hive, &format!(r"{CURRENT_VERSION_32}\Run"), run, Some(("Run32", kind32)));
            // Windows has no switch for RunOnce.
            self.read_run_key(hive, &format!(r"{CURRENT_VERSION}\RunOnce"), once, None);
            self.read_run_key(hive, &format!(r"{CURRENT_VERSION_32}\RunOnce"), once, None);
        }
    }

    fn read_run_key(
        &mut self,
        hive: Hive,
        path: &str,
        source: StartupSource,
        approval: Option<(&str, StartupSwitchKind)>,
    ) {
        let Ok(Some(key)) = self.open_key(hive, path) else { return };
        let names = key.value_names();
        if names.is_empty() {
            return;
        }
        let location = format!(r"{}\{path}", if hive == Hive::CurrentUser { "HKCU" } else { "HKLM" });
        let approvals = approval.map(|(list, _)| self.read_approvals(hive, list));
        for name in names {
            let Some(value) = key.value(&name) else { continue };
            let command = value
                .text()
                .or_else(|| value.texts().map(|t| t.join(" ")))
                .or_else(|| value.dword().map(|n| n.to_string()))
                .unwrap_or_default();
            if command.trim().is_empty() {
                continue;
            }
            let target = resolver().resolve(&command);
            let state = approvals.as_ref().map_or(StartupState::Enabled, |a| a.state(&name));
            let switch = approval.filter(|_| !name.is_empty()).map(|(_, kind)| StartupSwitch::new(kind, &name));
            let label = if name.is_empty() { "(Default)" } else { &name };
            self.add(label, source, &location, command, target, state, switch);
        }
    }

    fn read_approvals(&mut self, hive: Hive, list: &str) -> Approvals {
        Approvals(self.open_key(hive, &format!("{APPROVED_PATH}{list}")).ok().map(|key| {
            let names = key.as_ref().map(Key::value_names).unwrap_or_default();
            let values = names.into_iter().filter_map(|n| Some((n.to_lowercase(), key.as_ref()?.value(&n)?)));
            values.collect()
        }))
    }

    fn read_folder(&mut self, id: &GUID, source: StartupSource, kind: StartupSwitchKind) {
        // Without looking whether it exists, which would be an error here.
        let folder = match startup_folder(id) {
            Ok(folder) => folder,
            Err(error) => {
                let name = if source == StartupSource::FolderCurrentUser { "Startup" } else { "CommonStartup" };
                return self.failed_with(name, &error);
            }
        };
        let entries = std::fs::read_dir(&folder).and_then(|entries| entries.collect::<Result<Vec<_>, _>>());
        let entries = match entries {
            Ok(entries) => entries,
            // Without the folder, nothing starts from it.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) => return self.failed_with(&folder, &error.into()),
        };
        let hive = if source == StartupSource::FolderCurrentUser { Hive::CurrentUser } else { Hive::LocalMachine };
        let approvals = self.read_approvals(hive, "StartupFolder");
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_folder = entry.metadata().is_ok_and(|m| {
                use std::os::windows::fs::MetadataExt;
                m.file_attributes() & FILE_ATTRIBUTE_DIRECTORY.0 != 0
            });
            if is_folder || name.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            let file = format!(r"{folder}\{name}");
            let state = approvals.state(&name);
            self.add_folder_file(&file, &name, &folder, source, state, StartupSwitch::new(kind, &name));
        }
    }

    fn add_folder_file(
        &mut self,
        file: &str,
        name: &str,
        folder: &str,
        source: StartupSource,
        state: StartupState,
        switch: StartupSwitch,
    ) {
        let Some((label, _)) = name.rsplit_once('.').filter(|(_, e)| e.eq_ignore_ascii_case("lnk")) else {
            let target = StartupTarget::file(Some(file.into()));
            return self.add(name, source, folder, file.into(), target, state, Some(switch));
        };
        match shortcut::read(file, &mut self.installer) {
            Err(error) => self.failed_with(file, &error),
            Ok((target, _)) if target.is_empty() => {
                self.add(label, source, folder, file.into(), StartupTarget::file(None), state, Some(switch));
            }
            Ok((program, arguments)) => {
                let target = resolver().resolve_parts(&program, &arguments);
                self.add(label, source, folder, join(&program, &arguments), target, state, Some(switch));
            }
        }
    }

    fn read_tasks(&mut self) {
        let mut found = Vec::new();
        let mut failed = Vec::new();
        match tasks::root_folder() {
            Ok(root) => {
                tasks::read_folder(&root, &mut |t| found.push(t), &mut |path, error| failed.push((path, error)))
            }
            Err(error) => failed.push((String::new(), error)),
        }
        let location = |path: &str| format!("Task Scheduler {path}").trim_end().to_owned();
        for (path, error) in failed {
            self.failed_with(&location(&path), &error);
        }
        let now = Ticks::now();
        for task in found {
            match parse_task(&task.xml, now) {
                Ok(Some(definition)) => self.add_task(task, definition),
                Ok(None) => {}
                Err(message) => self.failed(&location(&task.path), false, message.into()),
            }
        }
    }

    fn add_task(&mut self, task: tasks::Task, definition: crate::xml::StartupTask) {
        let source = if definition.at_boot { StartupSource::TaskAtBoot } else { StartupSource::TaskAtLogon };
        let is_on = task.enabled && definition.enabled;
        let state = if is_on { StartupState::Enabled } else { StartupState::Disabled };
        // When only the trigger is off, the task's own switch would not start it at logon or boot.
        let switch = definition.enabled.then(|| StartupSwitch::new(StartupSwitchKind::Task, &task.path));
        for action in definition.actions {
            let (command, target) = match action {
                TaskAction::Program { path, arguments } => {
                    (join(&path, &arguments), resolver().resolve_parts(&path, &arguments))
                }
                TaskAction::Class(id) => (format!("COM {id}"), StartupTarget::file(find_com_server(&id))),
            };
            self.add(&task.name, source, &task.path, command, target, state, switch.clone());
        }
    }

    /// Adds an item without the facts about its file, which are looked up together at the end.
    fn add(
        &mut self,
        name: &str,
        source: StartupSource,
        location: &str,
        command: String,
        target: StartupTarget,
        state: StartupState,
        switch: Option<StartupSwitch>,
    ) {
        self.items.push(StartupItem {
            name: name.into(),
            source,
            location: location.into(),
            command,
            file_path: target.file_path,
            state,
            signature: SignatureState::NotChecked,
            publisher: None,
            notes: if target.runs_command { StartupNotes::RUNS_COMMAND } else { StartupNotes::NONE },
            switch,
        });
    }
}

fn resolver() -> StartupCommand<'static> {
    StartupCommand { file_exists: &file_exists, find_on_path: &find_on_path }
}

fn startup_folder(id: &GUID) -> windows::core::Result<String> {
    // SAFETY: the returned text is copied and then freed with CoTaskMemFree, as documented.
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None)?;
        let text = String::from_utf16_lossy(path.as_wide());
        CoTaskMemFree(Some(path.0.cast()));
        Ok(text)
    }
}

fn join(program: &str, arguments: &str) -> String {
    let quote = if program.contains(' ') && !program.starts_with('"') { "\"" } else { "" };
    format!("{quote}{program}{quote} {arguments}").trim_end().to_owned()
}

fn find_com_server(class_id: &str) -> Option<String> {
    let id = class_id.trim().trim_start_matches('{').trim_end_matches('}');
    let is_id = id.len() == 36
        && id
            .bytes()
            .enumerate()
            .all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() });
    if !is_id {
        return None;
    }
    for hive in [Hive::CurrentUser, Hive::LocalMachine] {
        let key = format!(r"Software\Classes\CLSID\{{{id}}}");
        if let Some(library) = default_value(hive, &format!(r"{key}\InprocServer32")) {
            return if is_fully_qualified(&library) { Some(library) } else { find_on_path(&library) };
        }
        if let Some(server) = default_value(hive, &format!(r"{key}\LocalServer32")) {
            return resolver().resolve(&server).file_path;
        }
    }
    None
}

#[derive(Clone)]
struct FileFacts {
    signature: SignatureState,
    publisher: Option<String>,
    notes: StartupNotes,
}

/// Fills in the signatures and notes. Several files at a time, because each has to be read completely.
fn inspect_all(items: &mut [StartupItem]) {
    let mut files: Vec<(String, &str)> =
        items.iter().filter_map(|i| i.file_path.as_deref()).map(|p| (p.to_lowercase(), p)).collect();
    files.sort_unstable();
    files.dedup_by(|a, b| a.0 == b.0);
    let next = AtomicUsize::new(0);
    let facts = Mutex::new(HashMap::new());
    let work = || {
        while let Some((key, path)) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
            let found = inspect(path);
            facts.lock().unwrap_or_else(|e| e.into_inner()).insert(key.clone(), found);
        }
    };
    std::thread::scope(|scope| {
        let threads = std::thread::available_parallelism().map_or(2, usize::from).clamp(1, 4);
        for _ in 1..threads {
            // With fewer threads than wanted, the others do the work.
            let _ = std::thread::Builder::new().name("startup-signatures".into()).spawn_scoped(scope, work);
        }
        work();
    });
    let facts = facts.into_inner().unwrap_or_else(|e| e.into_inner());
    for item in items {
        match item.file_path.as_ref().and_then(|p| facts.get(&p.to_lowercase())) {
            Some(found) => {
                item.signature = found.signature;
                item.publisher = found.publisher.clone();
                item.notes = item.notes | found.notes;
            }
            None => item.notes = item.notes | StartupNotes::FILE_UNKNOWN,
        }
    }
}

fn inspect(path: &str) -> FileFacts {
    let unchecked = |notes| FileFacts { signature: SignatureState::NotChecked, publisher: None, notes };
    if is_network_path(path) || is_network_drive(path) {
        return unchecked(StartupNotes::NETWORK_FILE);
    }
    let notes = if is_in_temp_folder(path) { StartupNotes::TEMP_FOLDER } else { StartupNotes::NONE };
    match attributes(path) {
        Ok(a) if a.contains(FILE_ATTRIBUTE_DIRECTORY) => return unchecked(notes | StartupNotes::FILE_UNKNOWN),
        Ok(_) => {}
        Err(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_INVALID_DRIVE) => {
            return unchecked(notes | StartupNotes::FILE_MISSING);
        }
        Err(_) => return unchecked(notes | StartupNotes::SIGNATURE_UNCHECKED),
    }
    let (signature, signer) = signature::check(path);
    let note = match signature {
        SignatureState::Valid => StartupNotes::NONE,
        SignatureState::NotSigned => StartupNotes::NOT_SIGNED,
        SignatureState::Invalid => StartupNotes::INVALID_SIGNATURE,
        SignatureState::NotChecked => StartupNotes::SIGNATURE_UNCHECKED,
    };
    FileFacts { signature, publisher: signer.or_else(|| company_name(path)), notes: notes | note }
}
