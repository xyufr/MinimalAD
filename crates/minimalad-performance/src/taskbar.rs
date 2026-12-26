use crate::models::{PerfHistoryPoint, PerfSnapshot};
use minimalad_core::config::{
    PerfMetricKind, PerformanceMonitorConfig, TaskbarDisplayMode, TaskbarPlacementMode,
};
use minimalad_core::format::format_rate_compact;
use minimalad_core::theme::{ColorRgba, MetricColorRules};
use minimalad_win32::registry::{read_dword, system_uses_light_theme};
use minimalad_win32::{get_window_dpi, to_wide};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DIB_RGB_COLORS, DT_CENTER, DT_LEFT,
    DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, FW_BOLD,
    FW_SEMIBOLD, HBITMAP, HDC, HGDIOBJ, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::HKEY_CURRENT_USER;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, EnumWindows, FindWindowExW, FindWindowW,
    GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetClientRect, GetParent, GetWindowLongPtrW,
    GetWindowRect, HWND_TOPMOST, RegisterClassExW, RegisterWindowMessageW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOZORDER, SetParent, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, ULW_ALPHA, UpdateLayeredWindow, WM_LBUTTONUP, WM_NCHITTEST, WM_RBUTTONUP,
    WNDCLASSEXW, WS_CHILD, WS_CLIPSIBLINGS, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};
use windows_core::{BOOL, PCWSTR};

const TASKBAR_CLASS: &str = "MinimalAD.TaskbarMonitor.Native";
const EXPLORER_ADV_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";

#[derive(Debug, Clone)]
pub struct TaskbarMonitorConfigState {
    pub config: PerformanceMonitorConfig,
    pub light_taskbar: bool,
}

/// Manages the native Windows 11 taskbar monitor strip(s) using `UpdateLayeredWindow` + persistent
/// 32bpp DIB section — zero DLL injection, zero Explorer modification, automatic `FloatingDocked`
/// fallback and Explorer restart recovery.
pub struct TaskbarMonitorHost {
    primary: Option<TaskbarStripWindow>,
    secondaries: Vec<TaskbarStripWindow>,
    taskbar_created_msg: u32,
    effective_placement: TaskbarPlacementMode,
}

impl TaskbarMonitorHost {
    pub fn new(on_click_hwnd: HWND) -> Self {
        let msg_w = to_wide("TaskbarCreated");
        let taskbar_created_msg = unsafe { RegisterWindowMessageW(PCWSTR(msg_w.as_ptr())) };
        let primary = TaskbarStripWindow::create(on_click_hwnd, true).ok();
        Self {
            primary,
            secondaries: Vec::new(),
            taskbar_created_msg,
            effective_placement: TaskbarPlacementMode::TaskbarEmbedded,
        }
    }

    pub fn taskbar_created_msg(&self) -> u32 {
        self.taskbar_created_msg
    }

    pub fn effective_placement(&self) -> TaskbarPlacementMode {
        self.effective_placement
    }

    pub fn primary_rect(&self) -> Option<RECT> {
        let p = self.primary.as_ref()?;
        let mut r = RECT::default();
        if unsafe { GetWindowRect(p.hwnd, &mut r) }.is_ok() {
            Some(r)
        } else {
            None
        }
    }

    /// Formats compact tray tooltip text used in `TrayOnly` mode.
    pub fn format_tray_summary(snap: &PerfSnapshot, cfg: &PerformanceMonitorConfig) -> String {
        let mut parts = Vec::new();
        for m in cfg.ordered_enabled_metrics() {
            let s = match m {
                PerfMetricKind::Cpu => format!("CPU {:.0}%", snap.cpu_percent),
                PerfMetricKind::Ram => format!("RAM {:.0}%", snap.ram_percent),
                PerfMetricKind::Gpu => match snap.gpu_percent {
                    Some(v) => format!("GPU {:.0}%", v),
                    None => "GPU N/A".to_string(),
                },
                PerfMetricKind::Ssd => format!(
                    "SSD {}",
                    format_rate_compact(
                        snap.disk_read_bytes_per_sec + snap.disk_write_bytes_per_sec
                    )
                ),
                PerfMetricKind::Net => format!(
                    "NET {}",
                    format_rate_compact(snap.net_download_bytes_per_sec)
                ),
                PerfMetricKind::Def => format!("DEF {:.1}%", snap.defender_cpu_percent),
                PerfMetricKind::Av => format!("AV {:.1}%", snap.minimalad_cpu_percent),
            };
            parts.push(s);
        }
        format!("MinimalAD | {}", parts.join(" | "))
    }

    pub fn update(
        &mut self,
        snap: &PerfSnapshot,
        sparkline: &[PerfHistoryPoint],
        cfg: &PerformanceMonitorConfig,
        owner_hwnd: HWND,
    ) {
        if !cfg.enabled || cfg.placement_mode == TaskbarPlacementMode::TrayOnly {
            self.effective_placement = TaskbarPlacementMode::TrayOnly;
            if let Some(p) = self.primary.as_mut() {
                p.hide();
            }
            for s in &mut self.secondaries {
                s.hide();
            }
            return;
        }

        let light_tb = match cfg.theme_mode {
            minimalad_core::config::PerfThemeMode::Auto => system_uses_light_theme(),
            minimalad_core::config::PerfThemeMode::Light => true,
            minimalad_core::config::PerfThemeMode::Dark => false,
        };

        if let Some(p) = self.primary.as_mut() {
            let embedded =
                p.sync_and_render(snap, sparkline, cfg, light_tb, find_primary_taskbar(), true);
            self.effective_placement = if embedded {
                TaskbarPlacementMode::TaskbarEmbedded
            } else {
                TaskbarPlacementMode::FloatingDocked
            };
        }

        // Secondary taskbars
        if cfg.show_on_secondary_taskbars {
            let sec_hwnds = find_secondary_taskbars();
            while self.secondaries.len() < sec_hwnds.len() {
                if let Ok(w) = TaskbarStripWindow::create(owner_hwnd, false) {
                    self.secondaries.push(w);
                } else {
                    break;
                }
            }
            while self.secondaries.len() > sec_hwnds.len() {
                self.secondaries.pop();
            }
            for (win, tb) in self.secondaries.iter_mut().zip(sec_hwnds) {
                let _ = win.sync_and_render(snap, sparkline, cfg, light_tb, Some(tb), false);
            }
        } else {
            self.secondaries.clear();
        }
    }

    pub fn handle_explorer_restarted(&mut self) {
        if let Some(p) = self.primary.as_mut() {
            p.reset_embed_state();
        }
        self.secondaries.clear();
    }
}

struct TaskbarStripWindow {
    hwnd: HWND,
    mem_dc: HDC,
    dib: HBITMAP,
    dib_bits: *mut u32,
    width: i32,
    height: i32,
    embedded_into: Option<HWND>,
    embed_rejected: bool,
    last_geom: (i32, i32, i32, i32, bool),
    shown: bool,
    cached_font: windows::Win32::Graphics::Gdi::HFONT,
    cached_bold_font: windows::Win32::Graphics::Gdi::HFONT,
    cached_font_key: (i32, String),
}

impl TaskbarStripWindow {
    fn create(notify_hwnd: HWND, _is_primary: bool) -> Result<Self, ()> {
        let class_w = to_wide(TASKBAR_CLASS);
        let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(taskbar_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(class_w.as_ptr()),
            ..Default::default()
        };
        unsafe {
            let _ = RegisterClassExW(&wc);
        }

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
                PCWSTR(class_w.as_ptr()),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                240,
                40,
                None,
                None,
                Some(hinst.into()),
                Some(notify_hwnd.0),
            )
        }
        .map_err(|_| ())?;

        let mem_dc = unsafe { CreateCompatibleDC(None) };
        Ok(Self {
            hwnd,
            mem_dc,
            dib: HBITMAP::default(),
            dib_bits: std::ptr::null_mut(),
            width: 0,
            height: 0,
            embedded_into: None,
            embed_rejected: false,
            last_geom: (0, 0, 0, 0, false),
            shown: false,
            cached_font: windows::Win32::Graphics::Gdi::HFONT::default(),
            cached_bold_font: windows::Win32::Graphics::Gdi::HFONT::default(),
            cached_font_key: (0, String::new()),
        })
    }

    fn reset_embed_state(&mut self) {
        self.embedded_into = None;
        self.embed_rejected = false;
        self.shown = false;
        self.last_geom = (0, 0, 0, 0, false);
    }

    fn hide(&mut self) {
        if self.shown {
            self.shown = false;
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    fn ensure_fonts(
        &mut self,
        font_h: i32,
        family: &str,
    ) -> (
        windows::Win32::Graphics::Gdi::HFONT,
        windows::Win32::Graphics::Gdi::HFONT,
    ) {
        if self.cached_font_key.0 == font_h
            && self.cached_font_key.1 == family
            && !self.cached_font.is_invalid()
            && !self.cached_bold_font.is_invalid()
        {
            return (self.cached_font, self.cached_bold_font);
        }
        unsafe {
            if !self.cached_font.is_invalid() {
                let _ = DeleteObject(self.cached_font.into());
            }
            if !self.cached_bold_font.is_invalid() {
                let _ = DeleteObject(self.cached_bold_font.into());
            }
            let fam_w = to_wide(family);
            self.cached_font = CreateFontW(
                font_h,
                0,
                0,
                0,
                FW_SEMIBOLD.0 as i32,
                0,
                0,
                0,
                windows::Win32::Graphics::Gdi::FONT_CHARSET(0),
                windows::Win32::Graphics::Gdi::FONT_OUTPUT_PRECISION(0),
                windows::Win32::Graphics::Gdi::FONT_CLIP_PRECISION(0),
                windows::Win32::Graphics::Gdi::FONT_QUALITY(5),
                0,
                PCWSTR(fam_w.as_ptr()),
            );
            self.cached_bold_font = CreateFontW(
                font_h,
                0,
                0,
                0,
                FW_BOLD.0 as i32,
                0,
                0,
                0,
                windows::Win32::Graphics::Gdi::FONT_CHARSET(0),
                windows::Win32::Graphics::Gdi::FONT_OUTPUT_PRECISION(0),
                windows::Win32::Graphics::Gdi::FONT_CLIP_PRECISION(0),
                windows::Win32::Graphics::Gdi::FONT_QUALITY(5),
                0,
                PCWSTR(fam_w.as_ptr()),
            );
        }
        self.cached_font_key = (font_h, family.to_string());
        (self.cached_font, self.cached_bold_font)
    }

    fn ensure_dib(&mut self, w: i32, h: i32) -> bool {
        if self.width == w && self.height == h && !self.dib.is_invalid() && !self.dib_bits.is_null()
        {
            return true;
        }
        if !self.dib.is_invalid() {
            unsafe {
                let _ = DeleteObject(self.dib.into());
            }
            self.dib = HBITMAP::default();
            self.dib_bits = std::ptr::null_mut();
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(bmp) = (unsafe {
            CreateDIBSection(Some(self.mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
        }) else {
            return false;
        };
        unsafe {
            SelectObject(self.mem_dc, HGDIOBJ(bmp.0));
        }
        self.dib = bmp;
        self.dib_bits = bits as *mut u32;
        self.width = w;
        self.height = h;
        !self.dib_bits.is_null()
    }

    fn sync_and_render(
        &mut self,
        snap: &PerfSnapshot,
        sparkline: &[PerfHistoryPoint],
        cfg: &PerformanceMonitorConfig,
        light_tb: bool,
        taskbar_hwnd: Option<HWND>,
        is_primary: bool,
    ) -> bool {
        let metrics = cfg.ordered_enabled_metrics();
        if metrics.is_empty() {
            self.hide();
            return false;
        }

        let target_tb = taskbar_hwnd.filter(|h| !h.0.is_null());
        let scale = target_tb
            .map(|h| get_window_dpi(h) as f32 / 96.0)
            .unwrap_or(1.0);
        let slot_w = match cfg.display_mode {
            TaskbarDisplayMode::Compact => (76.0 * scale) as i32,
            TaskbarDisplayMode::Standard => (86.0 * scale) as i32,
            TaskbarDisplayMode::Graph => (108.0 * scale) as i32,
        };
        let gap = (cfg.item_spacing as f32 * scale) as i32;
        let pad_x = (10.0 * scale) as i32;
        let w =
            (pad_x * 2 + metrics.len() as i32 * slot_w + (metrics.len() as i32 - 1).max(0) * gap)
                .clamp(96, 1200);
        let h = (42.0 * scale) as i32;

        let want_embed =
            cfg.placement_mode == TaskbarPlacementMode::TaskbarEmbedded && !self.embed_rejected;
        let mut is_embedded = false;

        if want_embed && let Some(tb) = target_tb {
            let cur_parent = unsafe { GetParent(self.hwnd).unwrap_or_default() };
            if cur_parent != tb || self.embedded_into != Some(tb) {
                if self.try_embed(tb) {
                    self.embedded_into = Some(tb);
                    is_embedded = true;
                } else {
                    self.embed_rejected = true;
                    self.detach_to_floating();
                }
            } else {
                is_embedded = true;
            }
        } else if self.embedded_into.is_some() {
            self.detach_to_floating();
        }

        // Compute screen/client position
        let (pos_x, pos_y, actual_h) = if is_embedded && let Some(tb) = target_tb {
            let mut tb_rc = RECT::default();
            let _ = unsafe { GetClientRect(tb, &mut tb_rc) };
            let tb_w = tb_rc.right - tb_rc.left;
            let tb_h = (tb_rc.bottom - tb_rc.top).max(36);
            let right_anchor = compute_right_anchor(tb, tb_w, scale, is_primary);
            let x = (right_anchor - w).max((8.0 * scale) as i32);
            let clamped_h = h.min(tb_h - 4).max(28);
            let y = (tb_h - clamped_h) / 2;
            (x, y, clamped_h)
        } else {
            let fx = cfg.floating_x.unwrap_or(24);
            let fy = cfg.floating_y.unwrap_or(24);
            (fx, fy, h)
        };

        if !self.ensure_dib(w, actual_h) {
            return false;
        }

        self.draw_strip(
            snap,
            sparkline,
            cfg,
            &metrics,
            light_tb,
            !is_embedded,
            scale,
        );

        let pt_src = POINT { x: 0, y: 0 };
        let mut pt_dst = POINT { x: pos_x, y: pos_y };
        let sz = SIZE {
            cx: w,
            cy: actual_h,
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };

        let geom = (pos_x, pos_y, w, actual_h, is_embedded);
        let geom_changed = !self.shown || self.last_geom != geom;
        unsafe {
            if !self.shown {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                self.shown = true;
            }
            if geom_changed {
                let _ = SetWindowPos(
                    self.hwnd,
                    if is_embedded {
                        None
                    } else {
                        Some(HWND_TOPMOST)
                    },
                    pos_x,
                    pos_y,
                    w,
                    actual_h,
                    SWP_NOACTIVATE
                        | if is_embedded {
                            SWP_NOZORDER
                        } else {
                            Default::default()
                        },
                );
                self.last_geom = geom;
            }
            let ulw_ok = UpdateLayeredWindow(
                self.hwnd,
                None,
                if is_embedded {
                    None
                } else {
                    Some(&mut pt_dst as *mut _ as *const POINT)
                },
                Some(&sz),
                Some(self.mem_dc),
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
            .is_ok();
            if !ulw_ok && is_embedded {
                self.embed_rejected = true;
                self.detach_to_floating();
                return false;
            }
        }
        is_embedded
    }

    fn try_embed(&self, tb: HWND) -> bool {
        unsafe {
            let style = GetWindowLongPtrW(self.hwnd, GWL_STYLE) as u32;
            let new_style = (style & !WS_POPUP.0) | WS_CHILD.0 | WS_VISIBLE.0 | WS_CLIPSIBLINGS.0;
            SetWindowLongPtrW(self.hwnd, GWL_STYLE, new_style as isize);
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) as u32;
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, (ex & !WS_EX_TOPMOST.0) as isize);
            SetParent(self.hwnd, Some(tb)).is_ok()
        }
    }

    fn detach_to_floating(&mut self) {
        self.embedded_into = None;
        unsafe {
            let _ = SetParent(self.hwnd, None);
            let style = GetWindowLongPtrW(self.hwnd, GWL_STYLE) as u32;
            let new_style = (style & !WS_CHILD.0) | WS_POPUP.0 | WS_VISIBLE.0;
            SetWindowLongPtrW(self.hwnd, GWL_STYLE, new_style as isize);
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) as u32;
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, (ex | WS_EX_TOPMOST.0) as isize);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_strip(
        &mut self,
        snap: &PerfSnapshot,
        sparkline: &[PerfHistoryPoint],
        cfg: &PerformanceMonitorConfig,
        metrics: &[PerfMetricKind],
        light_tb: bool,
        draw_pill_bg: bool,
        scale: f32,
    ) {
        let w = self.width as usize;
        let h = self.height as usize;
        let pixels = unsafe { std::slice::from_raw_parts_mut(self.dib_bits, w * h) };
        pixels.fill(0);

        if draw_pill_bg {
            let bg = if light_tb {
                ColorRgba::rgba(248, 250, 252, 232)
            } else {
                ColorRgba::rgba(24, 28, 36, 232)
            };
            fill_rounded_pixels(
                pixels,
                w,
                h,
                0,
                0,
                w as i32,
                h as i32,
                (8.0 * scale) as i32,
                bg,
            );
        }

        let label_col = if light_tb {
            ColorRgba::rgb(64, 78, 99)
        } else {
            ColorRgba::rgb(185, 198, 218)
        };
        let track_col = if light_tb {
            ColorRgba::rgba(15, 23, 42, 42)
        } else {
            ColorRgba::rgba(255, 255, 255, 42)
        };

        let slot_w = match cfg.display_mode {
            TaskbarDisplayMode::Compact => (76.0 * scale) as i32,
            TaskbarDisplayMode::Standard => (86.0 * scale) as i32,
            TaskbarDisplayMode::Graph => (108.0 * scale) as i32,
        };
        let gap = (cfg.item_spacing as f32 * scale) as i32;
        let pad_x = (10.0 * scale) as i32;

        // Reuse cached Segoe UI GDI fonts (zero per-second font creation churn)
        let font_h = -((cfg.font_size as f32 * scale * 1.25).round() as i32);
        let (font, bold_font) = self.ensure_fonts(font_h, &cfg.font_family);

        for (idx, &kind) in metrics.iter().enumerate() {
            let sx = pad_x + idx as i32 * (slot_w + gap);
            let (val_str, norm_bar, raw_hex) = metric_display_tuple(kind, snap, cfg);
            let mut val_col =
                ColorRgba::parse_hex(raw_hex).unwrap_or(ColorRgba::rgb(0x10, 0xB9, 0x81));
            if light_tb {
                val_col = val_col.darken_for_light_taskbar();
            }

            match cfg.display_mode {
                TaskbarDisplayMode::Compact => {
                    let combined = format!("{} {}", kind.short_label(), val_str);
                    self.draw_gdi_text(
                        &combined,
                        RECT {
                            left: sx,
                            top: 0,
                            right: sx + slot_w,
                            bottom: self.height,
                        },
                        bold_font,
                        val_col,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                }
                TaskbarDisplayMode::Standard => {
                    let top_h = (self.height as f32 * 0.62) as i32;
                    self.draw_gdi_text(
                        kind.short_label(),
                        RECT {
                            left: sx,
                            top: 2,
                            right: sx + slot_w / 2,
                            bottom: top_h,
                        },
                        font,
                        label_col,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                    self.draw_gdi_text(
                        &val_str,
                        RECT {
                            left: sx + slot_w / 2 - 4,
                            top: 2,
                            right: sx + slot_w,
                            bottom: top_h,
                        },
                        bold_font,
                        val_col,
                        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                    let bar_y = top_h + (3.0 * scale) as i32;
                    let bar_h = (5.0 * scale).max(4.0) as i32;
                    fill_rounded_pixels(pixels, w, h, sx, bar_y, slot_w, bar_h, 2, track_col);
                    let fw = ((slot_w as f32) * norm_bar.clamp(0.0, 1.0)).round() as i32;
                    if fw > 1 {
                        fill_rounded_pixels(pixels, w, h, sx, bar_y, fw, bar_h, 2, val_col);
                    }
                }
                TaskbarDisplayMode::Graph => {
                    let text_w = (slot_w as f32 * 0.50) as i32;
                    let half_h = self.height / 2;
                    self.draw_gdi_text(
                        kind.short_label(),
                        RECT {
                            left: sx,
                            top: 2,
                            right: sx + text_w,
                            bottom: half_h,
                        },
                        font,
                        label_col,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                    self.draw_gdi_text(
                        &val_str,
                        RECT {
                            left: sx,
                            top: half_h - 2,
                            right: sx + text_w,
                            bottom: self.height - 2,
                        },
                        bold_font,
                        val_col,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                    let gx = sx + text_w + 2;
                    let gw = (slot_w - text_w - 2).max(16);
                    let gy = 5;
                    let gh = (self.height - 10).max(14);
                    fill_rounded_pixels(pixels, w, h, gx, gy, gw, gh, 3, track_col);
                    draw_mini_sparkline(
                        pixels,
                        w,
                        h,
                        gx + 1,
                        gy + 1,
                        gw - 2,
                        gh - 2,
                        kind,
                        sparkline,
                        val_col,
                    );
                }
            }
        }

        // Fix GDI text alpha channel (GDI zeroes alpha on pixels it touches)
        for px in pixels.iter_mut() {
            let rgb = *px & 0x00FF_FFFF;
            let a = (*px >> 24) & 0xFF;
            if a == 0 && rgb != 0 {
                *px = rgb | 0xFF00_0000;
            }
        }
    }

    fn draw_gdi_text(
        &self,
        text: &str,
        mut rc: RECT,
        font: windows::Win32::Graphics::Gdi::HFONT,
        color: ColorRgba,
        flags: windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT,
    ) {
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let old = SelectObject(self.mem_dc, HGDIOBJ(font.0));
            SetBkMode(self.mem_dc, TRANSPARENT);
            SetTextColor(self.mem_dc, COLORREF(color.to_colorref()));
            DrawTextW(self.mem_dc, &mut wide, &mut rc, flags);
            SelectObject(self.mem_dc, old);
        }
    }
}

impl Drop for TaskbarStripWindow {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.0.is_null() {
                let _ = DestroyWindow(self.hwnd);
            }
            if !self.cached_font.is_invalid() {
                let _ = DeleteObject(self.cached_font.into());
            }
            if !self.cached_bold_font.is_invalid() {
                let _ = DeleteObject(self.cached_bold_font.into());
            }
            if !self.dib.is_invalid() {
                let _ = DeleteObject(self.dib.into());
            }
            if !self.mem_dc.is_invalid() {
                let _ = DeleteDC(self.mem_dc);
            }
        }
    }
}

fn metric_display_tuple<'a>(
    kind: PerfMetricKind,
    snap: &PerfSnapshot,
    cfg: &'a PerformanceMonitorConfig,
) -> (String, f32, &'a str) {
    let (l, m, h, c) = (
        cfg.color_low.as_str(),
        cfg.color_medium.as_str(),
        cfg.color_high.as_str(),
        cfg.color_critical.as_str(),
    );
    match kind {
        PerfMetricKind::Cpu => (
            format!("{:.0}%", snap.cpu_percent),
            (snap.cpu_percent / 100.0) as f32,
            MetricColorRules::general_color_hex(snap.cpu_percent, l, m, h, c),
        ),
        PerfMetricKind::Ram => (
            format!("{:.0}%", snap.ram_percent),
            (snap.ram_percent / 100.0) as f32,
            MetricColorRules::general_color_hex(snap.ram_percent, l, m, h, c),
        ),
        PerfMetricKind::Gpu => match snap.gpu_percent {
            Some(v) => (
                format!("{v:.0}%"),
                (v / 100.0) as f32,
                MetricColorRules::general_color_hex(v, l, m, h, c),
            ),
            None => ("N/A".to_string(), 0.0, l),
        },
        PerfMetricKind::Ssd => {
            let total = snap.disk_read_bytes_per_sec + snap.disk_write_bytes_per_sec;
            let pct = (total / (250.0 * 1024.0 * 1024.0) * 100.0).clamp(0.0, 100.0);
            (
                format_rate_compact(total),
                (pct / 100.0) as f32,
                MetricColorRules::general_color_hex(pct, l, m, h, c),
            )
        }
        PerfMetricKind::Net => {
            let down = snap.net_download_bytes_per_sec;
            let pct = (down / (25.0 * 1024.0 * 1024.0) * 100.0).clamp(0.0, 100.0);
            (
                format!("↓{}", format_rate_compact(down)),
                (pct / 100.0) as f32,
                MetricColorRules::general_color_hex(pct, l, m, h, c),
            )
        }
        PerfMetricKind::Def => (
            format!("{:.1}%", snap.defender_cpu_percent),
            ((snap.defender_cpu_percent * 2.5) / 100.0).clamp(0.0, 1.0) as f32,
            MetricColorRules::defender_color_hex(snap.defender_cpu_percent, l, m, h, c),
        ),
        PerfMetricKind::Av => (
            format!("{:.1}%", snap.minimalad_cpu_percent),
            ((snap.minimalad_cpu_percent * 10.0) / 100.0).clamp(0.0, 1.0) as f32,
            MetricColorRules::general_color_hex(snap.minimalad_cpu_percent * 10.0, l, m, h, c),
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_rounded_pixels(
    buf: &mut [u32],
    bw: usize,
    bh: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    r: i32,
    color: ColorRgba,
) {
    let px_val = color.to_premultiplied_bgra();
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(bw as i32);
    let y1 = (y + h).min(bh as i32);
    for py in y0..y1 {
        for px in x0..x1 {
            let lx = px - x;
            let ly = py - y;
            if r > 0 {
                let cx = if lx < r {
                    r - 1 - lx
                } else if lx >= w - r {
                    lx - (w - r)
                } else {
                    0
                };
                let cy = if ly < r {
                    r - 1 - ly
                } else if ly >= h - r {
                    ly - (h - r)
                } else {
                    0
                };
                if cx * cx + cy * cy > r * r {
                    continue;
                }
            }
            buf[py as usize * bw + px as usize] = px_val;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_mini_sparkline(
    buf: &mut [u32],
    bw: usize,
    bh: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    kind: PerfMetricKind,
    pts: &[PerfHistoryPoint],
    color: ColorRgba,
) {
    if pts.len() < 2 || w < 4 || h < 4 {
        return;
    }
    let fill_px = color.with_alpha(90).to_premultiplied_bgra();
    let line_px = color.to_premultiplied_bgra();
    let n = pts.len();
    for col in 0..w {
        let idx = ((col as usize) * (n - 1)) / (w - 1).max(1) as usize;
        let pt = &pts[idx];
        let norm = match kind {
            PerfMetricKind::Cpu => pt.cpu_percent / 100.0,
            PerfMetricKind::Ram => pt.ram_percent / 100.0,
            PerfMetricKind::Gpu => (pt.gpu_percent.max(0.0)) / 100.0,
            PerfMetricKind::Ssd => (pt.disk_read_mbps + pt.disk_write_mbps) / 200.0,
            PerfMetricKind::Net => pt.net_down_kbps / 2048.0,
            PerfMetricKind::Def => pt.defender_cpu_percent / 50.0,
            PerfMetricKind::Av => pt.minimalad_cpu_percent / 10.0,
        }
        .clamp(0.0, 1.0);
        let top_y = y + h - 1 - ((norm * (h - 1) as f32).round() as i32);
        let px = (x + col) as usize;
        if px >= bw {
            continue;
        }
        for py in top_y.max(0)..(y + h).min(bh as i32) {
            buf[py as usize * bw + px] = if py == top_y { line_px } else { fill_px };
        }
    }
}

fn compute_right_anchor(tb: HWND, tb_w: i32, scale: f32, is_primary: bool) -> i32 {
    if !is_primary {
        return (tb_w - (100.0 * scale) as i32).max(0);
    }
    let tray_class = to_wide("TrayNotifyWnd");
    let mut anchor = tb_w - (140.0 * scale) as i32;
    if let Ok(tray) = unsafe { FindWindowExW(Some(tb), None, PCWSTR(tray_class.as_ptr()), None) }
        && !tray.0.is_null()
    {
        let (mut tb_rc, mut tr_rc) = (RECT::default(), RECT::default());
        if unsafe { GetWindowRect(tb, &mut tb_rc) }.is_ok()
            && unsafe { GetWindowRect(tray, &mut tr_rc) }.is_ok()
        {
            anchor = (tr_rc.left - tb_rc.left) - (10.0 * scale) as i32;
        }
    }
    // Avoid Windows 11 left-aligned taskbar Weather/Widgets button on right side
    let aligned_left =
        read_dword(HKEY_CURRENT_USER, EXPLORER_ADV_KEY, "TaskbarAl").unwrap_or(1) == 0;
    let widgets_on = read_dword(HKEY_CURRENT_USER, EXPLORER_ADV_KEY, "TaskbarDa").unwrap_or(1) != 0;
    if aligned_left && widgets_on {
        anchor -= (168.0 * scale) as i32;
    }
    anchor.max(0)
}

pub fn find_primary_taskbar() -> Option<HWND> {
    let w = to_wide("Shell_TrayWnd");
    let h = unsafe { FindWindowW(PCWSTR(w.as_ptr()), None).ok()? };
    if h.0.is_null() { None } else { Some(h) }
}

pub fn find_secondary_taskbars() -> Vec<HWND> {
    let mut out = Vec::<HWND>::new();
    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let mut buf = [0u16; 64];
        let len = unsafe { GetClassNameW(hwnd, &mut buf) };
        if len > 0 {
            let name = String::from_utf16_lossy(&buf[..len as usize]);
            if name == "Shell_SecondaryTrayWnd" {
                let vec = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
                vec.push(hwnd);
            }
        }
        BOOL(1)
    }
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

pub const WM_TASKBAR_STRIP_CLICKED: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 102;
pub const WM_TASKBAR_STRIP_RCLICKED: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 103;

unsafe extern "system" fn taskbar_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{
        CREATESTRUCTW, GWLP_USERDATA, HTCLIENT, PostMessageW, WM_NCCREATE,
    };
    match msg {
        WM_NCCREATE => {
            let cs = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_NCHITTEST => LRESULT(HTCLIENT as isize),
        WM_LBUTTONUP => {
            let owner = HWND(unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut _);
            if !owner.0.is_null() {
                unsafe {
                    let _ =
                        PostMessageW(Some(owner), WM_TASKBAR_STRIP_CLICKED, WPARAM(0), LPARAM(0));
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let owner = HWND(unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut _);
            if !owner.0.is_null() {
                unsafe {
                    let _ =
                        PostMessageW(Some(owner), WM_TASKBAR_STRIP_RCLICKED, WPARAM(0), LPARAM(0));
                }
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
