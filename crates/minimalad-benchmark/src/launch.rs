//! Starts the program to measure in a job, so that it and everything it starts can be counted, and closed at the end.

use std::path::{Path, PathBuf};
use std::time::Instant;

use minimalad_core::paths::DATA_DIR_VARIABLE;
use minimalad_win32::{OwnedHandle, wide};
use windows::Win32::Foundation::WAIT_OBJECT_0;
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE;
use windows::core::{PCWSTR, PWSTR};

use crate::Failure;
use crate::options::Options;

/// Keeps a measured copy apart from an installed one, and keeps the C# version from installing its service.
const SAFE_ARGUMENTS: &str = "--test-instance --no-auto-install";

/// CPU time and disk traffic of all processes of a job, also of those that ended.
#[derive(Clone, Copy, Debug, Default)]
pub struct Usage {
    pub cpu_ms: f64,
    pub read_bytes: u64,
    pub write_bytes: u64,
}

/// The program and what it started. All of it is closed on drop, and nothing else.
pub struct Launched {
    pub process: OwnedHandle,
    pub started: Instant,
    job: OwnedHandle,
    _data: DataFolder,
}

/// A temporary data folder. The released C# version does not know the variable and ignores it.
struct DataFolder(PathBuf);

impl DataFolder {
    fn new(seed: Option<&Path>) -> std::io::Result<Self> {
        let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!("minimalad-benchmark-{}-{time:x}", std::process::id()));
        std::fs::create_dir_all(path.join("data"))?;
        let folder = Self(path);
        if let Some(seed) = seed {
            copy(seed, &folder.0.join("data"))?;
        }
        Ok(folder)
    }
}

fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

impl Drop for DataFolder {
    fn drop(&mut self) {
        // The processes are gone, but Windows can take a moment to close their files.
        for _ in 0..20 {
            if std::fs::remove_dir_all(&self.0).is_ok() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

pub fn arguments(options: &Options) -> String {
    match (options.raw_args, options.args.trim()) {
        (true, args) => args.to_owned(),
        (false, "") => SAFE_ARGUMENTS.to_owned(),
        (false, args) => format!("{args} {SAFE_ARGUMENTS}"),
    }
}

pub fn program(options: &Options) -> Result<PathBuf, Failure> {
    let exe = options.exe.as_deref().ok_or("--exe is missing.")?;
    let path = std::path::absolute(exe)?;
    if path.is_file() { Ok(path) } else { Err(format!("{} does not exist.", path.display()).into()) }
}

impl Launched {
    pub fn start(program: &Path, arguments: &str, seed: Option<&Path>) -> Result<Self, Failure> {
        let data = DataFolder::new(seed)?;
        // SAFETY: on Windows changing the environment is safe at any time. The new process inherits it.
        unsafe { std::env::set_var(DATA_DIR_VARIABLE, data.0.join("data")) };
        let application = wide(program);
        let mut command = wide(format!("\"{}\" {arguments}", program.display()));
        let folder = wide(program.parent().unwrap_or(program));
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            dwFlags: STARTF_USESHOWWINDOW,
            wShowWindow: SW_SHOWNOACTIVATE.0 as u16,
            ..Default::default()
        };
        let mut info = PROCESS_INFORMATION::default();
        // SAFETY: all strings are null-terminated and outlive the calls; every handle is owned right away. The
        // process is suspended until it is in the job, so nothing it starts can escape.
        unsafe {
            let job = OwnedHandle::new(CreateJobObjectW(None, PCWSTR::null())?).ok_or("No job object.")?;
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job.raw(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )?;
            CreateProcessW(
                PCWSTR(application.as_ptr()),
                Some(PWSTR(command.as_mut_ptr())),
                None,
                None,
                false,
                CREATE_SUSPENDED | CREATE_NO_WINDOW,
                None,
                PCWSTR(folder.as_ptr()),
                &startup,
                &mut info,
            )
            .map_err(|e| format!("{} cannot be started: {}", program.display(), e.message()))?;
            let process = OwnedHandle::new(info.hProcess).ok_or("No process handle.")?;
            let thread = OwnedHandle::new(info.hThread).ok_or("No thread handle.")?;
            if let Err(e) = AssignProcessToJobObject(job.raw(), process.raw()) {
                let _ = TerminateProcess(process.raw(), 1);
                return Err(e.into());
            }
            let started = Instant::now();
            ResumeThread(thread.raw());
            Ok(Self { process, started, job, _data: data })
        }
    }

    /// The running processes of the job.
    pub fn processes(&self) -> Vec<u32> {
        // A header of two u32, then the ids. 1000 are more than any version ever starts.
        let mut buffer = vec![0usize; 1001];
        // SAFETY: the buffer is aligned and as large as stated; Windows says how many ids it wrote.
        unsafe {
            let size = size_of_val(&buffer[..]) as u32;
            let target = buffer.as_mut_ptr().cast();
            if QueryInformationJobObject(Some(self.job.raw()), JobObjectBasicProcessIdList, target, size, None).is_err()
            {
                return Vec::new();
            }
            let count = (*buffer.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>()).NumberOfProcessIdsInList;
            buffer[1..].iter().take(count as usize).map(|id| *id as u32).collect()
        }
    }

    pub fn usage(&self) -> Option<Usage> {
        let mut info = JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION::default();
        let size = size_of_val(&info) as u32;
        // SAFETY: the structure belongs to this information class, and its size is passed.
        unsafe {
            QueryInformationJobObject(
                Some(self.job.raw()),
                JobObjectBasicAndIoAccountingInformation,
                (&raw mut info).cast(),
                size,
                None,
            )
        }
        .ok()?;
        Some(Usage {
            cpu_ms: (info.BasicInfo.TotalUserTime + info.BasicInfo.TotalKernelTime) as f64 / 10_000.0,
            read_bytes: info.IoInfo.ReadTransferCount,
            write_bytes: info.IoInfo.WriteTransferCount,
        })
    }

    pub fn has_ended(&self) -> bool {
        // SAFETY: the handle is owned and has all rights.
        unsafe { WaitForSingleObject(self.process.raw(), 0) == WAIT_OBJECT_0 }
    }
}

impl Drop for Launched {
    fn drop(&mut self) {
        // SAFETY: the job holds only what this value started.
        unsafe {
            let _ = TerminateJobObject(self.job.raw(), 0);
            WaitForSingleObject(self.process.raw(), 5000);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_the_safe_arguments() {
        let options = |args: &str, raw_args| Options { args: args.into(), raw_args, ..Options::default() };
        assert_eq!(arguments(&options("", false)), SAFE_ARGUMENTS);
        assert_eq!(arguments(&options("--minimized", false)), format!("--minimized {SAFE_ARGUMENTS}"));
        assert_eq!(arguments(&options("--minimized", true)), "--minimized");
    }
}
