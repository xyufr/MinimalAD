//! Software-drawn pictures in system memory: for the taskbar window, small overlays, icons and exports.
//!
//! These windows are tiny and change once a second. A swap chain would keep a graphics device, and with it tens of
//! megabytes, alive for them.

use std::rc::Rc;

use windows::Win32::Foundation::{HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow};
use windows::core::{Error, Interface, Result};

use crate::geometry::{Rect, rect};
use crate::gpu::d2d_factory;
use crate::paint::Painter;
use crate::scene::{Color, Scene};
use crate::text::TextEngine;

struct Section {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    size: (i32, i32),
}

impl Section {
    fn new(size: (i32, i32)) -> Result<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size.0,
                biHeight: -size.1,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: on every path either all objects are owned by the result or they are deleted here.
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return Err(Error::from_thread());
            }
            let mut bits = std::ptr::null_mut();
            match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bitmap) if !bits.is_null() => {
                    let old = SelectObject(dc, bitmap.into());
                    Ok(Self { dc, bitmap, old, bits: bits.cast(), size })
                }
                other => {
                    let _ = DeleteDC(dc);
                    Err(other.err().unwrap_or_else(Error::from_thread))
                }
            }
        }
    }
}

impl Drop for Section {
    fn drop(&mut self) {
        // SAFETY: the objects are owned, and the bitmap is taken out of the DC before it is deleted.
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// A reusable off-screen picture.
pub struct Layered {
    // Dropped before the section it draws into.
    painter: Painter,
    target: ID2D1DCRenderTarget,
    section: Section,
}

impl Layered {
    pub fn new(size: (i32, i32), text: Rc<TextEngine>) -> Result<Self> {
        let section = Section::new((size.0.max(1), size.1.max(1)))?;
        let properties = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let factory: ID2D1Factory = d2d_factory()?.cast()?;
        // SAFETY: the properties live during the call.
        let target = unsafe { factory.CreateDCRenderTarget(&properties) }?;
        let painter = Painter::new(target.cast()?, text)?;
        Ok(Self { painter, target, section })
    }

    pub fn size(&self) -> (i32, i32) {
        self.section.size
    }

    /// Draws the whole scene. Sizes in the scene are multiplied by `dpi / 96`.
    pub fn draw(&mut self, scene: &Scene, dpi: f32, clear: Color) -> Result<()> {
        let (w, h) = self.section.size;
        let scale = dpi / 96.0;
        let area: Rect = rect(0.0, 0.0, w as f32 / scale, h as f32 / scale);
        // SAFETY: the DC stays selected with its bitmap for the life of `section`.
        unsafe {
            self.target.BindDC(self.section.dc, &RECT { left: 0, top: 0, right: w, bottom: h })?;
            self.target.SetDpi(dpi, dpi);
            self.target.BeginDraw();
            let drawn = self.painter.draw(scene, &area, clear);
            self.target.EndDraw(None, None)?;
            drawn
        }
    }

    /// Premultiplied BGRA, top row first, without gaps between rows.
    pub fn pixels(&self) -> &[u8] {
        let (w, h) = self.section.size;
        // SAFETY: a 32-bit DIB section of this size has exactly this many bytes, and GDI is done with it after the flush.
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts(self.section.bits, w as usize * h as usize * 4)
        }
    }

    /// Shows the picture in an ordinary window, without transparency.
    pub fn copy_to(&self, hwnd: HWND) -> Result<()> {
        let (w, h) = self.section.size;
        // SAFETY: the window's DC is released here, and the picture stays selected in its own.
        unsafe {
            let dc = GetDC(Some(hwnd));
            let copied = BitBlt(dc, 0, 0, w, h, Some(self.section.dc), 0, 0, SRCCOPY);
            ReleaseDC(Some(hwnd), dc);
            copied
        }
    }

    /// Shows the picture in a window with `WS_EX_LAYERED`, moving it to `position` when given.
    pub fn show(&self, hwnd: HWND, position: Option<(i32, i32)>, opacity: u8) -> Result<()> {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: opacity,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let size = SIZE { cx: self.section.size.0, cy: self.section.size.1 };
        let to = position.map(|(x, y)| POINT { x, y });
        // SAFETY: every pointer refers to a local that outlives the call.
        unsafe {
            UpdateLayeredWindow(
                hwnd,
                None,
                to.as_ref().map(|p| p as *const _),
                Some(&size),
                Some(self.section.dc),
                Some(&POINT::default()),
                Default::default(),
                Some(&blend),
                ULW_ALPHA,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::pt;
    use crate::scene::{Fill, Picture};
    use crate::text::TextStyle;

    fn pixel(picture: &Layered, x: usize, y: usize) -> [u8; 4] {
        let at = (y * picture.size().0 as usize + x) * 4;
        picture.pixels()[at..at + 4].try_into().unwrap()
    }

    #[test]
    fn draws_every_kind_of_command() {
        let mut picture = Layered::new((100, 100), TextEngine::new().unwrap()).unwrap();
        let mut s = Scene::new();
        let red = Color::rgb(0xFF0000);
        s.fill(rect(0.0, 0.0, 50.0, 50.0), red);
        let stops = [(0.0, red), (0.5, red), (1.0, red)];
        s.rounded(
            rect(50.0, 0.0, 50.0, 50.0),
            8.0,
            Fill::Gradient { from: (0.0, 0.0), to: (1.0, 0.0), stops },
            Some((1.0, Color::BLACK)),
        );
        s.push_clip(rect(0.0, 50.0, 50.0, 50.0), 10.0);
        s.fill(rect(0.0, 50.0, 50.0, 50.0), Color::rgb(0x0000FF));
        s.pop_clip();
        let blue: std::sync::Arc<[u8]> = [255u8, 0, 0, 255].repeat(4).into();
        let pixels = Picture::new(2, 2, blue).unwrap();
        s.picture(rect(60.0, 60.0, 30.0, 30.0), &pixels, rect(0.0, 0.0, 2.0, 2.0), false, 1.0);
        s.arc(pt(25.0, 25.0), 10.0, 0.0, 0.3, 3.0, Color::WHITE);
        s.shadow(rect(20.0, 20.0, 5.0, 5.0), 3.0, 4.0, Color::BLACK);
        s.path(rect(0.0, 0.0, 10.0, 10.0), 24.0, "M2 2h20v20h-20z", Some(Color::WHITE), Some((1.0, Color::BLACK)));
        s.curve([pt(0.0, 90.0), pt(10.0, 80.0)].into(), true, 1.0, red, Some((99.0, red)));
        s.text(rect(0.0, 0.0, 100.0, 20.0), "Text", TextStyle::default(), Color::BLACK);
        picture.draw(&s, 96.0, Color::TRANSPARENT).unwrap();
        assert_eq!(pixel(&picture, 40, 40), [0, 0, 255, 255]);
        assert_eq!(pixel(&picture, 75, 25), [0, 0, 255, 255]);
        assert_eq!(pixel(&picture, 40, 75), [255, 0, 0, 255]);
        assert_eq!(pixel(&picture, 0, 50), [0, 0, 0, 0], "the corner is cut off");
        assert_eq!(pixel(&picture, 75, 75), [255, 0, 0, 255]);
        assert_eq!(pixel(&picture, 97, 97), [0, 0, 0, 0]);
    }

    #[test]
    fn fills_shapes_with_pictures_and_leaves_areas_out() {
        use crate::scene::Brushed;
        let mut target = Layered::new((40, 40), TextEngine::new().unwrap()).unwrap();
        let mut s = Scene::new();
        let two: std::sync::Arc<[u8]> = [[255u8, 0, 0, 255], [0, 0, 255, 255]].concat().into();
        let picture = Picture::shared(2, 1, std::sync::Arc::new(two)).unwrap();
        let keep = [(rect(0.0, 0.0, 5.0, 40.0), false)].into();
        s.brushed(Brushed::Rect(rect(0.0, 0.0, 40.0, 10.0)), &picture, pt(0.0, 0.0), 20.0, false, keep);
        let points = [pt(10.0, 25.0), pt(30.0, 25.0)].into();
        s.brushed(Brushed::Stroke { points, width: 6.0 }, &picture, pt(0.0, 0.0), 20.0, false, [].into());
        s.brushed(Brushed::Ellipse(rect(0.0, 30.0, 10.0, 10.0)), &picture, pt(0.0, 0.0), 20.0, false, [].into());
        target.draw(&s, 96.0, Color::TRANSPARENT).unwrap();
        assert_eq!(pixel(&target, 4, 5), [0; 4]);
        assert_eq!(pixel(&target, 5, 5), [255, 0, 0, 255]);
        assert_eq!(pixel(&target, 19, 5), [255, 0, 0, 255]);
        assert_eq!(pixel(&target, 20, 5), [0, 0, 255, 255]);
        assert_eq!(pixel(&target, 12, 25), [255, 0, 0, 255]);
        assert_eq!(pixel(&target, 28, 25), [0, 0, 255, 255]);
        assert_eq!(pixel(&target, 12, 30), [0; 4]);
        assert_eq!(pixel(&target, 5, 35), [255, 0, 0, 255]);
        assert_eq!(pixel(&target, 0, 30), [0; 4]);
    }

    #[test]
    fn scales_with_the_display() {
        let mut picture = Layered::new((20, 20), TextEngine::new().unwrap()).unwrap();
        let mut s = Scene::new();
        s.fill(rect(0.0, 0.0, 5.0, 5.0), Color::WHITE);
        picture.draw(&s, 192.0, Color::BLACK).unwrap();
        assert_eq!(pixel(&picture, 9, 9), [255; 4]);
        assert_eq!(pixel(&picture, 10, 10), [0, 0, 0, 255]);
    }
}
