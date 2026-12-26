//! Client and server together, each test with its own data folder and pipe.

use std::sync::Arc;
use std::sync::atomic::AtomicU32;

use minimalad_core::config::{DevOptimizationPolicy, EngineBackendMode};
use minimalad_core::paths::config_file;

use super::*;
use crate::server::Server;

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("minimalad-ipc-{name}-{}-{number}", std::process::id()));
        let config = MinimalAdConfig {
            dev_policy: DevOptimizationPolicy::Disabled,
            engine_mode: EngineBackendMode::BuiltinLightweight,
            ..MinimalAdConfig::default()
        };
        paths::write_atomic(&config_file(&path.join("data")), config.to_json().as_bytes()).unwrap();
        Self(path)
    }

    fn data(&self) -> PathBuf {
        self.0.join("data")
    }

    fn serve(&self) -> Server {
        let runtime = Arc::new(AntivirusRuntime::new(self.data()));
        Server::start(runtime, pipe_name_for(&self.data()), Arc::new(|_, text| println!("{text}"))).unwrap()
    }

    fn client(&self) -> MinimalAdClient {
        let client = MinimalAdClient::with(self.data(), pipe_name_for(&self.data()), true);
        // The pipe is created by the thread of the server.
        for _ in 0..100 {
            if connect(&client.pipe).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        client
    }

    fn file(&self, name: &str, content: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, content).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const THREAT: &[u8] = b"MINIMALAD-IPC-TEST-SYNTHETIC-THREAT";
/// A pattern for `THREAT`.
const RULE: &[u8] = b"Test.Ipc:0:*:4d494e494d414c41442d4950432d544553542d53594e544845544943\n";
static GO_ON: AtomicBool = AtomicBool::new(false);

#[test]
fn everything_works_through_the_pipe() {
    let folder = Folder::new("all");
    let mut server = folder.serve();
    let client = folder.client();

    let telemetry = client.telemetry();
    assert!(telemetry.service_connected && client.is_connected());
    assert_eq!(telemetry.database_info.total_signatures(), 16);
    assert!(telemetry.service_private_memory_mb > 0.0);

    let rules = folder.file("rules.ndb", RULE);
    let imported = client.import_signature_file(&rules).unwrap();
    assert!(imported.success && imported.total_signatures == 17, "{}", imported.message);

    let clean = folder.file("é 文.txt", b"clean");
    let result = client.scan_file(&clean, &GO_ON).unwrap();
    assert_eq!((result.verdict, result.file_path.as_str()), (ScanVerdict::Clean, &*clean.to_string_lossy()));

    let threat = folder.file("threat.txt", THREAT);
    let result = client.scan_file(&threat, &GO_ON).unwrap();
    assert_eq!(result.threat_name.as_deref(), Some("Test.Ipc"));
    assert!(!threat.exists());
    let items = client.list_quarantine();
    assert_eq!((items.len(), items[0].original_path.as_str()), (1, &*threat.to_string_lossy()));
    assert_eq!(client.telemetry().recent_events[0].verdict, ScanVerdict::MalwareDetected);
    assert!(client.restore_quarantine(&items[0].id).unwrap());
    assert_eq!(std::fs::read(&threat).unwrap(), THREAT);
    assert!(!client.restore_quarantine(&items[0].id).unwrap());

    let summary = client.scan_directory(&folder.0, &GO_ON, &mut |_| {}).unwrap();
    assert_eq!((summary.threat_count, summary.threats.len()), (1, 1));
    let id = client.list_quarantine()[0].id.clone();
    assert!(client.delete_quarantine(&id).unwrap() && client.list_quarantine().is_empty());

    client.clear_scan_cache().unwrap();
    assert_eq!(client.telemetry().scan_cache_count, 0);

    let mut config = client.config();
    config.language = "fr-FR".into();
    config.monitored_directories = vec![folder.0.to_string_lossy().into()];
    client.save_config(&config).unwrap();
    assert_eq!(client.config().language, "fr-FR");
    let telemetry = client.telemetry();
    assert!(telemetry.real_time_protection_running);
    assert_eq!(telemetry.active_watched_directories, config.monitored_directories);
    assert!(!client.toggle_real_time().unwrap().real_time_protection_running);
    assert!(client.toggle_real_time().unwrap().real_time_protection_running);

    assert!(client.update_signatures(&GO_ON).unwrap().success);
    assert!(matches!(client.scan_file(Path::new("relative.txt"), &GO_ON), Err(ClientError::Refused(_))));
    assert!(matches!(client.scan_file(Path::new(r"\\.\pipe\x"), &GO_ON), Err(ClientError::Refused(_))));
    assert!(!client.uses_local_engine());

    server.stop();
    assert!(!client.telemetry().service_connected);
    assert!(client.uses_local_engine());
}

#[test]
fn without_a_service_the_client_does_the_work() {
    let folder = Folder::new("local");
    let client = MinimalAdClient::with(folder.data(), pipe_name_for(&folder.data()), true);
    assert!(!client.uses_local_engine());
    let clean = folder.file("a.txt", b"clean");
    assert_eq!(client.scan_file(&clean, &GO_ON).unwrap().verdict, ScanVerdict::Clean);
    let telemetry = client.telemetry();
    assert!(!telemetry.service_connected && !telemetry.real_time_protection_running);
    assert_eq!(telemetry.recent_events.len(), 1);
    let mut seen = 0;
    let summary = client.scan_directory(&folder.0, &GO_ON, &mut |_| seen += 1).unwrap();
    assert_eq!((summary.cache_hit_count, seen), (1, summary.total_evaluated));
    let was_on = client.config().real_time_protection_enabled;
    client.toggle_real_time().unwrap();
    assert_ne!(client.config().real_time_protection_enabled, was_on);
    drop(client);
    assert!(folder.data().join("scan-cache.json").exists());
}

/// Sends a raw line and returns the raw answer.
fn raw(pipe: &str, line: &str) -> std::result::Result<String, PipeError> {
    let pipe = connect(pipe).expect("no pipe");
    let limits = Limits::after(Duration::from_secs(10));
    pipe.write_line(line, &limits)?;
    pipe.read_line(ANSWER_LIMIT, &limits)
}

#[test]
fn bad_requests_do_not_disturb_the_service() {
    let folder = Folder::new("bad");
    let _server = folder.serve();
    let client = folder.client();
    let answer = raw(&client.pipe, "not json").unwrap();
    assert_eq!(answer, r#"{"Success":false,"ErrorMessage":"Invalid IPC request","PayloadJson":null}"#);
    assert!(raw(&client.pipe, r#"{"Action":"Format"}"#).unwrap().contains("Unknown IPC action 'Format'"));
    for (action, target) in [("DeleteQuarantine", r"..\\..\\config"), ("RestoreQuarantine", "*")] {
        let answer = raw(&client.pipe, &format!(r#"{{"Action":"{action}","TargetPath":"{target}"}}"#)).unwrap();
        assert!(answer.contains(r#""PayloadJson":"false""#), "{answer}");
    }
    assert!(folder.data().join("config.json").exists());
    // More than a megabyte is not read to the end.
    assert!(raw(&client.pipe, &"x".repeat(3 * 1024 * 1024)).is_err());
    // Clients that connect and say nothing only take a slot for a while.
    let silent: Vec<_> = (0..4).map(|_| connect(&client.pipe).unwrap()).collect();
    assert!(client.telemetry().service_connected);
    drop(silent);
    assert!(client.telemetry().service_connected);
}

#[test]
fn many_clients_at_once_are_all_served() {
    let folder = Folder::new("many");
    let _server = folder.serve();
    let client = folder.client();
    std::thread::scope(|scope| {
        for _ in 0..24 {
            scope.spawn(|| {
                for _ in 0..5 {
                    let started = Instant::now();
                    match client.ask(&IpcRequest::new("GetConfig"), Duration::from_secs(20), None) {
                        Ok(answer) => assert!(MinimalAdConfig::from_json(&answer).is_ok()),
                        Err(CallError::NoService) => panic!("no service after {:?}", started.elapsed()),
                        Err(CallError::Answered(e)) => panic!("{e} after {:?}", started.elapsed()),
                    }
                }
            });
        }
    });
}

/// Such a client once left the service without a pipe for seconds.
#[test]
fn clients_that_leave_at_once_do_no_harm() {
    let folder = Folder::new("leave");
    let _server = folder.serve();
    let client = folder.client();
    for round in 0..60 {
        let _ = connect(&client.pipe);
        let started = Instant::now();
        assert!(client.telemetry().service_connected, "round {round} after {:?}", started.elapsed());
    }
}

#[test]
fn a_busy_service_is_not_replaced_by_the_local_engine_for_changes() {
    let folder = Folder::new("busy");
    let _server = folder.serve();
    let client = folder.client();
    // Silent clients take every instance for five seconds.
    let silent: Vec<_> = std::iter::from_fn(|| connect(&client.pipe).ok()).collect();
    assert!(silent.len() >= 8);
    assert!(matches!(client.toggle_real_time(), Err(ClientError::NoAnswer(_))) || client.is_connected());
    assert!(!client.uses_local_engine());
}

/// Somebody else's pipe with the right name must not get any request.
#[test]
fn a_pipe_of_another_program_is_not_trusted() {
    let folder = Folder::new("fake");
    let _server = folder.serve();
    let trusting = folder.client();
    // Without a redirected folder the owner must be the system. This pipe belongs to an ordinary user.
    let strict = MinimalAdClient::with(folder.data(), trusting.pipe.clone(), false);
    assert!(trusting.telemetry().service_connected);
    if !minimalad_win32::process::is_elevated() {
        assert!(!strict.telemetry().service_connected);
        assert!(!strict.is_connected());
    }
}

#[test]
fn a_second_server_cannot_take_the_name() {
    let folder = Folder::new("second");
    let _server = folder.serve();
    let client = folder.client();
    let mut second = folder.serve();
    std::thread::sleep(Duration::from_millis(100));
    second.stop();
    assert!(client.telemetry().service_connected);
}

#[test]
fn a_cancelled_scan_returns_at_once_and_stops_the_service_too() {
    let folder = Folder::new("cancel");
    let mut server = folder.serve();
    let client = folder.client();
    let started = Instant::now();
    let result = client.scan_directory(Path::new(r"C:\Windows\System32"), &AtomicBool::new(true), &mut |_| {});
    assert_eq!(result, Err(ClientError::Cancelled));
    server.stop();
    assert!(started.elapsed() < Duration::from_secs(8));
}

/// Reads the state of the installed service, whichever version it is. Changes nothing.
#[test]
#[ignore = "needs the installed service"]
fn the_installed_service_is_recognized() {
    let pipe = connect("MinimalAD.Service.Ipc.v1").expect("no service");
    assert!(is_service(&pipe, false));
    let telemetry: ServiceTelemetrySnapshot = {
        let limits = Limits::after(QUICK);
        pipe.write_line(r#"{"Action":"GetTelemetry"}"#, &limits).unwrap();
        let answer: IpcResponse = serde_json::from_str(&pipe.read_line(ANSWER_LIMIT, &limits).unwrap()).unwrap();
        serde_json::from_str(&answer.payload_json.unwrap()).unwrap()
    };
    println!("{telemetry:#?}");
    assert!(telemetry.service_connected);
}
