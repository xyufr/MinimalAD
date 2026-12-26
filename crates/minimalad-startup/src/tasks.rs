//! Task Scheduler through its COM interface.

use minimalad_win32::shell::{COINIT_MULTITHREADED, ComApartment};
use windows::Win32::Foundation::{ERROR_WRITE_FAULT, VARIANT_BOOL};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::TaskScheduler::{
    IRegisteredTask, ITaskFolder, ITaskService, TASK_ENUM_HIDDEN, TaskScheduler,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, Error, Result};

pub(crate) struct Task {
    pub name: String,
    pub path: String,
    pub xml: String,
    pub enabled: bool,
}

/// The top folder. Needs COM on this thread.
pub(crate) fn root_folder() -> Result<ITaskFolder> {
    // SAFETY: the interfaces release themselves, and empty values mean this PC and this user.
    unsafe {
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let none = VARIANT::default();
        service.Connect(&none, &none, &none, &none)?;
        service.GetFolder(&BSTR::from("\\"))
    }
}

/// Reads all tasks in a folder and below. `failed` gets what could not be read; the rest goes on.
pub(crate) fn read_folder(folder: &ITaskFolder, found: &mut dyn FnMut(Task), failed: &mut dyn FnMut(String, Error)) {
    // SAFETY: calls on valid interfaces with values that live until they return. The collections count from 1.
    unsafe {
        let place = folder.Path().map(|p| text(&p)).unwrap_or_default();
        let tasks = folder.GetTasks(TASK_ENUM_HIDDEN.0 as _).and_then(|tasks| {
            for i in 1..=tasks.Count()? {
                let task = tasks.get_Item(&VARIANT::from(i))?;
                match read_task(&task) {
                    Ok(task) => found(task),
                    Err(error) => {
                        failed(task.Path().map_or_else(|_| place.clone(), |p| text(&p)), error);
                    }
                }
            }
            Ok(())
        });
        if let Err(error) = tasks {
            failed(place.clone(), error);
        }
        let folders = folder.GetFolders(0).and_then(|folders| {
            for i in 1..=folders.Count()? {
                read_folder(&folders.get_Item(&VARIANT::from(i))?, found, failed);
            }
            Ok(())
        });
        if let Err(error) = folders {
            failed(place, error);
        }
    }
}

fn text(value: &BSTR) -> String {
    String::from_utf16_lossy(value)
}

fn read_task(task: &IRegisteredTask) -> Result<Task> {
    // SAFETY: calls on a valid interface.
    unsafe {
        Ok(Task {
            name: text(&task.Name()?),
            path: text(&task.Path()?),
            xml: text(&task.Xml()?),
            enabled: task.Enabled()?.as_bool(),
        })
    }
}

/// Turns a task on or off and checks that Windows kept it.
pub(crate) fn set_enabled(path: &str, enabled: bool) -> Result<()> {
    let _com = ComApartment::new(COINIT_MULTITHREADED);
    let folder = root_folder()?;
    let path = BSTR::from(path);
    // SAFETY: calls on valid interfaces with values that live until they return.
    unsafe {
        folder.GetTask(&path)?.SetEnabled(VARIANT_BOOL::from(enabled))?;
        if folder.GetTask(&path)?.Enabled()?.as_bool() != enabled {
            return Err(ERROR_WRITE_FAULT.into());
        }
    }
    Ok(())
}
