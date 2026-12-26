//! Saving pictures, and the limits and preview of very long ones.

use std::io::BufWriter;
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::bitmap::{Bitmap, PixelRows};
use crate::encode::{self, Format};
use crate::error::Result;
use crate::pdf;

/// Larger pictures need too much memory and many programs cannot open them, so they are saved as PDF only.
pub const MAX_IMAGE_PIXELS: usize = 50_000_000;
/// Rows of one part of the preview.
pub const PREVIEW_ROWS: usize = 800;

/// Name and pattern of the file types to offer when saving.
pub const IMAGE_FILTERS: [(&str, &str); 4] =
    [("PNG (*.png)", "*.png"), ("JPEG (*.jpg)", "*.jpg;*.jpeg"), ("BMP (*.bmp)", "*.bmp"), ("PDF (*.pdf)", "*.pdf")];
pub const PDF_FILTERS: [(&str, &str); 1] = [("PDF (*.pdf)", "*.pdf")];

pub fn is_pdf_only(picture: &dyn PixelRows) -> bool {
    picture.width() * picture.height() > MAX_IMAGE_PIXELS
}

/// Rows of every part of the preview. Load a part with [`preview`] while it is visible, and drop it afterwards.
pub fn preview_parts(picture: &dyn PixelRows) -> impl ExactSizeIterator<Item = Range<usize>> + use<> {
    let height = picture.height();
    (0..height.div_ceil(PREVIEW_ROWS)).map(move |i| i * PREVIEW_ROWS..((i + 1) * PREVIEW_ROWS).min(height))
}

pub fn preview(picture: &dyn PixelRows, rows: Range<usize>) -> Result<Bitmap> {
    Bitmap::from_rows(picture, rows.start, rows.len())
}

/// Suggested name with the current time. `extension` without the dot.
pub fn default_file_name(extension: &str) -> String {
    // SAFETY: no arguments.
    let t = unsafe { GetLocalTime() };
    format!(
        "MinimalAD_{:04}{:02}{:02}_{:02}{:02}{:02}.{extension}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

/// Saves a picture in the format of the file extension, PNG if it is another one. An existing file is only replaced
/// when everything was written. Hundreds of PDF pages take a while, so call it on a worker thread.
pub fn write(path: &Path, picture: &dyn PixelRows) -> Result<()> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let extension = path.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}-{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let temporary = path.with_file_name(name);
    let written = match extension.as_str() {
        "pdf" => write_pdf(&temporary, picture),
        "jpg" | "jpeg" => encode::to_file(picture, Format::Jpeg, &temporary),
        "bmp" => encode::to_file(picture, Format::Bmp, &temporary),
        _ => encode::to_file(picture, Format::Png, &temporary),
    };
    let result = written.and_then(|()| Ok(std::fs::rename(&temporary, path)?));
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

fn write_pdf(path: &Path, picture: &dyn PixelRows) -> Result<()> {
    pdf::write(&mut BufWriter::with_capacity(1 << 16, std::fs::File::create(path)?), picture)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode::tests::decode;

    #[test]
    fn saves_by_extension_and_leaves_nothing_behind_on_failure() {
        let folder = std::env::temp_dir().join(format!("minimalad-output-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let image = Bitmap::new(20, 10, (0..200).map(|i| 0xFF00_0000 | (i * 1000)).collect()).unwrap();
        for (name, start) in [
            ("a.PNG", &b"\x89PNG"[..]),
            ("a.jpeg", b"\xFF\xD8"),
            ("a.bmp", b"BM"),
            ("a.pdf", b"%PDF"),
            ("é中", b"\x89PNG"),
        ] {
            let path = folder.join(name);
            write(&path, &image).unwrap();
            assert!(std::fs::read(&path).unwrap().starts_with(start), "{name}");
        }
        assert_eq!(decode(&std::fs::read(folder.join("a.bmp")).unwrap()).pixels(), image.pixels());

        // JPEG allows 65535 rows. The file that is already there must survive.
        let tall = Bitmap::new(1, 70_000, vec![0; 70_000]).unwrap();
        let before = std::fs::read(folder.join("a.jpeg")).unwrap();
        assert!(write(&folder.join("a.jpeg"), &tall).is_err());
        assert_eq!(std::fs::read(folder.join("a.jpeg")).unwrap(), before);
        assert!(write(&folder.join("missing").join("a.png"), &image).is_err());
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 5);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn preview_covers_all_rows() {
        let image = Bitmap::new(2, 1700, (0..3400).collect()).unwrap();
        let parts: Vec<_> = preview_parts(&image).collect();
        assert_eq!(parts, [0..800, 800..1600, 1600..1700]);
        assert_eq!(preview(&image, parts[2].clone()).unwrap().pixels(), &image.pixels()[3200..]);
        assert!(!is_pdf_only(&image));
        let name = default_file_name("png");
        assert!(name.starts_with("MinimalAD_20") && name.len() == "MinimalAD_yyyyMMdd_HHmmss.png".len());
    }
}
