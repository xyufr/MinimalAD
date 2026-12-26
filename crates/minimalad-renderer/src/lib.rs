//! Native GPU-accelerated UI rendering engine using Direct3D 11, DXGI Flip Model Swap Chain,
//! Direct2D 1.1 (`ID2D1DeviceContext`), and DirectWrite with automatic WARP software fallback
//! and GPU device-lost recovery.

pub mod icons;
pub mod layout;
pub mod painter;

use crate::layout::Rect;
use crate::painter::{BrushCache, TextFormatCache};
use minimalad_core::theme::ColorRgba;
use std::time::Instant;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_FACTORY_OPTIONS, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE, D2D1CreateFactory, ID2D1Bitmap1, ID2D1Device,
    ID2D1DeviceContext, ID2D1Factory1,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory, IDWriteFactory,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_PRESENT, DXGI_PRESENT_PARAMETERS,
    DXGI_SCALING_NONE, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1,
};
use windows_core::{Interface, Result};

pub use icons::IconKind;
pub use painter::Painter;

#[derive(Debug, Clone, Copy, Default)]
pub struct RenderStats {
    pub is_hardware_gpu: bool,
    pub last_render_us: u64,
    pub last_frame_us: u64,
    pub frames_rendered: u64,
    pub device_recoveries: u32,
    pub estimated_fps: f32,
}

/// GPU-accelerated (or WARP software fallback) Direct2D/DirectWrite surface bound to a Win32 HWND.
pub struct RenderSurface {
    hwnd: HWND,
    width: u32,
    height: u32,
    dpi: f32,
    is_hardware: bool,
    d3d_device: ID3D11Device,
    d2d_factory: ID2D1Factory1,
    dwrite_factory: IDWriteFactory,
    d2d_device: ID2D1Device,
    d2d_context: ID2D1DeviceContext,
    swap_chain: IDXGISwapChain1,
    target_bitmap: Option<ID2D1Bitmap1>,
    brushes: BrushCache,
    text_formats: TextFormatCache,
    dirty_rect: Option<Rect>,
    presented_once: bool,
    last_present: Instant,
    stats: RenderStats,
}

impl RenderSurface {
    /// Creates a new D3D11 + DXGI Flip-Discard + Direct2D 1.1 surface for `hwnd`.
    /// Automatically falls back to WARP software rendering if no hardware GPU is available.
    pub fn new(hwnd: HWND, width: u32, height: u32, dpi: f32) -> Result<Self> {
        let w = width.max(1);
        let h = height.max(1);
        let d2d_factory = create_d2d_factory()?;
        let dwrite_factory = create_dwrite_factory()?;
        let (d3d_device, is_hardware) = create_d3d11_device()?;
        let (d2d_device, d2d_context, swap_chain, target_bitmap) =
            create_pipeline(&d3d_device, &d2d_factory, hwnd, w, h, dpi)?;

        Ok(Self {
            hwnd,
            width: w,
            height: h,
            dpi,
            is_hardware,
            d3d_device,
            d2d_factory,
            dwrite_factory,
            d2d_device,
            d2d_context,
            swap_chain,
            target_bitmap: Some(target_bitmap),
            brushes: BrushCache::new(),
            text_formats: TextFormatCache::new(),
            dirty_rect: None,
            presented_once: false,
            last_present: Instant::now(),
            stats: RenderStats {
                is_hardware_gpu: is_hardware,
                ..Default::default()
            },
        })
    }

    pub fn stats(&self) -> RenderStats {
        self.stats
    }

    pub fn dpi(&self) -> f32 {
        self.dpi
    }

    pub fn size_dip(&self) -> (f32, f32) {
        let scale = self.dpi / 96.0;
        (self.width as f32 / scale, self.height as f32 / scale)
    }

    pub fn size_px(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn set_dpi(&mut self, dpi: f32) {
        if (self.dpi - dpi).abs() > 0.1 {
            self.dpi = dpi;
            // SAFETY: Valid D2D device context.
            unsafe {
                self.d2d_context.SetDpi(dpi, dpi);
            }
            self.dirty_rect = None;
            self.presented_once = false;
        }
    }

    pub fn invalidate_rect(&mut self, rect: Rect) {
        self.dirty_rect = Some(match self.dirty_rect {
            Some(prev) => prev.union(rect),
            None => rect,
        });
    }

    pub fn invalidate_all(&mut self) {
        self.dirty_rect = None;
        self.presented_once = false;
    }

    /// Resizes the DXGI swap chain cleanly without reallocating device or font caches.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        let w = width.max(1);
        let h = height.max(1);
        if w == self.width && h == self.height {
            return Ok(());
        }
        self.width = w;
        self.height = h;
        // Release target bitmap reference to backbuffer before ResizeBuffers
        // SAFETY: Unbinds D2D target bitmap before DXGI ResizeBuffers.
        unsafe {
            self.d2d_context.SetTarget(None);
        }
        self.target_bitmap = None;

        // SAFETY: All backbuffer references have been released above.
        unsafe {
            self.swap_chain.ResizeBuffers(
                2,
                w,
                h,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                Default::default(),
            )?;
        }
        let bmp = bind_swapchain_target(&self.swap_chain, &self.d2d_context, self.dpi)?;
        self.target_bitmap = Some(bmp);
        self.dirty_rect = None;
        self.presented_once = false;
        Ok(())
    }

    /// Executes a full or dirty-rect frame draw and presents via DXGI Flip Model.
    /// Automatically recovers on GPU device removal/reset.
    pub fn render<F>(&mut self, draw: F) -> Result<()>
    where
        F: FnOnce(&mut Painter<'_>),
    {
        let start = Instant::now();
        // SAFETY: Paired BeginDraw/EndDraw on active ID2D1DeviceContext.
        unsafe {
            self.d2d_context.BeginDraw();
            self.d2d_context
                .SetTransform(&windows_numerics::Matrix3x2::identity());
            self.d2d_context
                .SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE);
        }

        {
            let mut painter = Painter::new(
                &self.d2d_context,
                &self.d2d_factory,
                &self.dwrite_factory,
                &mut self.brushes,
                &mut self.text_formats,
                self.dpi,
            );
            draw(&mut painter);
        }

        let end_res = unsafe { self.d2d_context.EndDraw(None, None) };
        let render_us = start.elapsed().as_micros() as u64;

        let present_res = if end_res.is_ok() {
            self.present_swapchain()
        } else {
            end_res
        };

        let now = Instant::now();
        let frame_us = start.elapsed().as_micros() as u64;
        let dt = now.duration_since(self.last_present).as_secs_f32();
        self.last_present = now;
        self.stats.last_render_us = render_us;
        self.stats.last_frame_us = frame_us;
        self.stats.frames_rendered = self.stats.frames_rendered.saturating_add(1);
        self.stats.estimated_fps = if dt > 0.0005 && dt < 1.0 {
            1.0 / dt
        } else {
            0.0
        };

        match present_res {
            Ok(()) => {
                self.dirty_rect = None;
                self.presented_once = true;
                Ok(())
            }
            Err(e)
                if e.code() == DXGI_ERROR_DEVICE_REMOVED || e.code() == DXGI_ERROR_DEVICE_RESET =>
            {
                tracing::warn!("GPU device lost ({e:?}); recovering Direct3D/Direct2D pipeline");
                self.recover_device()?;
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    fn present_swapchain(&self) -> Result<()> {
        // Use Present1 with dirty rect only after initial full-frame presentation
        // SAFETY: Valid DXGI swap chain.
        unsafe {
            if self.presented_once
                && let Some(dirty) = self.dirty_rect
            {
                let scale = self.dpi / 96.0;
                let mut rc = RECT {
                    left: ((dirty.x * scale).floor() as i32).clamp(0, self.width as i32),
                    top: ((dirty.y * scale).floor() as i32).clamp(0, self.height as i32),
                    right: (((dirty.x + dirty.w) * scale).ceil() as i32)
                        .clamp(0, self.width as i32),
                    bottom: (((dirty.y + dirty.h) * scale).ceil() as i32)
                        .clamp(0, self.height as i32),
                };
                if rc.right > rc.left && rc.bottom > rc.top {
                    let params = DXGI_PRESENT_PARAMETERS {
                        DirtyRectsCount: 1,
                        pDirtyRects: &mut rc,
                        pScrollRect: std::ptr::null_mut(),
                        pScrollOffset: std::ptr::null_mut(),
                    };
                    let hr = self.swap_chain.Present1(0, DXGI_PRESENT(0), &params);
                    if hr.is_ok() {
                        return Ok(());
                    }
                }
            }
            self.swap_chain.Present(1, DXGI_PRESENT(0)).ok()
        }
    }

    fn recover_device(&mut self) -> Result<()> {
        self.brushes.clear();
        self.target_bitmap = None;
        let (d3d_device, is_hardware) = create_d3d11_device()?;
        let (d2d_device, d2d_context, swap_chain, target_bitmap) = create_pipeline(
            &d3d_device,
            &self.d2d_factory,
            self.hwnd,
            self.width,
            self.height,
            self.dpi,
        )?;
        self.d3d_device = d3d_device;
        self.d2d_device = d2d_device;
        self.d2d_context = d2d_context;
        self.swap_chain = swap_chain;
        self.target_bitmap = Some(target_bitmap);
        self.is_hardware = is_hardware;
        self.presented_once = false;
        self.dirty_rect = None;
        self.stats.is_hardware_gpu = is_hardware;
        self.stats.device_recoveries += 1;
        Ok(())
    }

    /// Releases GPU backbuffer resources when window is hidden/minimized to drop VRAM & working set.
    pub fn trim_gpu_memory(&mut self) {
        self.brushes.clear();
        // SAFETY: IDXGIDevice3::Trim is optional; safe if supported.
        if let Ok(dxgi3) = self
            .d3d_device
            .cast::<windows::Win32::Graphics::Dxgi::IDXGIDevice3>()
        {
            unsafe {
                dxgi3.Trim();
            }
        }
    }
}

/// Renders directly to a CPU-readable BGRA buffer using Direct2D + DirectWrite (for crisp
/// offscreen UI screenshot verification and layered taskbar/overlay rendering).
pub fn render_offscreen_bgra<F>(width: u32, height: u32, dpi: f32, draw: F) -> Result<Vec<u8>>
where
    F: FnOnce(&mut Painter<'_>),
{
    use windows::Win32::Graphics::Direct2D::{D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_MAP_OPTIONS_READ};
    let w = width.max(1);
    let h = height.max(1);
    let d2d_factory = create_d2d_factory()?;
    let dwrite_factory = create_dwrite_factory()?;
    let (d3d_device, _) = create_d3d11_device()?;
    let dxgi_device: IDXGIDevice = d3d_device.cast()?;
    let d2d_device = unsafe { d2d_factory.CreateDevice(&dxgi_device)? };
    let d2d_context = unsafe { d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)? };
    unsafe {
        d2d_context.SetDpi(dpi, dpi);
    }

    let target_props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: dpi,
        dpiY: dpi,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
        ..Default::default()
    };
    let target = unsafe {
        d2d_context.CreateBitmap(
            windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
                width: w,
                height: h,
            },
            None,
            0,
            &target_props,
        )?
    };
    let staging_props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: target_props.pixelFormat,
        dpiX: dpi,
        dpiY: dpi,
        bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
        ..Default::default()
    };
    let staging = unsafe {
        d2d_context.CreateBitmap(
            windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
                width: w,
                height: h,
            },
            None,
            0,
            &staging_props,
        )?
    };

    let mut brushes = BrushCache::new();
    let mut text_formats = TextFormatCache::new();
    unsafe {
        d2d_context.SetTarget(&target);
        d2d_context.BeginDraw();
        d2d_context.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE);
    }
    {
        let mut painter = Painter::new(
            &d2d_context,
            &d2d_factory,
            &dwrite_factory,
            &mut brushes,
            &mut text_formats,
            dpi,
        );
        draw(&mut painter);
    }
    unsafe {
        d2d_context.EndDraw(None, None)?;
        staging.CopyFromBitmap(None, &target, None)?;
        let mapped = staging.Map(D2D1_MAP_OPTIONS_READ)?;
        let mut out = vec![0u8; (w * h * 4) as usize];
        let row_bytes = (w * 4) as usize;
        for y in 0..h as usize {
            let src =
                std::slice::from_raw_parts(mapped.bits.add(y * mapped.pitch as usize), row_bytes);
            out[y * row_bytes..(y + 1) * row_bytes].copy_from_slice(src);
        }
        staging.Unmap()?;
        Ok(out)
    }
}

fn create_d2d_factory() -> Result<ID2D1Factory1> {
    let options = D2D1_FACTORY_OPTIONS::default();
    // SAFETY: Standard D2D1CreateFactory call.
    unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, Some(&options)) }
}

fn create_dwrite_factory() -> Result<IDWriteFactory> {
    // SAFETY: Standard DWriteCreateFactory call.
    unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }
}

fn create_d3d11_device() -> Result<(ID3D11Device, bool)> {
    let levels = [
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];
    let mut device: Option<ID3D11Device> = None;
    // Try Hardware GPU first
    // SAFETY: Standard D3D11CreateDevice call with BGRA support for Direct2D interop.
    let hw_res = unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
    };
    if hw_res.is_ok()
        && let Some(dev) = device
    {
        return Ok((dev, true));
    }

    // Reliable software WARP fallback
    let mut warp_dev: Option<ID3D11Device> = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_WARP,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut warp_dev),
            None,
            None,
        )?;
    }
    Ok((warp_dev.unwrap(), false))
}

fn create_pipeline(
    d3d_device: &ID3D11Device,
    d2d_factory: &ID2D1Factory1,
    hwnd: HWND,
    width: u32,
    height: u32,
    dpi: f32,
) -> Result<(
    ID2D1Device,
    ID2D1DeviceContext,
    IDXGISwapChain1,
    ID2D1Bitmap1,
)> {
    let dxgi_device: IDXGIDevice = d3d_device.cast()?;
    let d2d_device = unsafe { d2d_factory.CreateDevice(&dxgi_device)? };
    let d2d_context = unsafe { d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)? };
    let adapter = unsafe { dxgi_device.GetAdapter()? };
    let dxgi_factory: IDXGIFactory2 = unsafe { adapter.GetParent()? };

    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: width,
        Height: height,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        Stereo: false.into(),
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        Scaling: DXGI_SCALING_NONE,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        AlphaMode: DXGI_ALPHA_MODE_IGNORE,
        Flags: 0,
    };

    let swap_chain =
        unsafe { dxgi_factory.CreateSwapChainForHwnd(d3d_device, hwnd, &desc, None, None)? };
    let target = bind_swapchain_target(&swap_chain, &d2d_context, dpi)?;
    Ok((d2d_device, d2d_context, swap_chain, target))
}

fn bind_swapchain_target(
    swap_chain: &IDXGISwapChain1,
    d2d_context: &ID2D1DeviceContext,
    dpi: f32,
) -> Result<ID2D1Bitmap1> {
    let surface: IDXGISurface = unsafe { swap_chain.GetBuffer(0)? };
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_IGNORE,
        },
        dpiX: dpi,
        dpiY: dpi,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
        ..Default::default()
    };
    let bmp = unsafe { d2d_context.CreateBitmapFromDxgiSurface(&surface, Some(&props))? };
    unsafe {
        d2d_context.SetTarget(&bmp);
        d2d_context.SetDpi(dpi, dpi);
    }
    Ok(bmp)
}

#[inline]
pub(crate) fn d2d_color(c: ColorRgba) -> windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
    let [r, g, b, a] = c.to_f32_rgba();
    windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F { r, g, b, a }
}
