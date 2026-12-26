//! Screen capture with DXGI Desktop Duplication. Reads the pixels Windows composed, also those of an HDR monitor.
//! Every Direct3D object is released before the functions return.

use std::time::{Duration, Instant};

use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

use crate::bitmap::{self, Bitmap, OPAQUE};
use crate::error::{CaptureError, Result};
use crate::geometry::PixelRect;
use crate::screen::{PhysicalPixels, to_rect};

/// How long a monitor may take to deliver its first picture.
const FIRST_FRAME: Duration = Duration::from_millis(300);

/// A monitor with the graphics card it is connected to.
struct Output {
    adapter: IDXGIAdapter1,
    output: IDXGIOutput,
    desc: DXGI_OUTPUT_DESC,
}

fn outputs(area: PixelRect) -> Result<Vec<Output>> {
    // SAFETY: plain COM calls; the enumerations end with an error.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut all = Vec::new();
        for adapter in (0..).map_while(|i| factory.EnumAdapters1(i).ok()) {
            for output in (0..).map_while(|i| adapter.EnumOutputs(i).ok()) {
                let desc = output.GetDesc()?;
                if desc.AttachedToDesktop.as_bool() && !to_rect(desc.DesktopCoordinates).intersect(area).is_empty() {
                    all.push(Output { adapter: adapter.clone(), output, desc });
                }
            }
        }
        Ok(all)
    }
}

/// True when a monitor in this area is in HDR mode.
pub fn has_hdr(area: PixelRect) -> bool {
    let _pixels = PhysicalPixels::enter();
    outputs(area).is_ok_and(|all| {
        all.iter().any(|o| {
            // SAFETY: plain COM call.
            let desc = o.output.cast::<IDXGIOutput6>().and_then(|o| unsafe { o.GetDesc1() });
            desc.is_ok_and(|d| d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020)
        })
    })
}

/// Captures a part of the screen. Parts without a monitor stay black. Fails when a monitor cannot be captured this way,
/// for example with an unsupported driver or when nothing arrives in time; GDI still works then.
pub fn capture(area: PixelRect) -> Result<Bitmap> {
    // DuplicateOutput1 refuses threads that are not aware of the DPI of each monitor.
    let _pixels = PhysicalPixels::enter();
    let mut target =
        Target { pixels: bitmap::allocate(area.width.max(0) as usize, area.height.max(0) as usize)?, area };
    let all = outputs(area)?;
    if all.is_empty() {
        return Err(not_found());
    }
    let mut device: Option<(Vec<u16>, ID3D11Device, ID3D11DeviceContext)> = None;
    for output in &all {
        // SAFETY: plain COM call.
        let id = unsafe { output.adapter.GetDesc1()? }.AdapterLuid;
        let id: Vec<u16> = vec![id.LowPart as u16, (id.LowPart >> 16) as u16, id.HighPart as u16];
        // A picture can only be read with a device on the card of its monitor.
        if device.as_ref().is_none_or(|(of, ..)| *of != id) {
            let (new, context) = create_device(&output.adapter)?;
            device = Some((id, new, context));
        }
        if let Some((_, device, context)) = &device {
            copy_output(output, device, context, &mut target)?;
        }
    }
    Bitmap::new(area.width as usize, area.height as usize, target.pixels)
}

fn not_found() -> CaptureError {
    windows::core::Error::from_hresult(DXGI_ERROR_NOT_FOUND).into()
}

fn create_device(adapter: &IDXGIAdapter1) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let (mut device, mut context) = (None, None);
    // SAFETY: the outputs are valid for the call. An explicit adapter requires the unknown driver type.
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            Default::default(),
            D3D11_CREATE_DEVICE_SINGLETHREADED | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    device.zip(context).ok_or_else(not_found)
}

/// Releases the acquired picture before the duplication itself goes away.
struct Frame<'a>(&'a IDXGIOutputDuplication, ID3D11Texture2D);

impl Drop for Frame<'_> {
    fn drop(&mut self) {
        // SAFETY: exactly one picture is held.
        let _ = unsafe { self.0.ReleaseFrame() };
    }
}

fn acquire(duplication: &IDXGIOutputDuplication) -> Result<Frame<'_>> {
    let start = Instant::now();
    loop {
        let (mut info, mut resource) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
        // SAFETY: both outputs are valid; the picture is released by `Frame`.
        let acquired = unsafe { duplication.AcquireNextFrame(100, &mut info, &mut resource) };
        match (acquired, resource) {
            (Ok(()), Some(resource)) => {
                let frame = Frame(duplication, resource.cast()?);
                // Without a present time only the pointer changed, and the picture can still be empty.
                if info.LastPresentTime != 0 {
                    return Ok(frame);
                }
            }
            (Err(e), _) if e.code() != DXGI_ERROR_WAIT_TIMEOUT => return Err(e.into()),
            _ => {}
        }
        if start.elapsed() > FIRST_FRAME {
            return Err(windows::core::Error::from_hresult(DXGI_ERROR_WAIT_TIMEOUT).into());
        }
    }
}

fn copy_output(
    output: &Output,
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    target: &mut Target,
) -> Result<()> {
    let formats = [DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT];
    // SAFETY: COM calls with valid arguments. The mapped rows are read within the size of the texture, and unmapped.
    unsafe {
        let duplication =
            match output.output.cast::<IDXGIOutput5>().and_then(|o| o.DuplicateOutput1(device, 0, &formats)) {
                Ok(duplication) => duplication,
                Err(_) => output.output.cast::<IDXGIOutput1>()?.DuplicateOutput(device)?,
            };
        let frame = acquire(&duplication)?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        frame.1.GetDesc(&mut desc);
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.MiscFlags = 0;
        desc.MipLevels = 1;
        desc.ArraySize = 1;
        let mut staging = None;
        device.CreateTexture2D(&desc, None, Some(&mut staging))?;
        let staging = staging.ok_or(CaptureError::OutOfMemory)?;
        context.CopySubresourceRegion(&staging, 0, 0, 0, 0, &frame.1, 0, None);
        drop(frame);

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let monitor = Monitor {
            bounds: to_rect(output.desc.DesktopCoordinates),
            rotation: output.desc.Rotation,
            width: desc.Width as usize,
            height: desc.Height as usize,
        };
        let row = |y: usize| mapped.pData.cast::<u8>().add(y * mapped.RowPitch as usize);
        let copied = match desc.Format {
            DXGI_FORMAT_B8G8R8A8_UNORM => {
                target.copy(&monitor, |x, y| row(y).cast::<u32>().add(x).read_unaligned() | OPAQUE);
                Ok(())
            }
            DXGI_FORMAT_R16G16B16A16_FLOAT => {
                let table = half_to_srgb(sdr_white(&output.desc.DeviceName).unwrap_or(1.0));
                target.copy(&monitor, |x, y| {
                    let [r, g, b, _] = row(y).cast::<[u16; 4]>().add(x).read_unaligned();
                    let channel = |half: u16| table[half as usize] as u32;
                    OPAQUE | channel(r) << 16 | channel(g) << 8 | channel(b)
                });
                Ok(())
            }
            _ => Err(windows::core::Error::from_hresult(DXGI_ERROR_UNSUPPORTED).into()),
        };
        context.Unmap(&staging, 0);
        copied
    }
}

struct Monitor {
    bounds: PixelRect,
    rotation: DXGI_MODE_ROTATION,
    /// Size of the picture, which is not rotated.
    width: usize,
    height: usize,
}

struct Target {
    pixels: Vec<u32>,
    area: PixelRect,
}

impl Target {
    fn copy(&mut self, monitor: &Monitor, read: impl Fn(usize, usize) -> u32) {
        let part = monitor.bounds.intersect(self.area);
        let stride = self.area.width as usize;
        for y in part.y..part.bottom() {
            let start = (y - self.area.y) as usize * stride + (part.x - self.area.x) as usize;
            let row = &mut self.pixels[start..start + part.width as usize];
            let (left, top) = ((part.x - monitor.bounds.x) as usize, (y - monitor.bounds.y) as usize);
            for (i, pixel) in row.iter_mut().enumerate() {
                let x = left + i;
                let (sx, sy) = match monitor.rotation {
                    DXGI_MODE_ROTATION_ROTATE90 => (top, monitor.height.wrapping_sub(1 + x)),
                    DXGI_MODE_ROTATION_ROTATE180 => {
                        (monitor.width.wrapping_sub(1 + x), monitor.height.wrapping_sub(1 + top))
                    }
                    DXGI_MODE_ROTATION_ROTATE270 => (monitor.width.wrapping_sub(1 + top), x),
                    _ => (x, top),
                };
                // The resolution can change between the calls.
                if sx < monitor.width && sy < monitor.height {
                    *pixel = read(sx, sy);
                }
            }
        }
    }
}

/// Brightness of ordinary white on an HDR monitor, where 1.0 is 80 nits. The user sets it in Windows.
fn sdr_white(device: &[u16; 32]) -> Option<f32> {
    let (mut paths, mut modes) = (0, 0);
    // SAFETY: the counts are those of the buffers, and every packet carries its own size and type.
    unsafe {
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes) != ERROR_SUCCESS {
            return None;
        }
        let mut path_list = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut mode_list = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        let queried = QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut paths,
            path_list.as_mut_ptr(),
            &mut modes,
            mode_list.as_mut_ptr(),
            None,
        );
        if queried != ERROR_SUCCESS {
            return None;
        }
        path_list.iter().take(paths as usize).find_map(|path| {
            let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            name.header.size = size_of_val(&name) as u32;
            name.header.adapterId = path.sourceInfo.adapterId;
            name.header.id = path.sourceInfo.id;
            if DisplayConfigGetDeviceInfo(&mut name.header) != 0 || name.viewGdiDeviceName != *device {
                return None;
            }
            let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL::default();
            white.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL;
            white.header.size = size_of_val(&white) as u32;
            white.header.adapterId = path.targetInfo.adapterId;
            white.header.id = path.targetInfo.id;
            (DisplayConfigGetDeviceInfo(&mut white.header) == 0 && white.SDRWhiteLevel > 0)
                .then_some(white.SDRWhiteLevel as f32 / 1000.0)
        })
    }
}

/// sRGB value for every half-precision number of linear light. Brighter than ordinary white becomes white.
fn half_to_srgb(white: f32) -> Vec<u8> {
    (0..=u16::MAX)
        .map(|half| {
            let linear = (half_to_f32(half) / white).clamp(0.0, 1.0);
            let encoded = if linear <= 0.003_130_8 { linear * 12.92 } else { 1.055 * linear.powf(1.0 / 2.4) - 0.055 };
            // Not a number becomes 0.
            (encoded * 255.0 + 0.5) as u8
        })
        .collect()
}

fn half_to_f32(half: u16) -> f32 {
    let sign = if half & 0x8000 != 0 { -1.0 } else { 1.0 };
    let (exponent, fraction) = ((half >> 10 & 0x1F) as i32, (half & 0x3FF) as f32 / 1024.0);
    sign * match exponent {
        0 => fraction * 2f32.powi(-14),
        31 if fraction == 0.0 => f32::INFINITY,
        31 => f32::NAN,
        _ => (1.0 + fraction) * 2f32.powi(exponent - 15),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_hdr_light_to_srgb() {
        assert_eq!(half_to_f32(0x3C00), 1.0);
        assert_eq!(half_to_f32(0xC000), -2.0);
        assert_eq!(half_to_f32(0x0001), 2f32.powi(-24));
        let table = half_to_srgb(2.5);
        assert_eq!(table[0x4100], 255); // 2.5 is ordinary white.
        assert_eq!(table[0x4900], 255);
        assert_eq!(table[0x7C00], 255);
        assert_eq!(table[0x3C00], 170); // 0.4 of it.
        assert_eq!((table[0], table[0xBC00], table[0x7E00]), (0, 0, 0));
    }

    /// Turning the picture the way the monitor is mounted must give the desktop back.
    #[test]
    fn undoes_rotation_and_clips_to_the_area() {
        let (w, h) = (5usize, 3usize); // The desktop, at a negative position.
        let desktop = |x: usize, y: usize| (y * 10 + x) as u32;
        for rotation in [
            DXGI_MODE_ROTATION_IDENTITY,
            DXGI_MODE_ROTATION_ROTATE90,
            DXGI_MODE_ROTATION_ROTATE180,
            DXGI_MODE_ROTATION_ROTATE270,
        ] {
            let turned = matches!(rotation, DXGI_MODE_ROTATION_ROTATE90 | DXGI_MODE_ROTATION_ROTATE270);
            let (width, height) = if turned { (h, w) } else { (w, h) };
            // From the Windows sample: a picture pixel (x, y) appears here on the desktop.
            let shown = |x: usize, y: usize| match rotation {
                DXGI_MODE_ROTATION_ROTATE90 => (w - 1 - y, x),
                DXGI_MODE_ROTATION_ROTATE180 => (w - 1 - x, h - 1 - y),
                DXGI_MODE_ROTATION_ROTATE270 => (y, h - 1 - x),
                _ => (x, y),
            };
            let monitor = Monitor { bounds: PixelRect::new(-5, 2, 5, 3), rotation, width, height };
            let area = PixelRect::new(-3, 0, 6, 4);
            let mut target = Target { pixels: vec![99; 24], area };
            target.copy(&monitor, |x, y| {
                let (dx, dy) = shown(x, y);
                desktop(dx, dy)
            });
            assert_eq!(target.pixels[..12], [99; 12]);
            assert_eq!(target.pixels[12..], [2, 3, 4, 99, 99, 99, 12, 13, 14, 99, 99, 99], "{rotation:?}");
        }
    }
}
