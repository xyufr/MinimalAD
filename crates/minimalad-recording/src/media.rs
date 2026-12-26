//! Entry points of Media Foundation. They are loaded when a recording starts: the N editions of Windows come without
//! these files, and a normal import would keep the whole app from starting there.

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::core::{GUID, HRESULT, Interface, PCSTR, PCWSTR, Result, s, w};

use crate::video_format::VideoFormat;

type Create = unsafe extern "system" fn(*mut *mut c_void) -> HRESULT;
type Enumerate = unsafe extern "system" fn(
    GUID,
    u32,
    *const MFT_REGISTER_TYPE_INFO,
    *const MFT_REGISTER_TYPE_INFO,
    *mut c_void,
    *mut *mut *mut c_void,
    *mut u32,
) -> HRESULT;

struct Functions {
    startup: unsafe extern "system" fn(u32, u32) -> HRESULT,
    shutdown: unsafe extern "system" fn() -> HRESULT,
    create_attributes: unsafe extern "system" fn(*mut *mut c_void, u32) -> HRESULT,
    create_media_type: Create,
    create_memory_buffer: unsafe extern "system" fn(u32, *mut *mut c_void) -> HRESULT,
    create_sample: Create,
    create_device_manager: unsafe extern "system" fn(*mut u32, *mut *mut c_void) -> HRESULT,
    create_allocator: unsafe extern "system" fn(*const GUID, *mut *mut c_void) -> HRESULT,
    enumerate: Enumerate,
    create_sink_writer: unsafe extern "system" fn(PCWSTR, *mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT,
}

fn load() -> Option<Functions> {
    let library = |name: PCWSTR| {
        // SAFETY: the name is null-terminated. The library stays loaded, so its functions stay valid.
        unsafe { LoadLibraryExW(name, None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok() }
    };
    /// # Safety
    /// `T` has to be the function pointer type of `name`.
    unsafe fn find<T: Copy>(library: HMODULE, name: PCSTR) -> Option<T> {
        const { assert!(size_of::<T>() == size_of::<usize>()) };
        // SAFETY: the name is null-terminated; the caller guarantees the type, which has the size of a pointer.
        unsafe { GetProcAddress(library, name).map(|f| std::mem::transmute_copy(&f)) }
    }
    let platform = library(w!("mfplat.dll"))?;
    let files = library(w!("mfreadwrite.dll"))?;
    // SAFETY: the types in `Functions` follow mfapi.h, mfidl.h and mfreadwrite.h.
    unsafe {
        Some(Functions {
            startup: find(platform, s!("MFStartup"))?,
            shutdown: find(platform, s!("MFShutdown"))?,
            create_attributes: find(platform, s!("MFCreateAttributes"))?,
            create_media_type: find(platform, s!("MFCreateMediaType"))?,
            create_memory_buffer: find(platform, s!("MFCreateMemoryBuffer"))?,
            create_sample: find(platform, s!("MFCreateSample"))?,
            create_device_manager: find(platform, s!("MFCreateDXGIDeviceManager"))?,
            create_allocator: find(platform, s!("MFCreateVideoSampleAllocatorEx"))?,
            enumerate: find(platform, s!("MFTEnum2"))?,
            create_sink_writer: find(files, s!("MFCreateSinkWriterFromURL"))?,
        })
    }
}

/// Media Foundation, running as long as the value lives.
pub(crate) struct Media(&'static Functions);

fn create<T: Interface>(call: impl FnOnce(*mut *mut c_void) -> HRESULT) -> Result<T> {
    let mut object = std::ptr::null_mut();
    call(&mut object).ok()?;
    if object.is_null() {
        return Err(windows::Win32::Foundation::E_POINTER.into());
    }
    // SAFETY: the function succeeded and returned an owned reference of this interface.
    Ok(unsafe { T::from_raw(object) })
}

impl Media {
    /// `None` when this Windows has no media components.
    pub fn start() -> Option<Result<Self>> {
        static FUNCTIONS: OnceLock<Option<Functions>> = OnceLock::new();
        let functions = FUNCTIONS.get_or_init(load).as_ref()?;
        // SAFETY: balanced by the shutdown on drop.
        Some(unsafe { (functions.startup)(MF_VERSION, MFSTARTUP_LITE) }.ok().map(|()| Self(functions)))
    }

    pub fn attributes(&self) -> Result<IMFAttributes> {
        // SAFETY: `out` receives the object.
        create(|out| unsafe { (self.0.create_attributes)(out, 4) })
    }

    pub fn media_type(&self, major: &GUID, subtype: &GUID) -> Result<IMFMediaType> {
        // SAFETY: `out` receives the object.
        let media_type: IMFMediaType = create(|out| unsafe { (self.0.create_media_type)(out) })?;
        // SAFETY: plain calls on a valid object.
        unsafe {
            media_type.SetGUID(&MF_MT_MAJOR_TYPE, major)?;
            media_type.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        }
        Ok(media_type)
    }

    pub fn video_type(&self, subtype: &GUID, format: &VideoFormat) -> Result<IMFMediaType> {
        let media_type = self.media_type(&MFMediaType_Video, subtype)?;
        let pair = |high: u32, low: u32| (u64::from(high) << 32) | u64::from(low);
        // SAFETY: plain calls on a valid object.
        unsafe {
            media_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            media_type.SetUINT64(&MF_MT_FRAME_SIZE, pair(format.width as u32, format.height as u32))?;
            media_type.SetUINT64(&MF_MT_FRAME_RATE, pair(format.frame_rate.per_second(), 1))?;
            media_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
            // Without these, players guess the colors from the size and show small videos slightly off.
            media_type.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
            media_type.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
            media_type.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
            media_type.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        }
        Ok(media_type)
    }

    pub fn sample(&self) -> Result<IMFSample> {
        // SAFETY: `out` receives the object.
        create(|out| unsafe { (self.0.create_sample)(out) })
    }

    pub fn buffer(&self, bytes: u32) -> Result<IMFMediaBuffer> {
        // SAFETY: `out` receives the object.
        create(|out| unsafe { (self.0.create_memory_buffer)(bytes, out) })
    }

    pub fn device_manager(&self) -> Result<(IMFDXGIDeviceManager, u32)> {
        let mut token = 0;
        // SAFETY: both outputs are valid.
        let manager = create(|out| unsafe { (self.0.create_device_manager)(&mut token, out) })?;
        Ok((manager, token))
    }

    pub fn allocator(&self) -> Result<IMFVideoSampleAllocatorEx> {
        // SAFETY: the identifier belongs to the type that `create` returns.
        create(|out| unsafe { (self.0.create_allocator)(&IMFVideoSampleAllocatorEx::IID, out) })
    }

    /// The H.264 encoders that take NV12 pictures, best first.
    pub fn encoders(&self, flags: MFT_ENUM_FLAG, attributes: Option<&IMFAttributes>) -> Result<Vec<IMFActivate>> {
        let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
        let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
        let (mut list, mut count) = (std::ptr::null_mut(), 0);
        // SAFETY: on success `list` is an array of `count` owned references, which are moved out before it is freed.
        unsafe {
            (self.0.enumerate)(
                MFT_CATEGORY_VIDEO_ENCODER,
                flags.0 as u32,
                &input,
                &output,
                attributes.map_or(std::ptr::null_mut(), Interface::as_raw),
                &mut list,
                &mut count,
            )
            .ok()?;
            let encoders = (0..count as usize)
                .filter_map(|i| Some(*list.add(i)).filter(|p| !p.is_null()))
                .map(|p| IMFActivate::from_raw(p))
                .collect();
            CoTaskMemFree(Some(list as *const c_void));
            Ok(encoders)
        }
    }

    pub fn sink_writer(&self, path: PCWSTR, attributes: &IMFAttributes) -> Result<IMFSinkWriter> {
        // SAFETY: the path is null-terminated and the attributes are valid during the call.
        create(|out| unsafe { (self.0.create_sink_writer)(path, std::ptr::null_mut(), attributes.as_raw(), out) })
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        // SAFETY: balances the startup.
        let _ = unsafe { (self.0.shutdown)() };
    }
}

/// Moves a COM object of Media Foundation or Direct3D to another thread.
pub(crate) struct Portable<T>(pub T);

// SAFETY: only used for objects of Media Foundation and of a multithread-protected Direct3D device. Both are
// free-threaded, and all threads of the recorder are in the multithreaded apartment.
unsafe impl<T> Send for Portable<T> {}
