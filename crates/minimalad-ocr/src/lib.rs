//! Offline Windows Runtime OCR (`Windows.Media.Ocr.OcrEngine`) — zero cloud API,
//! zero external AI model downloads, lazy on-demand initialization, en/fr/zh-CN + all installed packs.

use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows_core::HSTRING;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrLanguageInfo {
    pub tag: String,
    pub display_name: String,
}

/// Lists all offline OCR languages currently installed in Windows.
pub fn available_ocr_languages() -> Vec<OcrLanguageInfo> {
    let Ok(list) = OcrEngine::AvailableRecognizerLanguages() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let count = list.Size().unwrap_or(0);
    for i in 0..count {
        if let Ok(lang) = list.GetAt(i) {
            let tag = lang
                .LanguageTag()
                .map(|h| h.to_string())
                .unwrap_or_default();
            let display_name = lang
                .DisplayName()
                .map(|h| h.to_string())
                .unwrap_or_else(|_| tag.clone());
            if !tag.is_empty() {
                out.push(OcrLanguageInfo { tag, display_name });
            }
        }
    }
    out
}

/// Chooses the preferred OCR language matching C# `OcrText.ChooseLanguage`:
/// saved tag (case-insensitive) -> `zh*` -> `ja*` -> first available.
pub fn choose_language(available: &[OcrLanguageInfo], saved_tag: Option<&str>) -> Option<String> {
    if available.is_empty() {
        return None;
    }
    if let Some(saved) = saved_tag
        && let Some(found) = available.iter().find(|l| l.tag.eq_ignore_ascii_case(saved))
    {
        return Some(found.tag.clone());
    }
    if let Some(zh) = available
        .iter()
        .find(|l| l.tag.to_ascii_lowercase().starts_with("zh"))
    {
        return Some(zh.tag.clone());
    }
    if let Some(ja) = available
        .iter()
        .find(|l| l.tag.to_ascii_lowercase().starts_with("ja"))
    {
        return Some(ja.tag.clone());
    }
    Some(available[0].tag.clone())
}

/// Runs offline Windows Runtime OCR on a top-down BGRA image.
/// Automatically upscales small crops (up to 3x) and pads with a 40px border matching the top-left pixel.
pub fn recognize_bgra(
    bgra: &[u8],
    width: u32,
    height: u32,
    language_tag: Option<&str>,
) -> Result<String, String> {
    if width == 0 || height == 0 || bgra.len() < (width * height * 4) as usize {
        return Ok(String::new());
    }

    let engine = if let Some(tag) = language_tag {
        let lang = Language::CreateLanguage(&HSTRING::from(tag))
            .map_err(|e| format!("Invalid OCR language '{tag}': {e}"))?;
        OcrEngine::TryCreateFromLanguage(&lang)
            .map_err(|e| format!("Failed to initialize OCR for '{tag}': {e}"))?
    } else {
        OcrEngine::TryCreateFromUserProfileLanguages()
            .map_err(|e| format!("No Windows OCR language installed: {e}"))?
    };

    let max_dim = OcrEngine::MaxImageDimension().unwrap_or(4096);
    let (prep_w, prep_h, prep_bgra) = preprocess_for_ocr(bgra, width, height, max_dim);

    let writer = DataWriter::new().map_err(|e| e.to_string())?;
    writer.WriteBytes(&prep_bgra).map_err(|e| e.to_string())?;
    let buffer = writer.DetachBuffer().map_err(|e| e.to_string())?;
    let bmp = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        prep_w as i32,
        prep_h as i32,
        BitmapAlphaMode::Premultiplied,
    )
    .map_err(|e| e.to_string())?;

    let op = engine.RecognizeAsync(&bmp).map_err(|e| e.to_string())?;
    let result = op.get().map_err(|e| e.to_string())?;

    let mut lines = Vec::new();
    if let Ok(ocr_lines) = result.Lines() {
        let n = ocr_lines.Size().unwrap_or(0);
        for i in 0..n {
            if let Ok(line) = ocr_lines.GetAt(i)
                && let Ok(text) = line.Text()
            {
                lines.push(clean_line(&text.to_string()));
            }
        }
    }
    Ok(lines.join("\r\n"))
}

fn preprocess_for_ocr(bgra: &[u8], w: u32, h: u32, max_dim: u32) -> (u32, u32, Vec<u8>) {
    let mut scale = 1u32;
    if w < 800 && h < 800 {
        scale = 2;
        if w < 400 && h < 400 {
            scale = 3;
        }
    }
    while scale > 1
        && ((w * scale + 80) > max_dim
            || (h * scale + 80) > max_dim
            || (w as u64 * scale as u64) * (h as u64 * scale as u64) > 16_000_000)
    {
        scale -= 1;
    }

    let pad = 40u32
        .min((max_dim.saturating_sub(w * scale)) / 2)
        .min((max_dim.saturating_sub(h * scale)) / 2);
    let out_w = w * scale + pad * 2;
    let out_h = h * scale + pad * 2;
    let mut out = vec![0u8; (out_w * out_h * 4) as usize];

    // Fill border with top-left pixel color (opaque)
    let bg = [bgra[0], bgra[1], bgra[2], 255u8];
    for px in out.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&bg);
    }

    let src_stride = (w * 4) as usize;
    let dst_stride = (out_w * 4) as usize;
    for sy in 0..h {
        for sx in 0..w {
            let s_off = sy as usize * src_stride + sx as usize * 4;
            let p = [bgra[s_off], bgra[s_off + 1], bgra[s_off + 2], 255u8];
            for dy in 0..scale {
                let oy = (pad + sy * scale + dy) as usize;
                for dx in 0..scale {
                    let ox = (pad + sx * scale + dx) as usize;
                    let d_off = oy * dst_stride + ox * 4;
                    out[d_off..d_off + 4].copy_from_slice(&p);
                }
            }
        }
    }
    (out_w, out_h, out)
}

/// Removes spurious spaces Windows OCR inserts between CJK characters & full-width punctuation,
/// while preserving spaces between Latin and Korean words (exact C# `OcrText.CleanLine` parity).
pub fn clean_line(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    for i in 0..chars.len() {
        let c = chars[i];
        if c == ' ' && i > 0 && i + 1 < chars.len() {
            let prev = chars[i - 1];
            let next = chars[i + 1];
            if is_cjk_or_fullwidth(prev) && is_cjk_or_fullwidth(next) {
                continue;
            }
        }
        out.push(c);
    }
    out
}

fn is_cjk_or_fullwidth(c: char) -> bool {
    let u = c as u32;
    (0x3000..=0x303F).contains(&u) // CJK symbols & punctuation
        || (0x3040..=0x309F).contains(&u) // Hiragana
        || (0x30A0..=0x30FF).contains(&u) // Katakana
        || (0x4E00..=0x9FFF).contains(&u) // CJK Unified Ideographs
        || (0xFF01..=0xFF60).contains(&u) // Full-width forms
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_line_removes_only_cjk_spaces() {
        assert_eq!(clean_line("你 好 世 界"), "你好世界");
        assert_eq!(clean_line("MinimalAD 1.0 测 试 。"), "MinimalAD 1.0 测试。");
        assert_eq!(clean_line("Hello World 2026"), "Hello World 2026");
        assert_eq!(clean_line("안녕 하세요"), "안녕 하세요");
        assert_eq!(clean_line(""), "");
    }

    #[test]
    fn choose_language_prefers_saved_then_zh() {
        let langs = vec![
            OcrLanguageInfo {
                tag: "en-US".into(),
                display_name: "English".into(),
            },
            OcrLanguageInfo {
                tag: "zh-Hans-CN".into(),
                display_name: "Chinese".into(),
            },
        ];
        assert_eq!(
            choose_language(&langs, Some("EN-US")).as_deref(),
            Some("en-US")
        );
        assert_eq!(choose_language(&langs, None).as_deref(), Some("zh-Hans-CN"));
        assert_eq!(choose_language(&[], None), None);
    }
}
