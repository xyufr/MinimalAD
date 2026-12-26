//! Scans or cleans several categories. Those of the whole PC are handled by an elevated copy of the program, which
//! reports back through a pipe and stops when this process cancels or ends.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use minimalad_win32::process::{LaunchError, is_elevated, quote_argument, run_elevated};
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER};

use crate::catalog::{clean, scan};
use crate::model::{CleanupCategory, CleanupResult, CleanupStatus};
use crate::pipe::{Pipe, Read};
use crate::request::CleanupRequest;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(100);
/// A message has a few numbers, so anything this long is none.
const MAX_LINE: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Only reads.
    Scan,
    /// Deletes for good. The user must have confirmed exactly these categories.
    Clean,
}

#[derive(Serialize, Deserialize)]
struct Message {
    result: CleanupResult,
    last: bool,
}

type Progress<'a> = &'a mut dyn FnMut(&CleanupResult);

/// Blocks until done; `progress` is called on this thread a few times a second.
///
/// Works without administrator rights unless `elevate` is set. When approval is declined, nothing else is done
/// either, and only the declined categories are returned.
pub fn run(
    action: Action,
    elevate: bool,
    categories: &[CleanupCategory],
    progress: Progress,
    cancel: &AtomicBool,
) -> Vec<CleanupResult> {
    let mut results = Vec::new();
    let (system, own): (Vec<_>, Vec<_>) =
        categories.iter().copied().partition(|c| elevate && c.needs_admin() && !is_elevated());
    if !system.is_empty() {
        results = run_in_helper(action, system, progress, cancel);
        if results.iter().any(|r| r.status == CleanupStatus::Declined) {
            return results;
        }
    }
    for category in own {
        progress(&CleanupResult::new(category, CleanupStatus::Done));
        results.push(run_one(action, category, progress, cancel));
    }
    results
}

fn run_one(action: Action, category: CleanupCategory, progress: Progress, cancel: &AtomicBool) -> CleanupResult {
    match action {
        Action::Scan => scan(category, progress, cancel),
        Action::Clean => clean(category, progress, cancel),
    }
}

/// Runs in the elevated copy of the program, which was started with [`CleanupRequest::to_arguments`]. Returns its exit
/// code.
pub fn run_helper<S: AsRef<str>>(args: &[S]) -> i32 {
    let Some(request) = CleanupRequest::from_arguments(args) else { return ERROR_INVALID_PARAMETER.0 as i32 };
    if !is_elevated() {
        return ERROR_ACCESS_DENIED.0 as i32;
    }
    match serve(&request, CONNECT_TIMEOUT, &run_one) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

type RunOne<'a> = &'a dyn Fn(Action, CleanupCategory, Progress, &AtomicBool) -> CleanupResult;

pub(crate) fn serve(request: &CleanupRequest, timeout: Duration, run_one: RunOne) -> std::io::Result<()> {
    let pipe = Pipe::connect(&request.pipe_name(), timeout)?;
    let (cancel, finished) = (AtomicBool::new(false), AtomicBool::new(false));
    std::thread::scope(|scope| {
        // Without this thread, the other side could not stop us, so then nothing is done.
        std::thread::Builder::new().name("cleanup-cancel".into()).spawn_scoped(scope, || {
            // The other side sends something to cancel, or goes away.
            if let Ok(mut reader) = pipe.reader() {
                loop {
                    let nothing = matches!(reader.read(POLL), Ok(Read::Nothing));
                    if finished.load(Ordering::Relaxed) || !nothing {
                        break;
                    }
                }
            }
            cancel.store(true, Ordering::Relaxed);
        })?;
        let send = |result: &CleanupResult, last| {
            let mut line = serde_json::to_vec(&Message { result: *result, last }).unwrap_or_default();
            line.push(b'\n');
            if pipe.write(&line).is_err() {
                cancel.store(true, Ordering::Relaxed);
            }
        };
        for category in &request.categories {
            send(&CleanupResult::new(*category, CleanupStatus::Done), false);
            let result = run_one(request.action, *category, &mut |r| send(r, false), &cancel);
            send(&result, true);
        }
        finished.store(true, Ordering::Relaxed);
        Ok(())
    })
}

fn run_in_helper(
    action: Action,
    categories: Vec<CleanupCategory>,
    progress: Progress,
    cancel: &AtomicBool,
) -> Vec<CleanupResult> {
    let mut results = Vec::new();
    let mut missing = CleanupStatus::Failed;
    let mut start = || -> std::io::Result<()> {
        let request = CleanupRequest::new(action, categories.clone())?;
        let pipe = Pipe::create(&request.pipe_name())?;
        let arguments = request.to_arguments().map(|a| quote_argument(&a)).join(" ");
        let helper = match run_elevated(&std::env::current_exe()?, &arguments, true) {
            Ok(helper) => helper,
            Err(error) => {
                if let LaunchError::Declined = error {
                    missing = CleanupStatus::Declined;
                }
                return Ok(());
            }
        };
        if pipe.accept(CONNECT_TIMEOUT, || helper.wait(0).is_some())? {
            receive(&pipe, &categories, &mut results, progress, cancel)?;
        }
        Ok(())
    };
    // Categories without a result are reported as failed.
    let _ = start();
    complete(&categories, results, missing)
}

pub(crate) fn complete(
    categories: &[CleanupCategory],
    mut results: Vec<CleanupResult>,
    missing: CleanupStatus,
) -> Vec<CleanupResult> {
    for category in categories {
        if !results.iter().any(|r| r.category == *category) {
            results.push(CleanupResult::new(*category, missing));
        }
    }
    results
}

pub(crate) fn receive(
    pipe: &Pipe,
    categories: &[CleanupCategory],
    results: &mut Vec<CleanupResult>,
    progress: Progress,
    cancel: &AtomicBool,
) -> std::io::Result<()> {
    let mut reader = pipe.reader()?;
    let mut line = Vec::new();
    let mut told_to_stop = false;
    loop {
        if !told_to_stop && cancel.load(Ordering::Relaxed) {
            told_to_stop = true;
            // Fails when the helper has already finished.
            let _ = pipe.write(&[1]);
        }
        let data = match reader.read(POLL)? {
            Read::Data(data) => data,
            Read::Nothing => continue,
            Read::End => return Ok(()),
        };
        for byte in data {
            if byte != b'\n' {
                line.push(byte);
                if line.len() > MAX_LINE {
                    return Err(std::io::ErrorKind::InvalidData.into());
                }
                continue;
            }
            let Message { result, last } = serde_json::from_slice(&line)?;
            line.clear();
            if !categories.contains(&result.category) {
                continue;
            }
            if last {
                results.push(result);
            } else {
                progress(&result);
            }
        }
    }
}
