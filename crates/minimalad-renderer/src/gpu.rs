//! The Direct3D / Direct2D device all visible windows share.

use std::cell::RefCell;
use std::mem::ManuallyDrop;
use std::rc::{Rc, Weak};
use std::sync::{Mutex, PoisonError};
use std::thread::JoinHandle;

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::{DCompositionCreateDevice, IDCompositionDevice};
use windows::Win32::Graphics::Dxgi::{IDXGIAdapter, IDXGIDevice1, IDXGIDevice3, IDXGIFactory2};
use windows::core::{Interface, Result};

/// `warp` forces software rendering, for tests and for PCs with a broken driver.
pub const RENDERER_VARIABLE: &str = "MINIMALAD_RENDERER";

pub struct Gpu {
    pub d3d: ID3D11Device,
    pub(crate) dxgi: IDXGIDevice1,
    pub(crate) factory: IDXGIFactory2,
    pub(crate) d2d: ID2D1Device,
    /// Needed for windows with see-through parts. Missing when desktop composition refuses it.
    pub(crate) composition: Option<IDCompositionDevice>,
    pub hardware: bool,
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn RtlDllShutdownInProgress() -> u8;
}

/// Released with its thread, but not while the process ends: Windows has already ended the worker threads of the device
/// that Direct2D keeps for software windows, and releasing that device then crashes. The process frees it anyway.
struct ThreadFactory(ManuallyDrop<ID2D1Factory1>);

impl Drop for ThreadFactory {
    fn drop(&mut self) {
        // SAFETY: the function takes nothing. The factory is dropped only here, once.
        unsafe {
            if RtlDllShutdownInProgress() == 0 {
                ManuallyDrop::drop(&mut self.0);
            }
        }
    }
}

thread_local! {
    static FACTORY: RefCell<Option<ThreadFactory>> = const { RefCell::new(None) };
    static SHARED: RefCell<Weak<Gpu>> = const { RefCell::new(Weak::new()) };
}

/// The Direct2D factory of this thread. It holds no device and stays small.
pub fn d2d_factory() -> Result<ID2D1Factory1> {
    FACTORY.with_borrow_mut(|slot| {
        if let Some(factory) = slot {
            return Ok((*factory.0).clone());
        }
        // SAFETY: a single-threaded factory that never leaves this thread.
        let factory: ID2D1Factory1 = unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }?;
        *slot = Some(ThreadFactory(ManuallyDrop::new(factory.clone())));
        Ok(factory)
    })
}

impl Gpu {
    /// The device in use, or a new one. It is released with the last window that holds it.
    pub fn shared() -> Result<Rc<Self>> {
        if let Some(gpu) = SHARED.with_borrow(Weak::upgrade)
            && !gpu.is_lost()
        {
            return Ok(gpu);
        }
        let gpu = Rc::new(Self::create()?);
        SHARED.set(Rc::downgrade(&gpu));
        Ok(gpu)
    }

    /// Starts to create the device on another thread. Drivers take several hundred milliseconds to load, which is
    /// most of the time until the first window appears. Call [`Gpu::end_preparation`] before the process ends.
    pub fn prepare() {
        let mut prepared = PREPARED.lock().unwrap_or_else(PoisonError::into_inner);
        if prepared.is_none() {
            let thread = std::thread::Builder::new().name("graphics-start".into());
            *prepared = thread.spawn(|| create_best().map(Prepared)).ok();
        }
    }

    /// Waits for a device that nobody asked for. A process must not end while a driver is loading.
    pub fn end_preparation() {
        drop(take_prepared());
    }

    fn create() -> Result<Self> {
        let Prepared((d3d, hardware)) = match take_prepared() {
            Some(device) => device,
            None => Prepared(create_best()?),
        };
        let dxgi: IDXGIDevice1 = d3d.cast()?;
        // SAFETY: plain COM calls on live objects.
        unsafe {
            // One queued frame keeps the picture close to the input.
            dxgi.SetMaximumFrameLatency(1)?;
            let factory = dxgi.GetAdapter()?.GetParent()?;
            let d2d = d2d_factory()?.CreateDevice(&dxgi)?;
            let composition = DCompositionCreateDevice(&dxgi).ok();
            Ok(Self { d3d, dxgi, factory, d2d, composition, hardware })
        }
    }

    /// True after a driver update, a crash of the driver, or when the graphics card was removed.
    pub fn is_lost(&self) -> bool {
        // SAFETY: only reads the state of a live device.
        unsafe { self.d3d.GetDeviceRemovedReason() }.is_err()
    }

    /// Gives memory back that the driver keeps for speed.
    pub fn trim(&self) {
        if let Ok(device) = self.dxgi.cast::<IDXGIDevice3>() {
            // SAFETY: allowed at any time between frames.
            unsafe { device.Trim() };
        }
    }
}

impl Drop for Gpu {
    /// Without this, drivers keep the buffers of big pictures in the process, also after the device is gone.
    fn drop(&mut self) {
        self.trim();
    }
}

/// A device on its way to the thread that will use it.
struct Prepared((ID3D11Device, bool));

// SAFETY: Direct3D 11 devices are free-threaded, unless they are created with a flag that is not used here.
unsafe impl Send for Prepared {}

static PREPARED: Mutex<Option<JoinHandle<Result<Prepared>>>> = Mutex::new(None);

fn take_prepared() -> Option<Prepared> {
    let thread = PREPARED.lock().unwrap_or_else(PoisonError::into_inner).take();
    thread?.join().ok()?.ok()
}

/// The device, and whether it is hardware.
fn create_best() -> Result<(ID3D11Device, bool)> {
    let software_only = std::env::var(RENDERER_VARIABLE).is_ok_and(|v| v.eq_ignore_ascii_case("warp"));
    if !software_only && let Ok(device) = create_device(D3D_DRIVER_TYPE_HARDWARE) {
        return Ok((device, true));
    }
    Ok((create_device(D3D_DRIVER_TYPE_WARP)?, false))
}

fn create_device(kind: D3D_DRIVER_TYPE) -> Result<ID3D11Device> {
    // A user interface needs no worker threads in the driver, and they cost memory.
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS;
    let levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0];
    let mut device = None;
    // SAFETY: the out pointer is valid and no software module is passed.
    unsafe {
        D3D11CreateDevice(
            None::<&IDXGIAdapter>,
            kind,
            HMODULE::default(),
            flags,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?;
    }
    device.ok_or_else(windows::core::Error::from_thread)
}
