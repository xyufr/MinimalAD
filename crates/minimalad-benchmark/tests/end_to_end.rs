//! Runs the real tool on its own test window. Nothing of an installed MinimalAD is involved.

use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use serde_json::Value;

const TOOL: &str = env!("CARGO_BIN_EXE_minimalad-benchmark");

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("minimalad-bench-test-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn file(&self, name: &str) -> String {
        self.0.join(name).display().to_string()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn tool(args: &[&str]) -> Output {
    Command::new(TOOL).args(args).output().unwrap()
}

fn read(path: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn measures_and_compares() {
    let folder = Folder::new("measure");
    let (a, b, result) = (folder.file("a.json"), folder.file("b.json"), folder.file("comparison.json"));
    let window = ["--exe", TOOL, "--args", "test-window", "--raw-args"];
    for (path, label) in [(&a, "first"), (&b, "second")] {
        let out = tool(&[&["startup", "--runs", "2", "--json", path, "--label", label], &window[..]].concat());
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let process = ["process", "--seconds", "2", "--warmup", "1", "--interval-ms", "500"];
        let out = tool(&[&process[..], &["--name", "idle", "--append", "--json", path], &window[..]].concat());
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }

    let report = read(&a);
    assert_eq!((&report["schema"], &report["label"]), (&Value::from(1), &Value::from("first")));
    let start = &report["scenarios"]["startup"]["metrics"]["window_visible_ms"];
    assert_eq!(start["count"], 2);
    assert!(start["min"].as_f64().unwrap() > 1.0 && start["max"].as_f64().unwrap() < 10_000.0, "{start}");
    let idle = &report["scenarios"]["idle"];
    assert_eq!(idle["samples"].as_array().unwrap().len(), 4);
    let average = |metric: &str| idle["metrics"][metric]["average"].as_f64().unwrap();
    // The window keeps 32 MB in use, and does nothing.
    let megabytes = average("private_bytes") / 1_048_576.0;
    assert!((32.0..60.0).contains(&megabytes), "{megabytes}");
    assert!(average("cpu_percent") < 5.0);
    assert!(average("user_objects") >= 1.0 && average("threads") >= 1.0);

    let out = tool(&["compare", &a, &b, "--json", &result]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("### idle"));
    let comparison = read(&result);
    assert_eq!(comparison["machine_differences"], Value::Array(vec![]));
    assert!(comparison["rows"].as_array().unwrap().len() > 10);
}

#[test]
fn only_watches_a_process_it_did_not_start() {
    let folder = Folder::new("watch");
    let mut other = Command::new(TOOL).arg("test-window").stdout(Stdio::null()).spawn().unwrap();
    let id = other.id().to_string();
    let json = folder.file("watch.json");
    let out = tool(&["process", "--pid", &id, "--seconds", "1", "--warmup", "1", "--json", &json]);
    let still_running = other.try_wait().unwrap().is_none();
    other.kill().unwrap();
    other.wait().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(still_running);
    assert!(read(&json)["scenarios"]["process"]["metrics"]["io_read_bytes"].is_null());
}

#[test]
fn reports_errors() {
    for args in [
        &["process"][..],
        &["process", "--exe", "missing.exe"],
        &["process", "--seconds", "x"],
        &["process", "--pid", "4294967295"],
        &["compare", "one.json"],
        &["unknown"],
        // Ends at once, so there is nothing to measure.
        &["process", "--exe", TOOL, "--raw-args", "--args", "help", "--seconds", "1", "--warmup", "1"],
        &["startup", "--exe", TOOL, "--raw-args", "--args", "help"],
    ] {
        assert!(!tool(args).status.success(), "{args:?}");
    }
    assert!(tool(&["help"]).status.success());
}
