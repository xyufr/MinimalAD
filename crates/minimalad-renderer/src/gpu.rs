//! The Direct3D / Direct2D device all visible windows share.

use std::cell::RefCell;
use std::mem::ManuallyDrop;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::{DCompositionCreateDevice, IDCompositionDevice};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIDevice1, IDXGIDevice3, IDXGIFactory2};
use windows::core::{Error, HRESULT, Interface, Result};

/// `warp` forces software rendering, for tests and for PCs with a broken driver. `stuck` acts like a driver that does
/// not finish loading. Any other text chooses the graphics card whose name contains it, for PCs with several.
pub const RENDERER_VARIABLE: &str = "MINIMALAD_RENDERER";
/// A driver that takes longer is not waited for: the windows are drawn by the CPU until the program ends.
pub const DRIVER_LIMIT: Duration = Duration::from_secs(5);
const E_PENDING: HRESULT = HRESULT(0x8000_000A_u32 as i32);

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
    ///
    /// Drivers can take seconds to load, or never finish. That happens on another thread, and this fails with
    /// `E_PENDING` instead of waiting for it. Ask [`Gpu::is_ready`] before.
    pub fn shared() -> Result<Rc<Self>> {
        if let Some(gpu) = Self::current() {
            return Ok(gpu);
        }
        let gpu = Rc::new(Self::create()?);
        SHARED.set(Rc::downgrade(&gpu));
        Ok(gpu)
    }

    fn current() -> Option<Rc<Self>> {
        SHARED.with_borrow(Weak::upgrade).filter(|gpu| !gpu.is_lost())
    }

    /// Starts to create the device on another thread, unless that happens already. Call [`Gpu::end_preparation`]
    /// before the process ends.
    pub fn prepare() {
        preparation().get_or_insert_with(Preparation::start);
    }

    /// Whether [`Gpu::shared`] has an answer now. If not, the device is being created.
    pub fn is_ready() -> bool {
        Self::wait_until_ready(Duration::ZERO)
    }

    /// The same, but gives the device this much time. Only for moments that nobody notices.
    pub fn wait_until_ready(time: Duration) -> bool {
        Self::current().is_some() || preparation().get_or_insert_with(Preparation::start).wait(time)
    }

    /// Gives drivers that are still loading a moment to finish. False when one does not: then the process must not
    /// end in the usual way, which would wait for it.
    pub fn end_preparation() -> bool {
        let end = Instant::now() + Duration::from_secs(3);
        while LOADING.load(SeqCst) > 0 {
            if Instant::now() > end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        preparation().take();
        true
    }

    fn create() -> Result<Self> {
        let mut slot = preparation();
        if !slot.get_or_insert_with(Preparation::start).wait(Duration::ZERO) {
            return Err(E_PENDING.into());
        }
        let result = slot.take().and_then(|p| p.result);
        drop(slot);
        let Prepared((d3d, hardware)) = result.unwrap_or_else(|| Err(E_PENDING.into()))?;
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

type Reporter = fn(&str);
static REPORTER: OnceLock<Reporter> = OnceLock::new();

/// Hears about slow and broken drivers, on any thread. For the log.
pub fn set_reporter(reporter: Reporter) {
    let _ = REPORTER.set(reporter);
}

fn report(text: &str) {
    if let Some(reporter) = REPORTER.get() {
        reporter(text);
    }
}

/// The device that is being created, or that nobody has taken yet.
struct Preparation {
    results: Receiver<Result<Prepared>>,
    sender: Sender<Result<Prepared>>,
    begun: Instant,
    /// Threads that have not answered.
    running: u32,
    /// The driver took too long, and a device without it was asked for.
    replaced: bool,
    result: Option<Result<Prepared>>,
}

static PREPARATION: Mutex<Option<Preparation>> = Mutex::new(None);
/// Threads inside a driver.
static LOADING: AtomicUsize = AtomicUsize::new(0);
/// A driver did not finish in time. It is not tried again.
static GAVE_UP: AtomicBool = AtomicBool::new(false);

fn preparation() -> MutexGuard<'static, Option<Preparation>> {
    PREPARATION.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Preparation {
    fn start() -> Self {
        let (sender, results) = channel();
        let mut new = Self { results, sender, begun: Instant::now(), running: 0, replaced: false, result: None };
        new.spawn(GAVE_UP.load(SeqCst));
        new
    }

    fn spawn(&mut self, software_only: bool) {
        let sender = self.sender.clone();
        LOADING.fetch_add(1, SeqCst);
        let thread = std::thread::Builder::new().name("graphics-start".into()).spawn(move || {
            let begun = Instant::now();
            let device = create_best(software_only);
            let name = match &device {
                Ok((device, _)) => name_of(device).unwrap_or_default(),
                Err(error) => format!("none, {error}"),
            };
            report(&format!("graphics device: {name}, after {} ms", begun.elapsed().as_millis()));
            // Nobody listens when it came too late. The device is released here then.
            drop(sender.send(device.map(Prepared)));
            LOADING.fetch_sub(1, SeqCst);
        });
        match thread {
            Ok(_) => self.running += 1,
            Err(_) => {
                LOADING.fetch_sub(1, SeqCst);
                if self.running == 0 {
                    self.result = Some(Err(Error::from_thread()));
                }
            }
        }
    }

    /// True when there is a result, also a failure.
    fn wait(&mut self, time: Duration) -> bool {
        let end = Instant::now() + time;
        while self.result.is_none() {
            if !self.replaced && self.begun.elapsed() >= DRIVER_LIMIT {
                report("the graphics driver does not answer; the windows are drawn without it");
                GAVE_UP.store(true, SeqCst);
                self.replaced = true;
                self.spawn(true);
                continue;
            }
            match self.results.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(result) => {
                    self.running -= 1;
                    // Another thread may still have a device.
                    if result.is_ok() || self.running == 0 {
                        self.result = Some(result);
                    }
                }
                Err(RecvTimeoutError::Timeout) => return false,
                Err(RecvTimeoutError::Disconnected) => self.result = Some(Err(Error::from_thread())),
            }
        }
        true
    }
}

/// The device, and whether it is hardware.
fn create_best(software_only: bool) -> Result<(ID3D11Device, bool)> {
    let wanted = std::env::var(RENDERER_VARIABLE).unwrap_or_default();
    if !software_only && wanted.eq_ignore_ascii_case("stuck") {
        std::thread::sleep(Duration::from_secs(3600));
    }
    if !software_only
        && !wanted.eq_ignore_ascii_case("warp")
        && let Ok(device) = match adapter_named(&wanted) {
            Some(adapter) => create_device(Some(&adapter), D3D_DRIVER_TYPE_UNKNOWN),
            None => create_device(None, D3D_DRIVER_TYPE_HARDWARE),
        }
    {
        return Ok((device, true));
    }
    Ok((create_device(None, D3D_DRIVER_TYPE_WARP)?, false))
}

fn description(adapter: &IDXGIAdapter) -> Result<String> {
    // SAFETY: a live adapter.
    let name = unsafe { adapter.GetDesc() }?.Description;
    Ok(String::from_utf16_lossy(name.split(|c| *c == 0).next().unwrap_or_default()))
}

fn name_of(device: &ID3D11Device) -> Result<String> {
    // SAFETY: a live device.
    description(&unsafe { device.cast::<IDXGIDevice1>()?.GetAdapter() }?)
}

fn adapter_named(part: &str) -> Option<IDXGIAdapter> {
    if part.is_empty() {
        return None;
    }
    let part = part.to_lowercase();
    // SAFETY: plain COM calls on live objects. The list ends with an error.
    unsafe {
        let factory: IDXGIFactory2 = CreateDXGIFactory1().ok()?;
        (0..16)
            .map_while(|index| factory.EnumAdapters(index).ok())
            .find(|adapter| description(adapter).is_ok_and(|name| name.to_lowercase().contains(&part)))
    }
}

fn create_device(adapter: Option<&IDXGIAdapter>, kind: D3D_DRIVER_TYPE) -> Result<ID3D11Device> {
    // A user interface needs no worker threads in the driver, and they cost memory.
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS;
    let levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0];
    let mut device = None;
    // SAFETY: the out pointer is valid and no software module is passed.
    unsafe {
        D3D11CreateDevice(
            adapter,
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

#[cfg(test)]
mod tests {
    use super::*;

    /// One test, because the variable and the preparation belong to the process.
    #[test]
    fn a_stuck_driver_is_replaced_and_never_waited_for() {
        // SAFETY: on Windows changing the environment is safe at any time.
        unsafe { std::env::set_var(RENDERER_VARIABLE, "stuck") };
        let begun = Instant::now();
        assert!(!Gpu::is_ready());
        assert_eq!(Gpu::shared().err().map(|e| e.code()), Some(E_PENDING));
        assert!(begun.elapsed() < Duration::from_secs(1), "asking must not wait for the driver");

        while !Gpu::wait_until_ready(Duration::from_millis(50)) {
            assert!(begun.elapsed() < DRIVER_LIMIT * 4, "there has to be a device without the driver");
        }
        assert!(begun.elapsed() >= DRIVER_LIMIT);
        let gpu = Gpu::shared().unwrap();
        assert!(!gpu.hardware);
        assert!(Rc::ptr_eq(&gpu, &Gpu::shared().unwrap()));

        // From now on the driver is left alone.
        drop(gpu);
        let again = Instant::now();
        assert!(Gpu::wait_until_ready(DRIVER_LIMIT) && !Gpu::shared().unwrap().hardware);
        assert!(again.elapsed() < DRIVER_LIMIT);
        assert!(!Gpu::end_preparation(), "the first thread is still inside the driver");
    }
}
