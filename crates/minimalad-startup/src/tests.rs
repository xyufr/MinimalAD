//! Reads this PC but changes nothing on it, except for a registry key and files that the tests create themselves.

use std::cell::Cell;
use std::os::windows::fs::OpenOptionsExt;
use std::path::PathBuf;

use minimalad_core::time::Ticks;
use minimalad_win32::registry::{Hive, Key, Value, View, delete_tree};
use windows::Win32::System::Registry::{REG_BINARY, REG_SZ};

use crate::files::{full_path, has_extension, system_folder};
use crate::switch::{create_approval, write_approval};
use crate::xml::{StartupTask, TaskAction, parse_task};
use crate::*;

fn system32() -> String {
    system_folder().unwrap()
}

fn now() -> Ticks {
    Ticks::parse_iso("2026-01-01T00:00:00Z").unwrap()
}

/// Works with a resolver for which only the given files exist.
fn with<T>(existing: &[&str], work: impl FnOnce(&StartupCommand) -> T) -> T {
    let exists = |path: &str| existing.iter().any(|e| e.eq_ignore_ascii_case(path));
    let find = |name: &str| {
        let path = format!(r"{}\{name}{}", system32(), if has_extension(name) { "" } else { ".exe" });
        exists(&path).then_some(path)
    };
    work(&StartupCommand { file_exists: &exists, find_on_path: &find })
}

fn target(path: &str, runs_command: bool) -> StartupTarget {
    StartupTarget { file_path: Some(path.into()), runs_command }
}

#[test]
fn split_without_existing_files_goes_by_quotes_and_extension() {
    for (command, program, arguments) in [
        (r#""C:\My App\a.exe" --min"#, r"C:\My App\a.exe", "--min"),
        (r#""C:\My App\a.exe""#, r"C:\My App\a.exe", ""),
        (r#""C:\My App\a.exe"#, r"C:\My App\a.exe", ""),
        (r#"C:\App\a.exe /x "b c""#, r"C:\App\a.exe", r#"/x "b c""#),
        (r"C:\My App\a.exe -Auto start.exe", r"C:\My App\a.exe", "-Auto start.exe"),
        (r"C:\My App\a.exe.old\b.exe", r"C:\My App\a.exe.old\b.exe", ""),
        ("rundll32.exe a.dll,Go", "rundll32.exe", "a.dll,Go"),
        ("tool -x", "tool", "-x"),
        ("tool", "tool", ""),
        ("", "", ""),
        // Characters of several bytes next to the dots.
        (r"C:\启动.é程\a.exe é", r"C:\启动.é程\a.exe", "é"),
    ] {
        with(&[], |c| assert_eq!(c.split(command), (program, arguments)));
    }
}

#[test]
fn split_takes_the_first_existing_file_of_an_unquoted_path_with_spaces() {
    let command = r"C:\Program Files\App\Docker Desktop.exe -Autostart";
    let docker = r"C:\Program Files\App\Docker Desktop.exe";
    with(&[docker], |c| assert_eq!(c.split(command), (docker, "-Autostart")));
    // Windows would start this one, so it must be the one shown.
    with(&[r"C:\Program.exe", docker], |c| assert_eq!(c.resolve(command), target(r"C:\Program.exe", false)));
}

#[test]
fn resolve_expands_variables_and_finds_programs_by_name() {
    let notepad = format!(r"{}\notepad.exe", system32());
    with(&[&notepad], |c| {
        let path = c.resolve(r"%windir%\system32\notepad.exe").file_path.unwrap();
        assert!(path.eq_ignore_ascii_case(&notepad));
        assert_eq!(c.resolve("notepad"), target(&notepad, false));
        assert_eq!(c.resolve("no-such-tool --x").file_path, None);
        assert_eq!(c.resolve(r"folder\relative.exe").file_path, None);
    });
}

#[test]
fn resolve_shows_the_library_of_rundll32() {
    let host = format!(r"{}\rundll32.exe", system32());
    with(&[&host], |c| {
        for (arguments, library) in [
            (r"C:\Lib\a.dll,Go", r"C:\Lib\a.dll"),
            (r#""C:\My Lib\a.dll",Go"#, r"C:\My Lib\a.dll"),
            (r#""C:\My Lib\a.dll,Go""#, r"C:\My Lib\a.dll"),
            (r"/d C:\Lib\a.dll,Go", r"C:\Lib\a.dll"),
        ] {
            assert_eq!(c.resolve_parts(&host, arguments), target(library, false));
        }
        // Code is not shown as a library.
        let code = r#"javascript:"\..\mshtml,RunHTMLApplication""#;
        assert_eq!(c.resolve_parts(&host, code), target(&host, true));
    });
}

#[test]
fn resolve_shows_the_script_of_a_host_only_when_certain() {
    let host = r"C:\Tools\powershell.exe";
    for (arguments, script) in [
        (r#"-NoProfile -File "C:\My Scripts\a.ps1" -x"#, Some(r"C:\My Scripts\a.ps1")),
        (r"-File C:\Scripts\a.ps1", Some(r"C:\Scripts\a.ps1")),
        ("-enc AAAA", None),
        ("-File a.ps1", None),
        (r"C:\a.ps1 C:\b.ps1", None),
        (r#"/c ""C:\a b\c.cmd" x""#, Some(r"C:\a b\c.cmd")),
    ] {
        with(&[host], |c| assert_eq!(c.resolve_parts(host, arguments), target(script.unwrap_or(host), true)));
    }
}

#[test]
fn network_paths_are_recognized_and_never_opened() {
    for (path, expected) in [
        (r"\\server\share\a.exe", true),
        ("//server/share/a.exe", true),
        (r"\\?\UNC\server\share\a.exe", true),
        (r"\\?\C:\a.exe", false),
        (r"C:\a.exe", false),
    ] {
        assert_eq!(is_network_path(path), expected, "{path}");
    }
    let probed = Cell::new(false);
    let exists = |_: &str| {
        probed.set(true);
        false
    };
    let command = StartupCommand { file_exists: &exists, find_on_path: &|_| None };
    assert_eq!(command.resolve(r"\\server\share\a.exe -x"), target(r"\\server\share\a.exe", false));
    assert!(!probed.get());
}

#[test]
fn full_paths_have_long_names() {
    assert_eq!(full_path(r"C:\a\..\b.exe").as_deref(), Some(r"C:\b.exe"));
    let missing = full_path(r"C:\PROGRA~1\no such~folder\a.exe").unwrap();
    assert!(missing.ends_with(r"\no such~folder\a.exe"), "{missing}");
    // Without short names on this drive, the path stays as it is.
    assert!(missing.starts_with(r"C:\Program Files\") || missing.starts_with(r"C:\PROGRA~1\"), "{missing}");
}

#[test]
fn approval_is_the_switch_of_task_manager() {
    let binary = |data: &[u8]| Some(Value { kind: REG_BINARY, data: data.to_vec() });
    for (value, expected) in [
        (binary(&[2, 0, 0]), StartupState::Enabled),
        (binary(&[6, 0, 0]), StartupState::Enabled),
        (binary(&[3, 0, 0]), StartupState::Disabled),
        (binary(&[7, 0, 0]), StartupState::Disabled),
        (binary(&[]), StartupState::Unknown),
        (Some(Value { kind: REG_SZ, data: b"t\0e\0".to_vec() }), StartupState::Unknown),
        (None, StartupState::Enabled),
    ] {
        assert_eq!(parse_approval(value.as_ref()), expected);
    }
}

#[test]
fn temp_folders_are_recognized() {
    assert!(is_in_temp_folder(std::env::temp_dir().join("a.exe").to_str().unwrap()));
    assert!(is_in_temp_folder(r"C:\Users\Someone\AppData\Local\Temp\x\a.exe"));
    assert!(!is_in_temp_folder(r"C:\Program Files\Temperature\a.exe"));
}

const EXEC: &str = r"<Exec><Command>C:\a.exe</Command><Arguments>-x</Arguments></Exec>";

fn parse(triggers: &str, actions: &str) -> Option<StartupTask> {
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
        <Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
          <Triggers>{triggers}</Triggers>
          <Actions Context="Author">{actions}</Actions>
        </Task>"#
    );
    parse_task(&xml, now()).unwrap()
}

#[test]
fn task_xml_reads_program_and_com_actions() {
    let program = |path: &str, arguments: &str| TaskAction::Program { path: path.into(), arguments: arguments.into() };
    let task = parse("<LogonTrigger/>", &format!("{EXEC}<ComHandler><ClassId>{{0}}</ClassId></ComHandler>")).unwrap();
    assert_eq!(task.actions, [program(r"C:\a.exe", "-x"), TaskAction::Class("{0}".into())]);
    let special = "<!-- <Exec/> --><t:Exec a='>'><t:Command>&quot;a&amp;b&#x20;&#99;&quot;</t:Command></t:Exec>";
    assert_eq!(parse("<LogonTrigger />", special).unwrap().actions, [program(r#""a&b c""#, "")]);
}

#[test]
fn task_xml_reads_triggers() {
    for (triggers, at_boot, enabled) in [
        ("<LogonTrigger/>", false, true),
        ("<BootTrigger/>", true, true),
        ("<LogonTrigger><Enabled>false</Enabled></LogonTrigger>", false, false),
        ("<LogonTrigger/><BootTrigger><Enabled>false</Enabled></BootTrigger>", false, true),
        ("<LogonTrigger><EndBoundary>2020-01-01T00:00:00</EndBoundary></LogonTrigger>", false, false),
        ("<LogonTrigger><EndBoundary>2032-01-01T00:00:00</EndBoundary></LogonTrigger>", false, true),
        ("<LogonTrigger><EndBoundary>2026-01-01T01:00:00+02:00</EndBoundary></LogonTrigger>", false, false),
        ("<LogonTrigger><EndBoundary>2025-12-31T23:00:00-02:00</EndBoundary></LogonTrigger>", false, true),
    ] {
        let task = parse(triggers, EXEC).unwrap();
        assert_eq!((task.at_boot, task.enabled), (at_boot, enabled), "{triggers}");
    }
    assert_eq!(parse("<CalendarTrigger/>", EXEC), None);
}

#[test]
fn broken_task_xml_is_an_error() {
    for xml in ["", "<Task>", "<Task><a></Task>", "</Task>", "<Task", "<Task/><Task/>"] {
        assert!(parse_task(xml, now()).is_err(), "{xml}");
    }
}

struct TempFile(PathBuf);

impl TempFile {
    fn new(name: &str, data: &[u8]) -> Self {
        let path = std::env::temp_dir().join(format!("minimalad-startup-{}-{name}", std::process::id()));
        std::fs::write(&path, data).unwrap();
        Self(path)
    }

    fn check(&self) -> SignatureState {
        check_signature(self.0.to_str().unwrap()).0
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn signature_recognizes_catalog_signed_unsigned_and_unreadable_files() {
    // cmd.exe is signed through a Windows catalog, not in the file.
    let (state, signer) = check_signature(&format!(r"{}\cmd.exe", system32()));
    assert_eq!(state, SignatureState::Valid);
    assert!(signer.unwrap().starts_with("Microsoft Windows"));

    assert_eq!(TempFile::new("empty", b"").check(), SignatureState::NotSigned);
    let file = TempFile::new("text", b"not signed");
    assert_eq!(file.check(), SignatureState::NotSigned);
    let _locked = std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open(&file.0).unwrap();
    assert_eq!(file.check(), SignatureState::NotChecked);
}

#[test]
fn signature_detects_a_changed_file() {
    // Explorer is signed in the file itself.
    let source = std::env::var("SystemRoot").unwrap() + r"\explorer.exe";
    let mut data = std::fs::read(&source).unwrap();
    assert_eq!(TempFile::new("same.exe", &data).check(), SignatureState::Valid);
    let middle = data.len() / 2;
    data[middle] ^= 0xFF;
    assert_eq!(TempFile::new("changed.exe", &data).check(), SignatureState::Invalid);
}

fn item() -> StartupItem {
    StartupItem {
        name: "a".into(),
        source: StartupSource::TaskAtLogon,
        location: r"\Microsoft\Windows\X\a".into(),
        command: "a.exe".into(),
        file_path: Some(r"C:\a.exe".into()),
        state: StartupState::Enabled,
        signature: SignatureState::Valid,
        publisher: Some("Microsoft Windows".into()),
        notes: StartupNotes::NONE,
        switch: Some(StartupSwitch::new(StartupSwitchKind::Task, r"\a")),
    }
}

#[test]
fn windows_tasks_need_the_windows_folder_a_valid_signature_and_no_notes() {
    assert!(item().is_windows_task());
    for other in [
        StartupItem { location: r"\a".into(), ..item() },
        StartupItem { source: StartupSource::RunAllUsers, ..item() },
        StartupItem { signature: SignatureState::NotSigned, ..item() },
        StartupItem { publisher: Some("Other".into()), ..item() },
        StartupItem { notes: StartupNotes::RUNS_COMMAND, ..item() },
    ] {
        assert!(!other.is_windows_task(), "{other:?}");
    }
}

#[test]
fn windows_tasks_and_unknown_states_cannot_be_switched() {
    let own = StartupItem { location: r"\a".into(), ..item() };
    assert!(own.can_switch());
    assert!(!item().can_switch());
    assert!(!StartupItem { state: StartupState::Unknown, ..own.clone() }.can_switch());
    assert!(!StartupItem { switch: None, ..own }.can_switch());
}

#[test]
fn the_view_counts_what_it_hides_and_puts_disabled_items_last() {
    let own = StartupItem { location: r"\a".into(), ..item() };
    let off = StartupItem { state: StartupState::Disabled, ..own.clone() };
    let unknown = StartupItem {
        state: StartupState::Unknown,
        notes: StartupNotes::NOT_SIGNED,
        switch: Some(StartupSwitch::new(StartupSwitchKind::UserRun, "b")),
        ..own.clone()
    };
    let mut report = StartupReport { items: vec![off, item(), own, unknown], ..Default::default() };
    let view = report.view(true, false);
    assert_eq!(view.rows, [2, 3, 0]);
    assert_eq!((view.enabled, view.with_notes, view.hidden_disabled, view.hidden_windows), (1, 1, 0, 1));
    assert_eq!(report.view(false, false).rows, [1, 2, 3, 0]);
    let view = report.view(true, true);
    assert_eq!((view.rows, view.hidden_disabled), (vec![2, 3], 1));
    report.set_state(&StartupSwitch::new(StartupSwitchKind::UserRun, "b"), false);
    assert_eq!(report.items[3].state, StartupState::Disabled);
    assert_eq!(report.items[2].state, StartupState::Enabled);
}

#[test]
fn creating_an_approval_changes_only_the_switch_bit() {
    for (previous, enabled, first) in
        [(None, false, 3), (None, true, 2), (Some(6), false, 7), (Some(7), true, 6), (Some(3), false, 3)]
    {
        let previous = previous.map(|first| Value { kind: REG_BINARY, data: vec![first, 0, 0] });
        let data = create_approval(previous.as_ref(), enabled, now());
        assert_eq!(data[..4], [first, 0, 0, 0]);
        let time = u64::from_le_bytes(data[4..].try_into().unwrap());
        // Seconds from 1601 to 2026, in units of 100 ns.
        assert_eq!(time, if enabled { 0 } else { (11_644_473_600 + 1_767_225_600) * 10_000_000 });
    }
}

#[test]
fn a_written_approval_is_read_back() {
    let path = format!(r"Software\MinimalAD.Tests.startup-{}", std::process::id());
    let key = Key::create(Hive::CurrentUser, &path, View::Default).unwrap();
    let states = [false, true].map(|enabled| {
        write_approval(&key, "a", enabled).unwrap();
        parse_approval(key.value("a").as_ref())
    });
    drop(key);
    delete_tree(Hive::CurrentUser, &path).unwrap();
    assert_eq!(states, [StartupState::Disabled, StartupState::Enabled]);
}

#[test]
fn switch_arguments_round_trip_without_exposing_the_name() {
    for name in [r"\Folder\My task 启动", "--uninstall", "a\" --purge-data \"", "ab", "abc"] {
        let switch = StartupSwitch::new(StartupSwitchKind::Task, name);
        let args = switch.to_arguments(false);
        assert!(args.iter().all(|a| !a.contains(name)));
        assert_eq!(StartupSwitch::from_arguments(&args), Some((switch, false)));
    }
}

#[test]
fn switch_arguments_reject_invalid_input() {
    let rejected: [&[&str]; 8] = [
        &["--startup-switch", "Task", "YQ=="],
        &["--startup-switch", "Task", "YQ==", "maybe"],
        &["--startup-switch", "99", "YQ==", "on"],
        &["--startup-switch", "Task", "not base64", "on"],
        &["--startup-switch", "Task", "", "on"],
        &["--startup-switch", "Task", "Y===", "on"],
        &["--startup-switch", "Task", "/w==", "on"],
        &["--other", "Task", "YQ==", "on"],
    ];
    for args in rejected {
        assert_eq!(StartupSwitch::from_arguments(args), None, "{args:?}");
        assert_eq!(run_helper(args), 87);
    }
    // The helper may run as another user, so it leaves per-user settings alone.
    let user = StartupSwitch::new(StartupSwitchKind::UserRun, "minimalad-test").to_arguments(true);
    assert_eq!(run_helper(&user), 87);
}

#[test]
fn a_missing_file_is_not_shown_in_explorer() {
    assert_eq!(open_location(r"C:\no such folder\minimalad.exe"), OpenLocation::Gone);
}

#[test]
fn reading_reports_an_item_without_file_as_unknown() {
    let report = read();
    assert!(!report.items.is_empty());
    for item in report.items.iter().filter(|i| i.file_path.is_none()) {
        assert!(item.notes.has(StartupNotes::FILE_UNKNOWN), "{item:?}");
        assert!(!item.has_file());
    }
}
