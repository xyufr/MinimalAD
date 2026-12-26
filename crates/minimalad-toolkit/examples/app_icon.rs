//! Writes the program icon: `cargo run -p minimalad-toolkit --example app_icon -- assets/icons/app.ico`

use minimalad_toolkit::renderer::layered::Layered;
use minimalad_toolkit::{Color, Fill, Scene, icons, rect, window};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{Interface, Result};

fn draw(size: i32) -> Result<Vec<u8>> {
    let mut scene = Scene::new();
    let all = rect(0.0, 0.0, 24.0, 24.0);
    // Small sizes use the whole square and thicker lines, or the check mark would blur away.
    let small = size <= 32;
    let square = if small { all } else { all.inset(1.0) };
    let stops = [(0.0, Color::rgb(0x4A7CF0)), (0.5, Color::rgb(0x2459DD)), (1.0, Color::rgb(0x1B45B0))];
    scene.rounded(square, square.w * 0.24, Fill::Gradient { from: (0.0, 0.0), to: (1.0, 1.0), stops }, None);
    let inner = square.inset(if small { 2.6 } else { 4.4 });
    scene.path(inner, 24.0, icons::LOGO_SHIELD, Some(Color::WHITE), None);
    let width = if small { 3.0 } else { 2.3 } * inner.w / 24.0;
    scene.path(inner, 24.0, icons::LOGO_CHECK, None, Some((width, Color::rgb(0x2459DD))));
    let mut picture = Layered::new((size, size), window::text_engine())?;
    picture.draw(&scene, 96.0 * size as f32 / 24.0, Color::TRANSPARENT)?;
    Ok(picture.pixels().to_vec())
}

fn png(pixels: &[u8], size: u32) -> Result<Vec<u8>> {
    // SAFETY: the buffer has the size given and outlives the calls.
    unsafe {
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let source =
            factory.CreateBitmapFromMemory(size, size, &GUID_WICPixelFormat32bppPBGRA, size * 4, pixels)?;
        let stream = SHCreateMemStream(None).expect("memory");
        let encoder = factory.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.expect("a new frame");
        frame.Initialize(None)?;
        frame.SetSize(size, size)?;
        let mut format = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut format)?;
        let converted = WICConvertBitmapSource(&format, &source.cast::<IWICBitmapSource>()?)?;
        frame.WriteSource(&converted, std::ptr::null())?;
        frame.Commit()?;
        encoder.Commit()?;
        let mut length = 0;
        stream.Seek(0, windows::Win32::System::Com::STREAM_SEEK_END, Some(&mut length))?;
        stream.Seek(0, windows::Win32::System::Com::STREAM_SEEK_SET, None)?;
        let mut bytes = vec![0u8; length as usize];
        stream.Read(bytes.as_mut_ptr().cast(), length as u32, None).ok()?;
        Ok(bytes)
    }
}

fn main() -> Result<()> {
    window::initialize();
    let path = std::env::args().nth(1).expect("path of the icon file");
    let sizes = [16, 20, 24, 32, 40, 48, 64, 256];
    let pictures = sizes.iter().map(|s| png(&draw(*s)?, *s as u32)).collect::<Result<Vec<_>>>()?;
    let mut file = vec![0, 0, 1, 0, sizes.len() as u8, 0];
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (size, picture) in sizes.iter().zip(&pictures) {
        let side = *size as u8; // 256 becomes 0, as the format wants.
        file.extend([side, side, 0, 0, 1, 0, 32, 0]);
        file.extend((picture.len() as u32).to_le_bytes());
        file.extend(offset.to_le_bytes());
        offset += picture.len() as u32;
    }
    file.extend(pictures.concat());
    std::fs::write(&path, file).expect("the icon can be written");
    if let Some(preview) = std::env::args().nth(2) {
        std::fs::write(preview, pictures.last().expect("one picture")).expect("the preview can be written");
    }
    Ok(())
}
