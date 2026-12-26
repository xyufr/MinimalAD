//! PNG, JPEG and BMP through the Windows Imaging Component, a few rows at a time.

use std::ops::Range;
use std::path::Path;

use minimalad_win32::shell::{COINIT_MULTITHREADED, ComApartment};
use minimalad_win32::wide;
use windows::Win32::Foundation::GENERIC_WRITE;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::StructuredStorage::{IPropertyBag2, PROPBAG2};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, IStream, STATFLAG_NONAME, STATSTG, STREAM_SEEK_SET,
};
use windows::Win32::System::Variant::{VARIANT, VT_R4, VT_UI1};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{Error, GUID, HRESULT, PCWSTR, PWSTR};

use crate::bitmap::{self, PixelRows};
use crate::error::{CaptureError, Result};

/// `WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT`
const UNSUPPORTED_FORMAT: HRESULT = HRESULT(0x8898_2F80_u32 as i32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Png,
    /// Quality 95 of 100.
    Jpeg,
    Bmp,
}

impl Format {
    fn container(self) -> GUID {
        match self {
            Format::Png => GUID_ContainerFormatPng,
            Format::Jpeg => GUID_ContainerFormatJpeg,
            Format::Bmp => GUID_ContainerFormatBmp,
        }
    }
}

/// COM and the imaging factory for one operation.
pub struct Imaging {
    // Released before the apartment.
    factory: IWICImagingFactory,
    _com: ComApartment,
}

impl Imaging {
    pub fn new() -> Result<Self> {
        // Keeps the apartment the thread already has.
        let com = ComApartment::new(COINIT_MULTITHREADED);
        // SAFETY: COM is initialized on this thread, by us or by the caller.
        let factory = unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? };
        Ok(Self { factory, _com: com })
    }

    pub fn factory(&self) -> &IWICImagingFactory {
        &self.factory
    }
}

/// Writes a file. An existing one is replaced only when the new one is complete, see [`crate::output::write`].
pub fn to_file(image: &dyn PixelRows, format: Format, path: &Path) -> Result<()> {
    let imaging = Imaging::new()?;
    let path = wide(path);
    // SAFETY: the path is null-terminated.
    let stream = unsafe {
        let stream = imaging.factory.CreateStream()?;
        stream.InitializeFromFilename(PCWSTR(path.as_ptr()), GENERIC_WRITE.0)?;
        stream
    };
    encode(&imaging, &stream, image, 0..image.height(), format)
}

pub fn to_memory(image: &dyn PixelRows, format: Format) -> Result<Vec<u8>> {
    rows_to_memory(image, 0..image.height(), format)
}

/// Encodes only some rows.
pub(crate) fn rows_to_memory(image: &dyn PixelRows, rows: Range<usize>, format: Format) -> Result<Vec<u8>> {
    let imaging = Imaging::new()?;
    // SAFETY: a new stream without initial data.
    let stream = unsafe { SHCreateMemStream(None) }.ok_or(CaptureError::OutOfMemory)?;
    encode(&imaging, &stream, image, rows, format)?;
    let mut stat = STATSTG::default();
    // SAFETY: the buffer has the size the stream reports, and `read` receives how much of it was filled.
    unsafe {
        stream.Stat(&mut stat, STATFLAG_NONAME)?;
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        let mut data = Vec::new();
        data.try_reserve_exact(stat.cbSize as usize).map_err(|_| CaptureError::OutOfMemory)?;
        data.resize(stat.cbSize as usize, 0);
        let mut read = 0;
        stream.Read(data.as_mut_ptr().cast(), data.len() as u32, Some(&mut read)).ok()?;
        data.truncate(read as usize);
        Ok(data)
    }
}

fn encode(
    imaging: &Imaging,
    stream: &IStream,
    image: &dyn PixelRows,
    rows: Range<usize>,
    format: Format,
) -> Result<()> {
    let width = image.width();
    // SAFETY: COM calls with valid arguments; every row buffer has the stride and size that is passed.
    unsafe {
        let encoder = imaging.factory.CreateEncoder(&format.container(), std::ptr::null())?;
        encoder.Initialize(stream, WICBitmapEncoderNoCache)?;
        let (mut frame, mut options) = (None, None);
        encoder.CreateNewFrame(&mut frame, &mut options)?;
        let frame = frame.ok_or(CaptureError::OutOfMemory)?;
        if let Some(options) = &options {
            set_options(options, format)?;
        }
        frame.Initialize(options.as_ref())?;
        frame.SetSize(width as u32, rows.len() as u32)?;
        frame.SetResolution(96.0, 96.0)?;
        // Without alpha, because some programs show pictures with an alpha channel wrongly.
        let mut pixel_format = GUID_WICPixelFormat24bppBGR;
        frame.SetPixelFormat(&mut pixel_format)?;
        if pixel_format != GUID_WICPixelFormat24bppBGR {
            return Err(Error::from_hresult(UNSUPPORTED_FORMAT).into());
        }

        let stride = (width * 3).next_multiple_of(4);
        let block = (262_144 / width).clamp(1, 256);
        let mut source = bitmap::allocate(width, block.min(rows.len()))?;
        let mut packed = vec![0u8; stride * block.min(rows.len())];
        let mut y = rows.start;
        while y < rows.end {
            let count = block.min(rows.end - y);
            let source = &mut source[..count * width];
            image.copy_rows(y, count, source)?;
            for (row, out) in source.chunks_exact(width).zip(packed.chunks_exact_mut(stride)) {
                bitmap::to_bgr24(row, out);
            }
            frame.WritePixels(count as u32, stride as u32, &packed[..count * stride])?;
            y += count;
        }
        frame.Commit()?;
        encoder.Commit()?;
    }
    Ok(())
}

/// # Safety
/// `options` must be the ones of a new frame of this format.
unsafe fn set_options(options: &IPropertyBag2, format: Format) -> Result<()> {
    let (name, value) = match format {
        // The difference from the row above suits screenshots, and is much faster than trying all filters.
        Format::Png => ("FilterOption", variant(VT_UI1, |v| v.bVal = WICPngFilterUp.0 as u8)),
        Format::Jpeg => ("ImageQuality", variant(VT_R4, |v| v.fltVal = 0.95)),
        Format::Bmp => return Ok(()),
    };
    let mut name = wide(name);
    let property = PROPBAG2 { pstrName: PWSTR(name.as_mut_ptr()), ..Default::default() };
    // SAFETY: one property with one value; both outlive the call.
    unsafe { options.Write(1, &property, &value)? };
    Ok(())
}

fn variant(
    kind: windows::Win32::System::Variant::VARENUM,
    set: impl FnOnce(&mut windows::Win32::System::Variant::VARIANT_0_0_0),
) -> VARIANT {
    let mut value = VARIANT::default();
    // SAFETY: an empty variant; the caller sets the member that belongs to `kind`, which is a plain number.
    let inner = unsafe { &mut *value.Anonymous.Anonymous };
    inner.vt = kind;
    set(&mut inner.Anonymous);
    value
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::bitmap::{Bitmap, OPAQUE};
    use crate::test_page::*;

    pub fn decode(data: &[u8]) -> Bitmap {
        let imaging = Imaging::new().unwrap();
        // SAFETY: the buffer has the size of the picture in 32-bit pixels.
        unsafe {
            let stream = SHCreateMemStream(Some(data)).unwrap();
            let decoder = imaging
                .factory
                .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
                .unwrap();
            let frame = decoder.GetFrame(0).unwrap();
            let source = WICConvertBitmapSource(&GUID_WICPixelFormat32bppBGRA, &frame).unwrap();
            let (mut width, mut height) = (0, 0);
            source.GetSize(&mut width, &mut height).unwrap();
            let mut pixels = bitmap::allocate(width as usize, height as usize).unwrap();
            source.CopyPixels(std::ptr::null(), width * 4, bitmap::as_bytes_mut(&mut pixels)).unwrap();
            Bitmap::new(width as usize, height as usize, pixels).unwrap()
        }
    }

    #[test]
    fn png_and_bmp_are_lossless_and_jpeg_is_close() {
        let mut random = Random::new(4);
        // Not a multiple of four, so that rows need padding.
        let pixels = (0..301 * 77).map(|_| random.next(0x100_0000) as u32 | OPAQUE).collect();
        let image = Bitmap::new(301, 77, pixels).unwrap();
        for format in [Format::Png, Format::Bmp] {
            assert!(decode(&to_memory(&image, format).unwrap()).pixels() == image.pixels(), "{format:?}");
        }
        let page = Bitmap::new(PAGE_WIDTH, 500, create_page(500).iter().map(|p| p | OPAQUE).collect()).unwrap();
        let jpeg = decode(&to_memory(&page, Format::Jpeg).unwrap());
        let distance: u64 = jpeg.bytes().iter().zip(page.bytes()).map(|(a, b)| a.abs_diff(*b) as u64).sum();
        assert!(distance / (jpeg.bytes().len() as u64) < 6);
    }

    #[test]
    fn long_pictures_are_encoded_from_parts() {
        let page = create_page(3000);
        let mut stitcher = crate::ScrollStitcher::new(take_frame(&page, 0, 400, 0, 0)).unwrap();
        for scroll in (200..=2600).step_by(200) {
            stitcher.add(&take_frame(&page, scroll, 400, 0, 0), 200, 1.0).unwrap();
        }
        let expected = Bitmap::from_rows(&stitcher, 0, stitcher.height()).unwrap();
        let decoded = decode(&to_memory(&stitcher, Format::Png).unwrap());
        assert_eq!(decoded.height(), 3000);
        assert!(decoded.pixels().iter().zip(expected.pixels()).all(|(a, b)| *a == *b | OPAQUE));
    }
}
