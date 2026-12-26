use crate::to_wide;
use minimalad_core::theme::ColorRgba;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIIF_WARNING, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, HICON, ICONINFO, WM_APP,
};

pub const WM_TRAY_CALLBACK: u32 = WM_APP + 101;
pub const TRAY_ICON_ID: u32 = 1;

/// Native Win32 system tray icon with programmatic vector-rendered shield HICON.
pub struct TrayIcon {
    hwnd: HWND,
    icon_active: HICON,
    icon_paused: HICON,
    added: bool,
    rt_active: bool,
    last_tooltip: String,
}

impl TrayIcon {
    pub fn new(hwnd: HWND, tooltip: &str, rt_active: bool) -> Self {
        let icon_active = create_shield_icon(ColorRgba::rgb(0x10, 0xB9, 0x81));
        let icon_paused = create_shield_icon(ColorRgba::rgb(0xF5, 0x9E, 0x0B));
        let mut tray = Self {
            hwnd,
            icon_active,
            icon_paused,
            added: false,
            rt_active,
            last_tooltip: String::new(),
        };
        tray.add(tooltip);
        tray
    }

    fn add(&mut self, tooltip: &str) {
        let mut nid = self.base_nid(tooltip);
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        // SAFETY: Valid NOTIFYICONDATAW struct with cbSize set.
        let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &nid).as_bool() };
        self.added = ok;
        if ok {
            self.last_tooltip.clear();
            self.last_tooltip.push_str(tooltip);
        }
    }

    pub fn update(&mut self, tooltip: &str, rt_active: bool) {
        let icon_changed = self.rt_active != rt_active;
        let tip_changed = self.last_tooltip != tooltip;
        self.rt_active = rt_active;
        if !self.added {
            self.add(tooltip);
            return;
        }
        if !icon_changed && !tip_changed {
            return;
        }
        let mut nid = self.base_nid(tooltip);
        nid.uFlags = if icon_changed {
            NIF_ICON | NIF_TIP
        } else {
            NIF_TIP
        };
        // SAFETY: Valid NOTIFYICONDATAW struct.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
        self.last_tooltip.clear();
        self.last_tooltip.push_str(tooltip);
    }

    pub fn show_balloon(&self, title: &str, message: &str, warning: bool) {
        if !self.added {
            return;
        }
        let mut nid = self.base_nid("MinimalAD");
        nid.uFlags = NIF_INFO;
        nid.dwInfoFlags = if warning { NIIF_WARNING } else { NIIF_INFO };
        copy_wide_fixed(&mut nid.szInfoTitle, title);
        copy_wide_fixed(&mut nid.szInfo, message);
        // SAFETY: Valid NOTIFYICONDATAW struct.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    fn base_nid(&self, tooltip: &str) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_ID,
            uCallbackMessage: WM_TRAY_CALLBACK,
            hIcon: if self.rt_active {
                self.icon_active
            } else {
                self.icon_paused
            },
            ..Default::default()
        };
        copy_wide_fixed(&mut nid.szTip, tooltip);
        nid
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        // SAFETY: Clean up tray icon registration and native HICON handles.
        unsafe {
            if self.added {
                let nid = self.base_nid("");
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            if !self.icon_active.is_invalid() {
                let _ = DestroyIcon(self.icon_active);
            }
            if !self.icon_paused.is_invalid() {
                let _ = DestroyIcon(self.icon_paused);
            }
        }
    }
}

fn copy_wide_fixed(dst: &mut [u16], text: &str) {
    let wide = to_wide(text);
    let max = dst.len().saturating_sub(1);
    let len = wide.len().saturating_sub(1).min(max);
    dst[..len].copy_from_slice(&wide[..len]);
    dst[len] = 0;
}

/// Programmatically draws a crisp 32x32 anti-aliased shield with a white checkmark into an `HICON`.
pub fn create_shield_icon(accent: ColorRgba) -> HICON {
    const SIZE: usize = 32;
    let mut pixels = vec![0u32; SIZE * SIZE];

    for y in 0..SIZE {
        for x in 0..SIZE {
            let fx = (x as f32 + 0.5) / SIZE as f32;
            let fy = (y as f32 + 0.5) / SIZE as f32;
            let dx = (fx - 0.5).abs();

            // Shield silhouette SDF
            let top = 0.08 + dx * 0.24;
            let half_w = if fy < 0.54 {
                0.38
            } else {
                let t = ((fy - 0.54) / 0.40).clamp(0.0, 1.0);
                0.38 * (1.0 - t * t)
            };
            let inside = fy >= top && fy <= 0.94 && dx <= half_w;
            if !inside {
                continue;
            }
            // Subtle vertical shading
            let shade = 1.0 - (fy - 0.1) * 0.18;
            let r = (accent.r as f32 * shade).clamp(0.0, 255.0) as u8;
            let g = (accent.g as f32 * shade).clamp(0.0, 255.0) as u8;
            let b = (accent.b as f32 * shade).clamp(0.0, 255.0) as u8;
            let mut px = ColorRgba::rgb(r, g, b);

            // Crisp white checkmark inside shield
            let d1 = dist_to_segment(fx, fy, 0.30, 0.52, 0.45, 0.67);
            let d2 = dist_to_segment(fx, fy, 0.45, 0.67, 0.72, 0.36);
            let d = d1.min(d2);
            if d < 0.065 {
                let cov = ((0.065 - d) / 0.025).clamp(0.0, 1.0);
                px = px.lerp(ColorRgba::rgb(255, 255, 255), cov);
            }
            pixels[y * SIZE + x] = px.to_premultiplied_bgra();
        }
    }

    // SAFETY: Creates 32-bit DIB color bitmap + 1-bit mask bitmap, builds HICON, deletes temp bitmaps.
    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: SIZE as i32,
                biHeight: -(SIZE as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(color_bmp) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            return HICON::default();
        };
        if !bits.is_null() {
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u32, pixels.len());
        }
        let mask_bmp = CreateBitmap(SIZE as i32, SIZE as i32, 1, 1, None);
        let ii = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let hicon = CreateIconIndirect(&ii).unwrap_or_default();
        let _ = DeleteObject(color_bmp.into());
        let _ = DeleteObject(mask_bmp.into());
        hicon
    }
}

fn dist_to_segment(px: f32, py: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    let vx = x2 - x1;
    let vy = y2 - y1;
    let len2 = vx * vx + vy * vy;
    if len2 <= 1e-6 {
        return ((px - x1).powi(2) + (py - y1).powi(2)).sqrt();
    }
    let t = (((px - x1) * vx + (py - y1) * vy) / len2).clamp(0.0, 1.0);
    let cx = x1 + t * vx;
    let cy = y1 + t * vy;
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
}
