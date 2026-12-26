//! Brings the picture of the screen to the graphics card. Desktop Duplication does it without a detour through
//! memory; GDI replaces it where it is not available, for example when the area lies on monitors of two graphics cards.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{E_ACCESSDENIED, LUID, RECT};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::{BitBlt, GetDC, ReleaseDC, SRCCOPY};
use windows::core::{Interface, Result};

use crate::cursor::Surface;
use crate::geometry::PixelRect;
use crate::gpu::{Compositor, Turn};

/// The screen cannot be copied while it is locked or a program asks for administrator rights.
const RETRY_TIME: Duration = Duration::from_millis(250);

struct FoundOutput {
    adapter: IDXGIAdapter1,
    luid: LUID,
    output: IDXGIOutput,
    bounds: PixelRect,
}

fn outputs_of(area: PixelRect) -> Result<Vec<FoundOutput>> {
    let mut found = Vec::new();
    // SAFETY: plain calls on valid objects; the loops end with the first index that does not exist.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        for a in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(a) else { break };
            let Ok(description) = adapter.GetDesc1() else { continue };
            for o in 0.. {
                let Ok(output) = adapter.EnumOutputs(o) else { break };
                let Ok(desc) = output.GetDesc() else { continue };
                let RECT { left, top, right, bottom } = desc.DesktopCoordinates;
                let bounds = PixelRect::new(left, top, right - left, bottom - top);
                if desc.AttachedToDesktop.as_bool() && !bounds.intersect(&area).is_empty() {
                    found.push(FoundOutput { adapter: adapter.clone(), luid: description.AdapterLuid, output, bounds });
                }
            }
        }
    }
    Ok(found)
}

fn same(a: LUID, b: LUID) -> bool {
    a.LowPart == b.LowPart && a.HighPart == b.HighPart
}

/// The graphics card that shows the largest part of the area.
pub(crate) fn adapter_of(area: PixelRect) -> Option<(IDXGIAdapter1, LUID)> {
    let part = |o: &FoundOutput| {
        let common = o.bounds.intersect(&area);
        i64::from(common.width) * i64::from(common.height)
    };
    outputs_of(area).ok()?.into_iter().max_by_key(part).map(|o| (o.adapter, o.luid))
}

struct Duplicate {
    duplication: IDXGIOutputDuplication,
    /// The recorded part, relative to the monitor, and where it appears in the recording.
    from: PixelRect,
    to: (i32, i32),
    turn: Turn,
    is_first: bool,
}

struct Duplication {
    device: ID3D11Device,
    luid: LUID,
    area: PixelRect,
    outputs: Vec<Duplicate>,
    /// Set while the screen cannot be read; the last picture then stays.
    retry_at: Option<Instant>,
}

impl Duplication {
    fn open(&mut self) -> Result<()> {
        // Only one duplicate of a monitor can exist in a process.
        self.outputs.clear();
        for found in outputs_of(self.area)? {
            if !same(found.luid, self.luid) {
                return Err(DXGI_ERROR_UNSUPPORTED.into());
            }
            // SAFETY: plain calls on valid objects.
            let duplication = unsafe {
                match found.output.cast::<IDXGIOutput5>() {
                    // Asks for normal colors, also from an HDR monitor.
                    Ok(output) => output.DuplicateOutput1(&self.device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM])?,
                    Err(_) => found.output.cast::<IDXGIOutput1>()?.DuplicateOutput(&self.device)?,
                }
            };
            // SAFETY: plain call.
            let rotation = unsafe { duplication.GetDesc() }.Rotation;
            let part = found.bounds.intersect(&self.area);
            self.outputs.push(Duplicate {
                duplication,
                from: part.moved(-found.bounds.x, -found.bounds.y),
                to: (part.x - self.area.x, part.y - self.area.y),
                turn: Turn::new(rotation, found.bounds.width, found.bounds.height),
                is_first: true,
            });
        }
        if self.outputs.is_empty() { Err(DXGI_ERROR_NOT_FOUND.into()) } else { Ok(()) }
    }

    fn capture(&mut self, compositor: &mut Compositor, wait: u32) -> Result<bool> {
        if let Some(time) = self.retry_at {
            if Instant::now() < time {
                return Ok(false);
            }
            if self.open().is_err() {
                self.outputs.clear();
                self.retry_at = Some(Instant::now() + RETRY_TIME);
                return Ok(false);
            }
            self.retry_at = None;
        }
        let mut changed = false;
        let mut lost = false;
        for output in &mut self.outputs {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            // SAFETY: the outputs are valid; an acquired frame is released before the next one.
            match unsafe { output.duplication.AcquireNextFrame(wait, &mut info, &mut resource) } {
                Ok(()) => {
                    let mut result = Ok(());
                    // Without a new picture, only the pointer has moved.
                    if (info.LastPresentTime != 0 || output.is_first)
                        && let Some(texture) = resource.and_then(|r| r.cast::<ID3D11Texture2D>().ok())
                    {
                        result = compositor.copy_screen(&texture, output.turn, output.from, output.to);
                        output.is_first = info.LastPresentTime == 0;
                        changed = true;
                    }
                    // SAFETY: the frame was acquired above.
                    lost |= unsafe { output.duplication.ReleaseFrame() }.is_err();
                    result?;
                }
                Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT => {}
                // The mode of the screen changed, it is locked, or a program uses it alone.
                Err(_) => lost = true,
            }
        }
        if lost {
            self.outputs.clear();
            self.retry_at = Some(Instant::now());
        }
        Ok(changed)
    }
}

struct Gdi {
    area: PixelRect,
    surface: Surface,
}

impl Gdi {
    fn capture(&mut self, compositor: &mut Compositor) -> bool {
        // SAFETY: the screen's context is released once, and the surface has the size of the area.
        let copied = unsafe {
            let desktop = GetDC(None);
            if desktop.is_invalid() {
                return false;
            }
            let (a, target) = (self.area, self.surface.dc());
            let copied = BitBlt(target, 0, 0, a.width, a.height, Some(desktop), a.x, a.y, SRCCOPY).is_ok();
            ReleaseDC(None, desktop);
            copied
        };
        if copied {
            compositor.set_screen(self.surface.pixels());
        }
        copied
    }
}

enum Kind {
    Duplication(Duplication),
    Gdi(Gdi),
}

pub(crate) struct ScreenSource(Kind);

impl ScreenSource {
    /// `luid` is the graphics card of `device`; `None` if there is none.
    pub fn open(device: &ID3D11Device, luid: Option<LUID>, area: PixelRect) -> Result<Self> {
        if let Some(luid) = luid {
            let mut duplication =
                Duplication { device: device.clone(), luid, area, outputs: Vec::new(), retry_at: None };
            match duplication.open() {
                Ok(()) => return Ok(Self(Kind::Duplication(duplication))),
                // The screen is locked; that ends.
                Err(error) if error.code() == E_ACCESSDENIED => {
                    duplication.outputs.clear();
                    duplication.retry_at = Some(Instant::now() + RETRY_TIME);
                    return Ok(Self(Kind::Duplication(duplication)));
                }
                Err(_) => {}
            }
        }
        Self::open_gdi(area)
    }

    pub fn open_gdi(area: PixelRect) -> Result<Self> {
        Ok(Self(Kind::Gdi(Gdi { area, surface: Surface::new(area.width, area.height)? })))
    }

    /// Waits a moment for the first picture, which Windows delivers right after the start.
    pub fn wait_for_first(&mut self, compositor: &mut Compositor) -> Result<()> {
        let end = Instant::now() + Duration::from_millis(500);
        while !self.capture_with(compositor, 50)? && Instant::now() < end {
            if matches!(&self.0, Kind::Duplication(d) if d.retry_at.is_none()) {
                continue;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }

    /// Updates the screen of the compositor. False when nothing has changed or the screen cannot be read.
    pub fn capture(&mut self, compositor: &mut Compositor) -> Result<bool> {
        self.capture_with(compositor, 0)
    }

    fn capture_with(&mut self, compositor: &mut Compositor, wait: u32) -> Result<bool> {
        match &mut self.0 {
            Kind::Duplication(duplication) => duplication.capture(compositor, wait),
            Kind::Gdi(gdi) => Ok(gdi.capture(compositor)),
        }
    }

    pub fn name(&self) -> &'static str {
        match self.0 {
            Kind::Duplication(_) => "Desktop Duplication",
            Kind::Gdi(_) => "GDI",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::create_device;
    use crate::video_format::{FrameRate, VideoFormat};

    /// Needs a monitor; on a PC without one there is nothing to test.
    fn with_screen(test: impl FnOnce(ID3D11Device, LUID, PixelRect, Compositor)) {
        let _pixels = crate::monitors::PhysicalPixels::new();
        let Some(monitor) = crate::monitors().first().copied() else { return println!("skipped: no monitor") };
        let area = PixelRect { width: 320, height: 200, ..monitor.bounds };
        let Some((adapter, luid)) = adapter_of(area) else { return println!("skipped: no graphics card") };
        let (device, context) = create_device(Some(&adapter)).unwrap();
        let format = VideoFormat::for_area(320, 200, FrameRate::Fps30).unwrap();
        let compositor = Compositor::new(&device, &context, (320, 200), format).unwrap();
        test(device, luid, area, compositor);
    }

    #[test]
    fn reads_the_screen_again_after_it_was_lost() {
        with_screen(|device, luid, area, mut compositor| {
            let mut duplication = Duplication { device, luid, area, outputs: Vec::new(), retry_at: None };
            if let Err(error) = duplication.open() {
                return println!("skipped: {error}");
            }
            let mut source = ScreenSource(Kind::Duplication(duplication));
            source.wait_for_first(&mut compositor).unwrap();
            let Kind::Duplication(duplication) = &mut source.0 else { unreachable!() };
            // As after a change of the screen mode.
            duplication.outputs.clear();
            duplication.retry_at = Some(Instant::now() + Duration::from_secs(60));
            assert!(!duplication.capture(&mut compositor, 0).unwrap());
            assert!(duplication.outputs.is_empty());
            duplication.retry_at = Some(Instant::now());
            assert!(duplication.capture(&mut compositor, 500).unwrap());
            assert!(!duplication.outputs.is_empty() && duplication.retry_at.is_none());
        });
    }

    #[test]
    fn gdi_replaces_the_duplication() {
        with_screen(|_, _, area, mut compositor| {
            let mut source = ScreenSource::open_gdi(area).unwrap();
            assert_eq!("GDI", source.name());
            assert!(source.capture(&mut compositor).unwrap());
        });
    }
}
