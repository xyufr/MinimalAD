use crate::geometry::PixelRect;
use minimalad_win32::dwm::{get_extended_frame_bounds, is_window_cloaked};
use minimalad_win32::from_wide;
use std::path::Path;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, GetMonitorInfoW,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetSystemMetrics, IsIconic, IsWindowVisible, IsZoomed,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

#[derive(Debug, Clone)]
pub struct BgraFrame {
    pub origin_x: i32,
    pub origin_y: i32,
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>, // BGRA top-down
}

impl BgraFrame {
    pub fn crop(&self, rect: PixelRect) -> Self {
        let rx = (rect.x - self.origin_x).clamp(0, self.width as i32) as u32;
        let ry = (rect.y - self.origin_y).clamp(0, self.height as i32) as u32;
        let rw = (rect.width.max(0) as u32).min(self.width.saturating_sub(rx));
        let rh = (rect.height.max(0) as u32).min(self.height.saturating_sub(ry));
        let mut out = vec![0u8; (rw * rh * 4) as usize];
        let src_stride = (self.width * 4) as usize;
        let dst_stride = (rw * 4) as usize;
        for y in 0..rh as usize {
            let s0 = (ry as usize + y) * src_stride + rx as usize * 4;
            let d0 = y * dst_stride;
            out[d0..d0 + dst_stride].copy_from_slice(&self.data[s0..s0 + dst_stride]);
        }
        Self {
            origin_x: rect.x,
            origin_y: rect.y,
            width: rw,
            height: rh,
            data: out,
        }
    }

    pub fn pixel_rgb(&self, x: u32, y: u32) -> (u8, u8, u8) {
        if x >= self.width || y >= self.height {
            return (0, 0, 0);
        }
        let off = ((y * self.width + x) * 4) as usize;
        (self.data[off + 2], self.data[off + 1], self.data[off])
    }
}

/// Captures the entire virtual desktop at native physical pixels.
pub fn capture_virtual_desktop() -> Result<BgraFrame, String> {
    let x = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let y = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let w = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }.max(1) as u32;
    let h = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }.max(1) as u32;
    capture_region_bgra(x, y, w, h)
}

/// Captures any physical desktop rectangle into a top-down 32bpp BGRA buffer.
pub fn capture_region_bgra(x: i32, y: i32, width: u32, height: u32) -> Result<BgraFrame, String> {
    let w = width.max(1);
    let h = height.max(1);
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err("GetDC(screen) failed".into());
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let bmp = CreateCompatibleBitmap(screen_dc, w as i32, h as i32);
        let old = SelectObject(mem_dc, bmp.into());
        let blt_ok = BitBlt(
            mem_dc,
            0,
            0,
            w as i32,
            h as i32,
            Some(screen_dc),
            x,
            y,
            SRCCOPY,
        );

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut data = vec![0u8; (w * h * 4) as usize];
        if blt_ok.is_ok() {
            GetDIBits(
                mem_dc,
                bmp,
                0,
                h,
                Some(data.as_mut_ptr() as *mut _),
                &mut bmi,
                DIB_RGB_COLORS,
            );
            // Ensure opaque alpha
            for chunk in data.as_chunks_mut::<4>().0 {
                chunk[3] = 255;
            }
        }
        SelectObject(mem_dc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(None, screen_dc);

        if blt_ok.is_err() {
            return Err("BitBlt failed".into());
        }
        Ok(BgraFrame {
            origin_x: x,
            origin_y: y,
            width: w,
            height: h,
            data,
        })
    }
}

/// Detects the active foreground window's shadowless DWM bounds (excluding shell/cloaked windows).
pub fn get_active_window_bounds() -> Option<PixelRect> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return None;
        }
        if is_window_cloaked(hwnd) {
            return None;
        }
        let mut cls = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut cls) as usize;
        let cls_name = from_wide(&cls[..len]);
        if matches!(
            cls_name.as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
        ) {
            return None;
        }
        let mut rc: RECT = get_extended_frame_bounds(hwnd)?;
        if IsZoomed(hwnd).as_bool() {
            let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(mon, &mut mi).as_bool() {
                rc.left = rc.left.max(mi.rcMonitor.left);
                rc.top = rc.top.max(mi.rcMonitor.top);
                rc.right = rc.right.min(mi.rcMonitor.right);
                rc.bottom = rc.bottom.min(mi.rcMonitor.bottom);
            }
        }
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        if w > 8 && h > 8 {
            Some(PixelRect::new(rc.left, rc.top, w, h))
        } else {
            None
        }
    }
}

/// Saves a BGRA frame as PNG, JPEG (quality 95), or BMP based on file extension.
pub fn save_bgra_as_image(frame: &BgraFrame, path: &Path) -> Result<(), String> {
    let mut rgb = vec![0u8; (frame.width * frame.height * 3) as usize];
    for (src, dst) in frame
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .zip(rgb.as_chunks_mut::<3>().0)
    {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
    }
    let img = image::RgbImage::from_raw(frame.width, frame.height, rgb)
        .ok_or_else(|| "Invalid image dimensions".to_string())?;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| "png".to_string());
    match ext.as_str() {
        "jpg" | "jpeg" => {
            let mut file = std::fs::File::create(path).map_err(|e| e.to_string())?;
            let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut file, 95);
            enc.encode_image(&img).map_err(|e| e.to_string())
        }
        "bmp" => img
            .save_with_format(path, image::ImageFormat::Bmp)
            .map_err(|e| e.to_string()),
        _ => img
            .save_with_format(path, image::ImageFormat::Png)
            .map_err(|e| e.to_string()),
    }
}

/// Copies a BGRA frame to the Windows clipboard as a standard 32bpp CF_DIB.
pub fn copy_bgra_to_clipboard(frame: &BgraFrame) -> Result<(), String> {
    const CF_DIB: u32 = 8;
    let header_sz = std::mem::size_of::<BITMAPINFOHEADER>();
    let total_sz = header_sz + frame.data.len();
    unsafe {
        if OpenClipboard(None).is_err() {
            return Err("OpenClipboard failed".into());
        }
        let _ = EmptyClipboard();
        let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, total_sz) else {
            let _ = CloseClipboard();
            return Err("GlobalAlloc failed".into());
        };
        let ptr = GlobalLock(hmem) as *mut u8;
        if !ptr.is_null() {
            let hdr = BITMAPINFOHEADER {
                biSize: header_sz as u32,
                biWidth: frame.width as i32,
                biHeight: frame.height as i32, // bottom-up DIB for maximum app compatibility
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                biSizeImage: frame.data.len() as u32,
                ..Default::default()
            };
            std::ptr::copy_nonoverlapping(&hdr as *const _ as *const u8, ptr, header_sz);
            let stride = (frame.width * 4) as usize;
            let dst_pixels = ptr.add(header_sz);
            for y in 0..frame.height as usize {
                let src_row = (frame.height as usize - 1 - y) * stride;
                std::ptr::copy_nonoverlapping(
                    frame.data.as_ptr().add(src_row),
                    dst_pixels.add(y * stride),
                    stride,
                );
            }
            let _ = GlobalUnlock(hmem);
            let _ = SetClipboardData(CF_DIB, Some(windows::Win32::Foundation::HANDLE(hmem.0)));
        }
        let _ = CloseClipboard();
    }
    Ok(())
}
