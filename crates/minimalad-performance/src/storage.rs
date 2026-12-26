//! Temperature of the drive Windows is installed on.

use minimalad_win32::{OwnedHandle, wide};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_DEVICE_NUMBER,
    STORAGE_PROPERTY_QUERY, STORAGE_TEMPERATURE_DATA_DESCRIPTOR, STORAGE_TEMPERATURE_INFO,
    StorageDeviceTemperatureProperty,
};
use windows::core::PCWSTR;

/// Opens a volume or disk without read access. That needs no administrator and is enough for these queries.
fn open(path: &str) -> Option<OwnedHandle> {
    let path = wide(path);
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
    // SAFETY: `path` is null-terminated; the handle is owned right away.
    unsafe {
        let handle =
            CreateFileW(PCWSTR(path.as_ptr()), 0, share, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None);
        OwnedHandle::new(handle.ok()?)
    }
}

fn control<I, O>(device: &OwnedHandle, code: u32, input: Option<&I>, output: &mut O) -> Option<()> {
    let mut returned = 0;
    // SAFETY: both structures are plain data and passed with their own sizes.
    unsafe {
        DeviceIoControl(
            device.raw(),
            code,
            input.map(|i| std::ptr::from_ref(i).cast()),
            input.map_or(0, |_| size_of::<I>() as u32),
            Some(std::ptr::from_mut(output).cast()),
            size_of::<O>() as u32,
            Some(&mut returned),
            None,
        )
    }
    .ok()
}

/// `\\.\PhysicalDriveN` of the Windows volume.
fn system_disk() -> Option<String> {
    let drive = std::env::var("SystemDrive").ok()?;
    let mut number = STORAGE_DEVICE_NUMBER::default();
    control::<(), _>(&open(&format!(r"\\.\{drive}"))?, IOCTL_STORAGE_GET_DEVICE_NUMBER, None, &mut number)?;
    Some(format!(r"\\.\PhysicalDrive{}", number.DeviceNumber))
}

/// Room for more sensors than any drive has. Some drivers fail when not all of them fit.
#[repr(C)]
struct Temperatures {
    head: STORAGE_TEMPERATURE_DATA_DESCRIPTOR,
    more: [STORAGE_TEMPERATURE_INFO; 15],
}

#[derive(Default)]
pub struct DriveTemperature {
    disk: Option<String>,
    unsupported: bool,
}

impl DriveTemperature {
    pub fn read(&mut self) -> Option<f64> {
        if self.unsupported {
            return None;
        }
        let celsius = self.query();
        // A drive without a sensor will not get one.
        self.unsupported = celsius.is_none();
        celsius
    }

    fn query(&mut self) -> Option<f64> {
        if self.disk.is_none() {
            self.disk = Some(system_disk()?);
        }
        let device = open(self.disk.as_deref()?)?;
        let query = STORAGE_PROPERTY_QUERY {
            PropertyId: StorageDeviceTemperatureProperty,
            QueryType: PropertyStandardQuery,
            ..Default::default()
        };
        let mut found = Temperatures { head: Default::default(), more: [Default::default(); 15] };
        control(&device, IOCTL_STORAGE_QUERY_PROPERTY, Some(&query), &mut found)?;
        let celsius = found.head.TemperatureInfo[0].Temperature;
        (found.head.InfoCount > 0 && (1..120).contains(&celsius)).then_some(f64::from(celsius))
    }
}
