//! The picture of one window: a flip-model swap chain that is redrawn only where the scene changed.

use std::rc::Rc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{DXGI_STATUS_OCCLUDED, HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectComposition::{IDCompositionTarget, IDCompositionVisual};
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{Interface, Result};

use crate::geometry::{Rect, rect};
use crate::gpu::Gpu;
use crate::paint::Painter;
use crate::scene::{Color, Scene};
use crate::text::TextEngine;

const BUFFERS: u32 = 2;

pub struct Surface {
    painter: Painter,
    context: ID2D1DeviceContext,
    swap_chain: IDXGISwapChain1,
    /// Holds the picture on screen for see-through windows.
    _visual: Option<(IDCompositionTarget, IDCompositionVisual)>,
    gpu: Rc<Gpu>,
    size: (u32, u32),
    dpi: f32,
    /// What the other buffer still misses.
    previous: Rect,
    presented: u32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Frame {
    /// Time to record and submit the drawing commands.
    pub render: Duration,
    /// Including the wait for the display.
    pub total: Duration,
    /// Redrawn share of the window, 0 to 1.
    pub share: f32,
}

impl Surface {
    /// `see_through` allows transparent parts, such as rounded corners or the Mica backdrop.
    pub fn new(hwnd: HWND, size: (u32, u32), dpi: f32, see_through: bool, text: Rc<TextEngine>) -> Result<Self> {
        let gpu = Gpu::shared()?;
        let size = (size.0.max(1), size.1.max(1));
        let composition = gpu.composition.as_ref().filter(|_| see_through);
        let description = DXGI_SWAP_CHAIN_DESC1 {
            Width: size.0,
            Height: size.1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: BUFFERS,
            Scaling: DXGI_SCALING_STRETCH,
            // Sequential keeps the old buffers, which partial redraws build on.
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: if composition.is_some() {
                DXGI_ALPHA_MODE_PREMULTIPLIED
            } else {
                DXGI_ALPHA_MODE_IGNORE
            },
            ..Default::default()
        };
        // SAFETY: the description outlives the calls and `hwnd` belongs to this thread.
        unsafe {
            let (swap_chain, visual) = match composition {
                Some(device) => {
                    let chain =
                        gpu.factory.CreateSwapChainForComposition(&gpu.dxgi, &description, None::<&IDXGIOutput>)?;
                    let target = device.CreateTargetForHwnd(hwnd, true)?;
                    let visual = device.CreateVisual()?;
                    visual.SetContent(&chain)?;
                    target.SetRoot(&visual)?;
                    device.Commit()?;
                    (chain, Some((target, visual)))
                }
                None => {
                    let chain = gpu.factory.CreateSwapChainForHwnd(
                        &gpu.dxgi,
                        hwnd,
                        &description,
                        None,
                        None::<&IDXGIOutput>,
                    )?;
                    gpu.factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER)?;
                    (chain, None)
                }
            };
            let context = gpu.d2d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let painter = Painter::new(context.cast()?, text)?;
            let mut surface = Self {
                painter,
                context,
                swap_chain,
                _visual: visual,
                gpu,
                size,
                dpi,
                previous: Rect::EVERYTHING,
                presented: 0,
            };
            surface.attach()?;
            Ok(surface)
        }
    }

    fn attach(&mut self) -> Result<()> {
        let properties = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: if self._visual.is_some() {
                    D2D1_ALPHA_MODE_PREMULTIPLIED
                } else {
                    D2D1_ALPHA_MODE_IGNORE
                },
            },
            dpiX: self.dpi,
            dpiY: self.dpi,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        // SAFETY: buffer 0 always is the current back buffer of a flip-model chain in Direct3D 11.
        unsafe {
            let buffer: IDXGISurface = self.swap_chain.GetBuffer(0)?;
            let target = self.context.CreateBitmapFromDxgiSurface(&buffer, Some(&properties))?;
            self.context.SetTarget(&target);
            self.context.SetDpi(self.dpi, self.dpi);
        }
        self.previous = Rect::EVERYTHING;
        self.presented = 0;
        Ok(())
    }

    pub fn resize(&mut self, size: (u32, u32), dpi: f32) -> Result<()> {
        let size = (size.0.max(1), size.1.max(1));
        if size == self.size && dpi == self.dpi {
            return Ok(());
        }
        // SAFETY: the target is released first, as ResizeBuffers requires.
        unsafe {
            self.context.SetTarget(None::<&ID2D1Image>);
            if size != self.size {
                self.swap_chain.ResizeBuffers(0, size.0, size.1, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
            }
        }
        (self.size, self.dpi) = (size, dpi);
        self.attach()
    }

    pub fn is_hardware(&self) -> bool {
        self.gpu.hardware
    }

    pub fn gpu(&self) -> &Rc<Gpu> {
        &self.gpu
    }

    /// Draws the part `changed` of the scene and shows it. An error means that the surface must be created again.
    pub fn render(&mut self, scene: &Scene, changed: Rect, clear: Color, vsync: bool) -> Result<Frame> {
        let begun = Instant::now();
        let scale = self.dpi / 96.0;
        let whole = rect(0.0, 0.0, self.size.0 as f32 / scale, self.size.1 as f32 / scale);
        let full = self.presented < BUFFERS;
        let now = if full { whole } else { grow_to_pixels(&changed, scale).intersect(&whole) };
        if now.is_empty() {
            return Ok(Frame::default());
        }
        // This buffer is two frames old, so it also misses what the last frame changed.
        let area = now.union(&self.previous.intersect(&whole));
        // SAFETY: drawing calls are inside BeginDraw / EndDraw; the present parameters outlive the call.
        unsafe {
            self.context.BeginDraw();
            let drawn = self.painter.draw(scene, &area, clear);
            self.context.EndDraw(None, None)?;
            drawn?;
            let render = begun.elapsed();

            let mut dirty = RECT {
                left: (now.x * scale).round() as i32,
                top: (now.y * scale).round() as i32,
                right: ((now.right() * scale).round() as i32).min(self.size.0 as i32),
                bottom: ((now.bottom() * scale).round() as i32).min(self.size.1 as i32),
            };
            let mut parameters = DXGI_PRESENT_PARAMETERS::default();
            if !full {
                parameters.DirtyRectsCount = 1;
                parameters.pDirtyRects = &mut dirty;
            }
            let shown = self.swap_chain.Present1(u32::from(vsync), DXGI_PRESENT(0), &parameters);
            if shown != DXGI_STATUS_OCCLUDED {
                shown.ok()?;
            }
            self.previous = now;
            self.presented = self.presented.saturating_add(1);
            Ok(Frame { render, total: begun.elapsed(), share: area.w * area.h / (whole.w * whole.h) })
        }
    }
}

/// Outward to whole pixels, so that neither the clip nor the dirty rectangle cuts one in half.
fn grow_to_pixels(area: &Rect, scale: f32) -> Rect {
    if area.is_empty() {
        return Rect::EMPTY;
    }
    let (x, y) = ((area.x * scale).floor() / scale, (area.y * scale).floor() / scale);
    let (r, b) = ((area.right() * scale).ceil() / scale, (area.bottom() * scale).ceil() / scale);
    rect(x, y, r - x, b - y)
}
