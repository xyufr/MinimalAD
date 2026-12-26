//! The official ClamAV programs, started only when needed. A resident clamd would take more than a gigabyte.

use std::io::Read;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use minimalad_core::text::eq_ignore_case;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Threading::WaitForSingleObject;

use crate::access::{Caller, final_path, is_local_drive_path, is_privileged, only_admins_can_change, open_to_scan};
use crate::models::{ScanResult, ScanVerdict};

pub const ENGINE_NAME: &str = "ClamAV Official Engine (clamscan)";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const SCAN_LIMIT: Duration = Duration::from_secs(10 * 60);
const OUTPUT_LIMIT: u64 = 256 * 1024;

#[derive(Clone, Debug, Default)]
pub struct ClamAv {
    pub clamscan: Option<PathBuf>,
    pub freshclam: Option<PathBuf>,
}

impl ClamAv {
    /// Looks in the configured folder, next to MinimalAD, in the usual places and in PATH.
    pub fn find(configured: &str) -> Self {
        let mut folders: Vec<PathBuf> = Vec::new();
        let mut add = |folder: PathBuf| {
            let known = |f: &PathBuf| eq_ignore_case(&f.to_string_lossy(), &folder.to_string_lossy());
            if !folder.as_os_str().is_empty() && !folders.iter().any(known) {
                folders.push(folder);
            }
        };
        add(PathBuf::from(configured.trim()));
        if let Some(own) = std::env::current_exe().ok().as_deref().and_then(Path::parent) {
            add(own.join("clamav"));
        }
        for folder in
            [r"C:\Program Files\MinimalAD\clamav", r"C:\Program Files\ClamAV", r"C:\Program Files (x86)\ClamAV"]
        {
            add(folder.into());
        }
        for folder in std::env::var_os("PATH").iter().flat_map(std::env::split_paths) {
            add(folder);
        }
        let find = |name: &str| folders.iter().map(|f| f.join(name)).find(|p| may_start(p));
        Self { clamscan: find("clamscan.exe"), freshclam: find("freshclam.exe") }
    }

    /// Scans one file. It is opened with the rights of `caller` and held open, so that clamscan, which runs with the
    /// rights of this process, sees exactly that file.
    pub fn scan_file(
        &self,
        path: &Path,
        signatures: &Path,
        caller: Option<&Caller>,
        cancel: &AtomicBool,
    ) -> ScanResult {
        let started = Instant::now();
        let name = path.to_string_lossy();
        let result = |verdict, detail: String| ScanResult {
            elapsed: started.elapsed(),
            detail: (!detail.is_empty()).then_some(detail),
            ..ScanResult::new(&name, verdict, ENGINE_NAME)
        };
        let Some(program) = &self.clamscan else {
            return result(ScanVerdict::Skipped, "ClamAV binary not installed".into());
        };
        let pinned = match open_to_scan(path, caller, true) {
            Ok(file) => file,
            Err(e) => return result(ScanVerdict::Skipped, format!("File locked or unavailable: {e}")),
        };
        let Some(real) = final_path(&pinned) else {
            return result(ScanVerdict::Error, "The file could not be resolved".into());
        };
        let mut command = Command::new(program);
        command.args(["--no-summary", "--infected"]);
        if std::fs::read_dir(signatures).is_ok_and(|mut entries| entries.next().is_some()) {
            command.arg("--database").arg(signatures);
        }
        command.arg(real);
        let output = run(command, SCAN_LIMIT, cancel);
        drop(pinned);
        match output {
            Err(e) => result(ScanVerdict::Error, e),
            Ok(Output { code: 0, .. }) => result(ScanVerdict::Clean, String::new()),
            Ok(Output { code: 1, stdout, .. }) => {
                let threat = threat_name(&stdout);
                ScanResult { threat_name: Some(threat), ..result(ScanVerdict::MalwareDetected, stdout) }
            }
            Ok(Output { stdout, stderr, .. }) => {
                result(ScanVerdict::Error, if stderr.is_empty() { stdout } else { stderr })
            }
        }
    }
}

/// A service or an elevated window only starts programs that no ordinary user could have put there.
fn may_start(program: &Path) -> bool {
    is_local_drive_path(program) && program.is_file() && (!is_privileged() || only_admins_can_change(program))
}

/// From `<path>: <name> FOUND`.
fn threat_name(stdout: &str) -> String {
    stdout
        .lines()
        .filter_map(|line| line.trim().strip_suffix(" FOUND"))
        .filter_map(|line| line.rsplit_once(':'))
        .map(|(_, name)| name.trim())
        .find(|name| !name.is_empty())
        .unwrap_or("ClamAV.Malware.Detected")
        .to_owned()
}

#[derive(Debug)]
pub(crate) struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Runs a console program without a window and collects what it prints. It is stopped when `cancel` is set or the
/// time is up.
pub(crate) fn run(mut command: Command, limit: Duration, cancel: &AtomicBool) -> Result<Output, String> {
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).creation_flags(CREATE_NO_WINDOW);
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    std::thread::scope(|scope| {
        let out = scope.spawn(move || stdout.map(read_all).unwrap_or_default());
        let err = scope.spawn(move || stderr.map(read_all).unwrap_or_default());
        let started = Instant::now();
        let stopped = loop {
            // SAFETY: the child owns the handle for the whole loop.
            let waited = unsafe { WaitForSingleObject(HANDLE(child.as_raw_handle()), 200) };
            if waited.0 == 0 {
                break None;
            }
            if cancel.load(Ordering::Relaxed) {
                break Some("Cancelled");
            }
            if started.elapsed() > limit {
                break Some("The program took too long and was stopped");
            }
        };
        if stopped.is_some() {
            let _ = child.kill();
        }
        let status = child.wait().map_err(|e| e.to_string())?;
        let text = |t: std::thread::ScopedJoinHandle<String>| t.join().unwrap_or_default();
        let (stdout, stderr) = (text(out), text(err));
        match stopped {
            Some(reason) => Err(reason.into()),
            None => Ok(Output { code: status.code().unwrap_or(-1), stdout, stderr }),
        }
    })
}

fn read_all(mut pipe: impl Read) -> String {
    let mut bytes = Vec::new();
    let _ = pipe.by_ref().take(OUTPUT_LIMIT).read_to_end(&mut bytes);
    // Keep the pipe moving, or the program would wait forever.
    let _ = std::io::copy(&mut pipe, &mut std::io::sink());
    String::from_utf8_lossy(&bytes).trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_threat_name() {
        assert_eq!(threat_name("C:\\a b\\x.exe: Win.Test.EICAR_HDB-1 FOUND\r\n"), "Win.Test.EICAR_HDB-1");
        assert_eq!(threat_name("something else"), "ClamAV.Malware.Detected");
    }

    #[test]
    fn runs_and_stops_programs() {
        let go_on = AtomicBool::new(false);
        let cmd = |line: &str| {
            let mut command = Command::new(r"C:\Windows\System32\cmd.exe");
            command.args(["/d", "/c", line]);
            command
        };
        let output = run(cmd("echo out& echo err 1>&2& exit 3"), Duration::from_secs(20), &go_on).unwrap();
        assert_eq!((output.code, output.stdout.as_str(), output.stderr.as_str()), (3, "out", "err"));
        let started = Instant::now();
        let slow = "for /l %i in (0,0,1) do @rem";
        assert!(run(cmd(slow), Duration::from_millis(100), &go_on).is_err());
        assert!(run(cmd(slow), Duration::from_secs(20), &AtomicBool::new(true)).is_err());
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn without_clamav_nothing_is_scanned() {
        let result = ClamAv::default().scan_file(Path::new(r"C:\x"), Path::new(r"C:\"), None, &AtomicBool::new(false));
        assert_eq!(result.verdict, ScanVerdict::Skipped);
    }
}
