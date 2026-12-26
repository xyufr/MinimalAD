//! Large see-through windows without large bitmaps.
//!
//! A dimmed screen is one pixel that the desktop compositor stretches. Only texts and symbols have bitmaps of their
//! size, so the overlay costs about the same on any screen, and all parts move in the same frame.

use std::cell::RefCell;

use minimalad_recording::PixelRect;
use minimalad_toolkit::renderer::layered::Layered;
use minimalad_toolkit::{Color, Scene};
use windows::Win32::Foundation::{HMODULE, HWND, POINT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM};
use windows::Win32::Graphics::Dxgi::{IDXGIAdapter, IDXGIDevice};
use windows::core::{Error, Interface, Result};
use windows_numerics::Matrix3x2;

pub struct Layers {
    root: IDCompositionVisual,
    device: IDCompositionDevice,
    context: ID3D11DeviceContext,
    /// Dropped last. In any other order dcomp.dll never lets go of the graphics device.
    _target: IDCompositionTarget,
}

/// One part of the picture. Later ones are above earlier ones.
pub struct Layer {
    visual: IDCompositionVisual,
    /// Size of the bitmap.
    size: RefCell<(i32, i32)>,
}

/// Something to show in layers.
#[derive(Clone)]
pub struct Bitmap {
    surface: IDCompositionSurface,
    pub size: (i32, i32),
}

impl Layers {
    pub fn new(hwnd: HWND) -> Result<Self> {
        let mut device = None;
        // The graphics card stretches the pictures in any case. This device only fills them, and as software it is
        // ready in a fraction of the time and memory of a driver.
        // SAFETY: the out pointer is valid; COM calls on live objects; the window belongs to this thread.
        unsafe {
            D3D11CreateDevice(
                None::<&IDXGIAdapter>,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )?;
            let d3d: ID3D11Device = device.ok_or_else(Error::empty)?;
            let dxgi: IDXGIDevice = d3d.cast()?;
            let context = d3d.GetImmediateContext()?;
            let device: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
            let target = device.CreateTargetForHwnd(hwnd, true)?;
            let root = device.CreateVisual()?;
            // Sharp edges at whole pixels.
            root.SetBorderMode(DCOMPOSITION_BORDER_MODE_HARD)?;
            root.SetBitmapInterpolationMode(DCOMPOSITION_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR)?;
            target.SetRoot(&root)?;
            Ok(Self { _target: target, root, device, context })
        }
    }

    /// An empty layer above all others.
    pub fn add(&self) -> Result<Layer> {
        // SAFETY: as above. Without a reference, "not above" means in front of all.
        unsafe {
            let visual = self.device.CreateVisual()?;
            self.root.AddVisual(&visual, false, None::<&IDCompositionVisual>)?;
            Ok(Layer { visual, size: RefCell::new((1, 1)) })
        }
    }

    fn bitmap(&self, size: (i32, i32), pixels: &[u8]) -> Result<Bitmap> {
        let (w, h) = (size.0.max(1) as u32, size.1.max(1) as u32);
        assert!(pixels.len() >= w as usize * h as usize * 4);
        // SAFETY: the pixels cover the whole box, which lies in the part of the texture that BeginDraw hands out.
        unsafe {
            let surface = self.device.CreateSurface(w, h, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_PREMULTIPLIED)?;
            let mut at = POINT::default();
            let texture: ID3D11Texture2D = surface.BeginDraw(None, &mut at)?;
            let (x, y) = (at.x as u32, at.y as u32);
            let part = D3D11_BOX { left: x, top: y, front: 0, right: x + w, bottom: y + h, back: 1 };
            let resource: ID3D11Resource = texture.cast()?;
            self.context.UpdateSubresource(&resource, 0, Some(&part), pixels.as_ptr().cast(), w * 4, 0);
            surface.EndDraw()?;
            Ok(Bitmap { surface, size: (w as i32, h as i32) })
        }
    }

    /// One pixel, for [`Layer::stretch`].
    pub fn color(&self, color: Color) -> Result<Bitmap> {
        let [a, r, g, b] = color.channels();
        let premultiplied = |c: u8| (u16::from(c) * u16::from(a) / 255) as u8;
        self.bitmap((1, 1), &[premultiplied(b), premultiplied(g), premultiplied(r), a])
    }

    /// A small picture, drawn by the CPU. `size` is in device pixels, the scene in units.
    pub fn picture(&self, size: (i32, i32), scale: f64, scene: &Scene) -> Result<Bitmap> {
        let mut picture = Layered::new(size, minimalad_toolkit::window::text_engine())?;
        picture.draw(scene, 96.0 * scale as f32, Color::TRANSPARENT)?;
        self.bitmap(picture.size(), picture.pixels())
    }

    /// Shows all changes at once.
    pub fn commit(&self) -> Result<()> {
        // SAFETY: plain call on a live object.
        unsafe { self.device.Commit() }
    }
}

impl Layer {
    pub fn set(&self, bitmap: Option<&Bitmap>) -> Result<()> {
        // SAFETY: as above.
        unsafe {
            match bitmap {
                Some(b) => {
                    *self.size.borrow_mut() = b.size;
                    self.visual.SetContent(&b.surface)
                }
                None => self.visual.SetContent(None::<&windows::core::IUnknown>),
            }
        }
    }

    /// Stretches the bitmap over `r`, in pixels of the window. An empty rectangle hides it.
    pub fn stretch(&self, r: &PixelRect) -> Result<()> {
        let (w, h) = *self.size.borrow();
        let (width, height) = if r.is_empty() { (0, 0) } else { (r.width, r.height) };
        let matrix = Matrix3x2 {
            m11: width as f32 / w as f32,
            m12: 0.0,
            m21: 0.0,
            m22: height as f32 / h as f32,
            m31: r.x as f32,
            m32: r.y as f32,
        };
        // SAFETY: the matrix lives during the call.
        unsafe { self.visual.SetTransform2(&matrix) }
    }
}
