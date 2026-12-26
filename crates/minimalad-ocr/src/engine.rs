use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use minimalad_capture::encode::Imaging;
use minimalad_capture::geometry::PixelRect;
use minimalad_capture::{Bitmap, CaptureError, pdf};
use windows::Foundation::AsyncStatus;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::Buffer;
use windows::Win32::Graphics::Imaging::{GUID_WICPixelFormat32bppBGR, WICBitmapInterpolationModeLinear};
use windows::Win32::System::Com::CoIncrementMTAUsage;
use windows::Win32::System::WinRT::IBufferByteAccess;
use windows::core::{Error, HSTRING, Interface};

use crate::text::clean_line;

const MAX_ENLARGED_PIXELS: f64 = 16_000_000.0;
/// The C# version enlarges three times. For rendered text of 12 to 30 pixels, twice with linear interpolation gave fewer
/// mistakes in English, French and Chinese.
const MAX_SCALE: f64 = 2.0;
const MARGIN: usize = 40;

/// A language whose recognizer is installed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Language {
    pub tag: String,
    pub native_name: String,
}

#[derive(Debug)]
pub enum OcrError {
    /// The caller set the cancel flag.
    Canceled,
    NoRecognizer(String),
    Windows(Error),
    Picture(CaptureError),
}

impl fmt::Display for OcrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OcrError::Canceled => f.write_str("Text recognition was canceled."),
            OcrError::NoRecognizer(tag) => write!(f, "No recognizer for {tag}."),
            // The same wording for codes without a system text.
            OcrError::Windows(e) => write!(f, "{}", CaptureError::Windows(e.clone())),
            OcrError::Picture(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for OcrError {}

impl From<Error> for OcrError {
    fn from(e: Error) -> Self {
        OcrError::Windows(e)
    }
}

impl From<CaptureError> for OcrError {
    fn from(e: CaptureError) -> Self {
        OcrError::Picture(e)
    }
}

/// Makes COM usable on every thread until the program ends. The `windows` crate keeps the class factories it used, and
/// they would point into unloaded libraries once the last thread left COM.
fn start_com() -> Result<(), OcrError> {
    static STARTED: Mutex<bool> = Mutex::new(false);
    let mut started = STARTED.lock().unwrap_or_else(PoisonError::into_inner);
    if !*started {
        // SAFETY: never undone on purpose.
        unsafe { CoIncrementMTAUsage()? };
        *started = true;
    }
    Ok(())
}

/// Languages whose recognizer is installed; users add more in the Windows language settings.
pub fn languages() -> Result<Vec<Language>, OcrError> {
    start_com()?;
    let mut all = Vec::new();
    for language in OcrEngine::AvailableRecognizerLanguages()? {
        all.push(Language {
            tag: language.LanguageTag()?.to_string_lossy(),
            native_name: language.NativeName()?.to_string_lossy(),
        });
    }
    Ok(all)
}

/// Recognizes the text of a picture, one line of text per line. Blocks, so call it on a worker thread; setting
/// `cancel` ends it soon with [`OcrError::Canceled`].
pub fn recognize(image: &Bitmap, language_tag: &str, cancel: &AtomicBool) -> Result<String, OcrError> {
    start_com()?;
    let max_size = OcrEngine::MaxImageDimension()? as usize;
    let language = windows::Globalization::Language::CreateLanguage(&HSTRING::from(language_tag))?;
    // Windows returns nothing instead of an error, which arrives here as an error with a success code.
    let engine = OcrEngine::TryCreateFromLanguage(&language)
        .map_err(|e| if e.code().is_ok() { OcrError::NoRecognizer(language_tag.to_owned()) } else { e.into() })?;

    let mut lines = Vec::new();
    for part in split(image, max_size)? {
        if cancel.load(Ordering::Relaxed) {
            return Err(OcrError::Canceled);
        }
        let operation = {
            let bitmap = prepare(&part, max_size)?;
            engine.RecognizeAsync(&bitmap)?
        };
        while operation.Status()? == AsyncStatus::Started {
            if cancel.load(Ordering::Relaxed) {
                let _ = operation.Cancel();
                return Err(OcrError::Canceled);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        for line in operation.GetResults()?.Lines()? {
            lines.push(clean_line(&line.Text()?.to_string_lossy()));
        }
    }
    Ok(lines.join("\r\n"))
}

/// Cuts a picture that is taller than the recognizer accepts, between two lines of text. Shrinking it, as a wide one,
/// would make the text unreadable.
fn split(image: &Bitmap, max_size: usize) -> Result<Vec<Bitmap>, OcrError> {
    let most = max_size.saturating_sub(2 * MARGIN + 1).max(1);
    if image.height() <= most {
        return Ok(vec![image.clone()]);
    }
    // Half of what is possible leaves room for enlarging the parts.
    let rows = pdf::split_rows(image.height(), most.div_ceil(2), |y| Ok(pdf::count_color_changes(image.row(y))))?;
    let mut parts = Vec::with_capacity(rows.len());
    for rows in rows {
        let area = PixelRect::new(0, rows.start as i32, image.width() as i32, rows.len() as i32);
        parts.extend(image.crop(area)?);
    }
    Ok(parts)
}

/// Ordinary screen text is below the size the recognizer reads best.
fn scale_for(width: usize, height: usize, max_size: usize) -> f64 {
    let enlarge = (MAX_ENLARGED_PIXELS / (width as f64 * height as f64)).sqrt().clamp(1.0, MAX_SCALE);
    enlarge.min(max_size.saturating_sub(2 * MARGIN + 1) as f64 / width.max(height) as f64)
}

/// Copies the picture enlarged and with an empty margin, because the recognizer finds nothing in very small pictures
/// or right at the edge.
fn prepare(image: &Bitmap, max_size: usize) -> Result<SoftwareBitmap, OcrError> {
    let scale = scale_for(image.width(), image.height(), max_size);
    let [inner_width, inner_height] =
        [image.width(), image.height()].map(|size| ((size as f64 * scale).round() as usize).max(1));
    let (width, height) = (inner_width + 2 * MARGIN, inner_height + 2 * MARGIN);
    let size = width * height * 4;

    let buffer = Buffer::Create(size as u32)?;
    buffer.SetLength(size as u32)?;
    let access: IBufferByteAccess = buffer.cast()?;
    // SAFETY: the buffer has `size` bytes, lives longer than the slice, and nothing else uses it. It is filled before
    // it is read.
    let bytes = unsafe {
        let data = access.Buffer()?;
        data.write_bytes(0, size);
        std::slice::from_raw_parts_mut(data, size)
    };
    // The margin continues the colour of the top-left corner.
    let corner = image.pixels()[0].to_le_bytes();
    bytes.as_chunks_mut::<4>().0.fill(corner);

    let inner = &mut bytes[(MARGIN * width + MARGIN) * 4..];
    if (inner_width, inner_height) == (image.width(), image.height()) {
        for (y, row) in inner.chunks_mut(width * 4).take(inner_height).enumerate() {
            row[..inner_width * 4].copy_from_slice(&image.bytes()[y * image.stride()..][..inner_width * 4]);
        }
    } else {
        let imaging = Imaging::new()?;
        // SAFETY: the source has the given stride and size, and the target is large enough for every row.
        unsafe {
            let source = imaging.factory().CreateBitmapFromMemory(
                image.width() as u32,
                image.height() as u32,
                &GUID_WICPixelFormat32bppBGR,
                image.stride() as u32,
                image.bytes(),
            )?;
            let scaler = imaging.factory().CreateBitmapScaler()?;
            scaler.Initialize(&source, inner_width as u32, inner_height as u32, WICBitmapInterpolationModeLinear)?;
            scaler.CopyPixels(std::ptr::null(), (width * 4) as u32, inner)?;
        }
    }
    Ok(SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        width as i32,
        height as i32,
        BitmapAlphaMode::Ignore,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use minimalad_win32::wide;
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::Graphics::Gdi::*;
    use windows::core::PCWSTR;

    /// Draws lines of text the way programs show them, black on white.
    fn draw(lines: &[&str], font: &str, size: i32, width: i32, line_height: i32) -> Bitmap {
        let height = line_height * lines.len() as i32 + 10;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let count = (width * height) as usize;
        let font = wide(font);
        // SAFETY: GDI objects of this test alone; the section holds `count` pixels.
        unsafe {
            let dc = CreateCompatibleDC(None);
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            let old = SelectObject(dc, bitmap.into());
            std::slice::from_raw_parts_mut(bits.cast::<u32>(), count).fill(0xFFFF_FFFF);
            let font = CreateFontW(
                -size,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                0,
                PCWSTR(font.as_ptr()),
            );
            let old_font = SelectObject(dc, font.into());
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0x202020));
            for (i, line) in lines.iter().enumerate() {
                let text: Vec<u16> = line.encode_utf16().collect();
                assert!(TextOutW(dc, 10, 5 + i as i32 * line_height, &text).as_bool());
            }
            let _ = GdiFlush();
            let pixels =
                std::slice::from_raw_parts(bits.cast::<u32>(), count).iter().map(|p| p | 0xFF00_0000).collect();
            SelectObject(dc, old_font);
            SelectObject(dc, old);
            let _ = DeleteObject(font.into());
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(dc);
            Bitmap::new(width as usize, height as usize, pixels).unwrap()
        }
    }

    /// The installed tag that starts with `prefix`. A PC without this language cannot run the test.
    fn installed(prefix: &str) -> Option<String> {
        let tag = languages().unwrap().into_iter().map(|l| l.tag).find(|tag| tag.starts_with(prefix));
        if tag.is_none() {
            eprintln!("SKIPPED: text recognition for {prefix} is not installed");
        }
        tag
    }

    /// Fewest inserted, removed or replaced characters.
    fn distance(a: &str, b: &str) -> usize {
        let b: Vec<char> = b.chars().collect();
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for (i, c) in a.chars().enumerate() {
            let mut diagonal = std::mem::replace(&mut row[0], i + 1);
            for (j, d) in b.iter().enumerate() {
                let next = (diagonal + usize::from(c != *d)).min(row[j] + 1).min(row[j + 1] + 1);
                diagonal = std::mem::replace(&mut row[j + 1], next);
            }
        }
        row[b.len()]
    }

    /// Reads the lines in usual sizes. The recognizer itself is not perfect, so some wrong characters are allowed.
    fn check(prefix: &str, font: &str, lines: &[&str], allowed_percent: usize) {
        let Some(tag) = installed(prefix) else { return };
        let expected = lines.join("\r\n");
        let (mut wrong, mut total) = (0, 0);
        for size in [14, 16, 20, 24, 30] {
            let image = draw(lines, font, size, 800, size * 9 / 5);
            let text = recognize(&image, &tag, &AtomicBool::new(false)).unwrap();
            wrong += distance(&text, &expected);
            total += expected.chars().count();
        }
        println!("{prefix}: {wrong} of {total} characters wrong");
        assert!(wrong * 100 <= total * allowed_percent, "{prefix}: {wrong} of {total} characters wrong");
    }

    #[test]
    fn reads_english() {
        let lines = ["The quick brown fox jumps over the lazy dog", "Could not open the file: access denied"];
        check("en", "Segoe UI", &lines, 8);
    }

    #[test]
    fn reads_french() {
        let lines = ["Le fichier a été supprimé après la vérification", "Protection en temps réel activée"];
        check("fr", "Segoe UI", &lines, 12);
    }

    #[test]
    fn reads_chinese_without_extra_spaces() {
        check("zh-Hans", "Microsoft YaHei UI", &["系统设置已经更新完成", "实时保护已开启，电脑很安全"], 30);
    }

    #[test]
    fn reads_pictures_taller_than_the_recognizer_accepts() {
        let Some(tag) = installed("en") else { return };
        let words = ["Alpha window", "Bravo folder", "Charlie screen", "Delta picture"];
        let lines: Vec<&str> = (0..450).map(|i| words[i % 4]).collect();
        let image = draw(&lines, "Segoe UI", 16, 300, 30);
        assert!(image.height() > OcrEngine::MaxImageDimension().unwrap() as usize);
        let text = recognize(&image, &tag, &AtomicBool::new(false)).unwrap();
        let found: Vec<&str> = text.split("\r\n").collect();
        let correct = found.iter().filter(|line| words.contains(line)).count();
        assert!((440..=460).contains(&found.len()) && correct > 400, "{correct} of {} lines", found.len());
    }

    #[test]
    fn finds_nothing_in_an_empty_picture_and_can_be_canceled() {
        let Some(tag) = languages().unwrap().into_iter().next().map(|l| l.tag) else { return };
        let empty = Bitmap::new(3, 2, vec![0xFF80_8080; 6]).unwrap();
        assert_eq!(recognize(&empty, &tag, &AtomicBool::new(false)).unwrap(), "");
        assert!(matches!(recognize(&empty, &tag, &AtomicBool::new(true)), Err(OcrError::Canceled)));
    }

    #[test]
    fn reports_missing_languages() {
        let empty = Bitmap::new(30, 20, vec![0xFF80_8080; 600]).unwrap();
        let result = recognize(&empty, "tlh", &AtomicBool::new(false));
        assert!(matches!(&result, Err(OcrError::NoRecognizer(tag)) if tag == "tlh"), "{result:?}");
        assert!(recognize(&empty, "not a tag!", &AtomicBool::new(false)).is_err());
    }

    #[test]
    fn scales_within_the_limits() {
        assert_eq!(scale_for(300, 200, 10_000), 2.0);
        assert_eq!(scale_for(5000, 1000, 10_000), 3.2_f64.sqrt());
        assert_eq!(scale_for(8000, 4000, 10_000), 1.0);
        assert!((scale_for(20_000, 1000, 10_000) - 0.49595).abs() < 1e-9);
        assert!((scale_for(3300, 100, 5000) - 4919.0 / 3300.0).abs() < 1e-9);
    }
}
