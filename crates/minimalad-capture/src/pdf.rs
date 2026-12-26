//! Writes one picture as a lossless PDF with A4 pages. Tall pictures continue on the next page.
//!
//! PNG and PDF store pictures the same way, so the Windows PNG encoder does the compression.

use std::io::Write;
use std::ops::Range;

use rayon::prelude::*;

use crate::bitmap::{self, PixelRows};
use crate::encode::{Format, rows_to_memory};
use crate::error::{CaptureError, Result};

// PDF units are 1/72 inch.
const A4_SHORT: f64 = 595.28;
const A4_LONG: f64 = 841.89;
const MARGIN: f64 = 24.0;
/// A 96 DPI screen pixel; small pictures are not enlarged beyond this.
const MAX_SCALE: f64 = 0.75;
/// Pages compressed at the same time. More would only need more memory.
const PARALLEL_PAGES: usize = 4;

pub fn write(output: &mut dyn Write, image: &dyn PixelRows) -> Result<()> {
    let (width, height) = (image.width(), image.height());
    let landscape = width > height;
    let (page_width, page_height) = if landscape { (A4_LONG, A4_SHORT) } else { (A4_SHORT, A4_LONG) };
    let mut scale = MAX_SCALE.min((page_width - 2.0 * MARGIN) / width as f64);
    let mut rows_per_page = (((page_height - 2.0 * MARGIN) / scale) as usize).max(1);
    if landscape && height > rows_per_page {
        // A wide picture stays on one page.
        scale = (page_height - 2.0 * MARGIN) / height as f64;
        rows_per_page = height;
    }
    let mut row = bitmap::allocate(width, 1)?;
    let pages = split_rows(height, rows_per_page, |y| {
        image.copy_rows(y, 1, &mut row)?;
        Ok(count_color_changes(&row))
    })?;

    let mut file = Document { output, position: 0, offsets: Vec::new() };
    file.raw(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n")?;
    // Objects: 1 catalog, 2 page list, then page, content and picture for every page.
    file.object("<</Type/Catalog/Pages 2 0 R>>\nendobj\n")?;
    let kids: Vec<String> = (0..pages.len()).map(|i| format!("{} 0 R", 3 + i * 3)).collect();
    file.object(&format!("<</Type/Pages/Count {}/Kids[{}]>>\nendobj\n", pages.len(), kids.join(" ")))?;
    for batch in pages.chunks(PARALLEL_PAGES) {
        let pictures: Vec<Result<Vec<u8>>> =
            batch.par_iter().map(|rows| png_data(&rows_to_memory(image, rows.clone(), Format::Png)?)).collect();
        for (rows, data) in batch.iter().zip(pictures) {
            let (data, rows) = (data?, rows.len());
            let id = file.offsets.len() + 1;
            let (w, h) = (width as f64 * scale, rows as f64 * scale);
            file.object(&format!(
                "<</Type/Page/Parent 2 0 R/MediaBox[0 0 {} {}]/Resources<</XObject<</I {} 0 R>>>>/Contents {} 0 R>>\nendobj\n",
                number(page_width),
                number(page_height),
                id + 2,
                id + 1
            ))?;
            let (x, y) = ((page_width - w) / 2.0, page_height - MARGIN - h);
            let content = format!("q {} 0 0 {} {} {} cm /I Do Q", number(w), number(h), number(x), number(y));
            file.object(&format!("<</Length {}>>\nstream\n{content}\nendstream\nendobj\n", content.len()))?;
            file.object(&format!(
                "<</Type/XObject/Subtype/Image/Width {width}/Height {rows}/ColorSpace/DeviceRGB/BitsPerComponent 8\
                 /Filter/FlateDecode/DecodeParms<</Predictor 15/Colors 3/Columns {width}>>/Length {}>>\nstream\n",
                data.len()
            ))?;
            file.raw(&data)?;
            file.raw(b"\nendstream\nendobj\n")?;
        }
    }

    let table = file.position;
    let count = file.offsets.len() + 1;
    let mut end = format!("xref\n0 {count}\n0000000000 65535 f \n");
    for offset in &file.offsets {
        end += &format!("{offset:010} 00000 n \n");
    }
    end += &format!("trailer\n<</Size {count}/Root 1 0 R>>\nstartxref\n{table}\n%%EOF\n");
    file.raw(end.as_bytes())?;
    file.output.flush()?;
    Ok(())
}

struct Document<'a> {
    output: &'a mut dyn Write,
    position: u64,
    offsets: Vec<u64>,
}

impl Document<'_> {
    fn raw(&mut self, bytes: &[u8]) -> Result<()> {
        self.output.write_all(bytes)?;
        self.position += bytes.len() as u64;
        Ok(())
    }

    fn object(&mut self, text: &str) -> Result<()> {
        self.offsets.push(self.position);
        let id = self.offsets.len();
        self.raw(format!("{id} 0 obj\n{text}").as_bytes())
    }
}

/// The compressed pixels of a PNG file with 24-bit colours, which a PDF can contain as they are.
fn png_data(png: &[u8]) -> Result<Vec<u8>> {
    let broken = || CaptureError::Io(std::io::ErrorKind::InvalidData.into());
    let mut rest = png.strip_prefix(b"\x89PNG\r\n\x1A\n").ok_or_else(broken)?;
    let mut data = Vec::with_capacity(png.len());
    while let Some((length, after)) = rest.split_first_chunk::<4>() {
        let length = u32::from_be_bytes(*length) as usize;
        let (kind, after) = after.split_first_chunk::<4>().ok_or_else(broken)?;
        let content = after.get(..length).ok_or_else(broken)?;
        match kind {
            // 8 bits, RGB, not interlaced.
            b"IHDR" if content.get(8..) != Some(&[8, 2, 0, 0, 0]) => return Err(broken()),
            b"IDAT" => data.extend_from_slice(content),
            b"IEND" => return Ok(data),
            _ => {}
        }
        // Followed by a checksum.
        rest = after.get(length + 4..).ok_or_else(broken)?;
    }
    Err(broken())
}

/// Splits the rows into pages. Each page ends at the plainest row in its last quarter, so that lines of text are not
/// cut in half. Rows are compared because a scroll bar or sidebar can leave no row completely empty.
pub fn split_rows(
    height: usize,
    rows_per_page: usize,
    mut detail: impl FnMut(usize) -> Result<usize>,
) -> Result<Vec<Range<usize>>> {
    let rows_per_page = rows_per_page.max(1);
    let mut pages = Vec::new();
    let mut start = 0;
    while height - start > rows_per_page {
        let mut end = start + rows_per_page;
        let mut least = usize::MAX;
        for y in (start + rows_per_page * 3 / 4 + 1..=end).rev() {
            let found = detail(y - 1)?;
            if found < least {
                (least, end) = (found, y);
            }
            if least == 0 {
                break;
            }
        }
        pages.push(start..end);
        start = end;
    }
    pages.push(start..height);
    Ok(pages)
}

/// Counts the visible colour changes along a row.
pub fn count_color_changes(row: &[u32]) -> usize {
    let distance = |p: u32, q: u32| {
        (p & 0xFF).abs_diff(q & 0xFF)
            + (p >> 8 & 0xFF).abs_diff(q >> 8 & 0xFF)
            + (p >> 16 & 0xFF).abs_diff(q >> 16 & 0xFF)
    };
    row.windows(2).filter(|pair| distance(pair[0], pair[1]) > 30).count()
}

fn number(value: f64) -> String {
    let text = format!("{value:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bitmap::{Bitmap, OPAQUE};
    use crate::test_page::Random;

    #[test]
    fn split_prefers_plainest_row_and_covers_everything() {
        let split = |height, detail: fn(usize) -> usize| split_rows(height, 100, |y| Ok(detail(y))).unwrap();
        assert_eq!(split(100, |_| 5), vec![0..100; 1]);
        assert_eq!(split(250, |_| 5), [0..100, 100..200, 200..250]);
        assert_eq!(split(200, |y| if matches!(y, 10 | 90) { 2 } else { 9 }), [0..91, 91..191, 191..200]);
    }

    #[test]
    fn numbers_have_at_most_three_decimals() {
        assert_eq!([number(595.28), number(24.0), number(0.0004), number(1.23456)], ["595.28", "24", "0", "1.235"]);
    }

    /// Puts the data back into a PNG file for the Windows decoder.
    fn decode_data(data: &[u8], width: usize, height: usize) -> Bitmap {
        let checksum = |bytes: &[u8]| {
            !bytes.iter().fold(u32::MAX, |crc, b| {
                (0..8).fold(crc ^ *b as u32, |c, _| if c & 1 != 0 { c >> 1 ^ 0xEDB8_8320 } else { c >> 1 })
            })
        };
        let mut png = b"\x89PNG\r\n\x1A\n".to_vec();
        let header = [&(width as u32).to_be_bytes()[..], &(height as u32).to_be_bytes(), &[8, 2, 0, 0, 0]].concat();
        for (kind, content) in [(b"IHDR", &header[..]), (b"IDAT", data), (b"IEND", &[])] {
            let body = [&kind[..], content].concat();
            png.extend((content.len() as u32).to_be_bytes());
            png.extend(&body);
            png.extend(checksum(&body).to_be_bytes());
        }
        crate::encode::tests::decode(&png)
    }

    fn after<'a>(text: &'a [u8], start: &str) -> Option<&'a [u8]> {
        text.windows(start.len()).position(|w| w == start.as_bytes()).map(|at| &text[at + start.len()..])
    }

    fn leading_number(text: &[u8]) -> usize {
        text.iter().take_while(|c| c.is_ascii_digit()).fold(0, |n, c| n * 10 + (c - b'0') as usize)
    }

    #[test]
    fn contains_every_pixel_and_valid_offsets() {
        let (width, height) = (50, 9000);
        let mut random = Random::new(3);
        let pixels = (0..width * height).map(|_| random.next(0x100_0000) as u32 | OPAQUE).collect();
        let image = Bitmap::new(width, height, pixels).unwrap();
        let mut pdf = Vec::new();
        write(&mut pdf, &image).unwrap();

        // Every offset in the table leads to its object.
        let table = after(&pdf, "startxref\n").map(leading_number).unwrap();
        assert!(pdf[table..].starts_with(b"xref\n"));
        let entries: Vec<_> = pdf[table..]
            .split(|c| *c == b'\n')
            .filter(|line| line.ends_with(b" 00000 n "))
            .map(leading_number)
            .collect();
        for (i, offset) in entries.iter().enumerate() {
            assert!(pdf[*offset..].starts_with(format!("{} 0 obj\n", i + 1).as_bytes()));
        }

        let mut rest = &pdf[..];
        let (mut next, mut pages) = (0, 0);
        while let Some(picture) = after(rest, "/Subtype/Image") {
            let rows = leading_number(after(picture, "/Height ").unwrap());
            let length = leading_number(after(picture, "/Length ").unwrap());
            let data = &after(picture, "stream\n").unwrap()[..length];
            let decoded = decode_data(data, width, rows);
            assert!(decoded.pixels() == &image.pixels()[next * width..(next + rows) * width]);
            next += rows;
            pages += 1;
            rest = &picture[length..];
        }
        assert_eq!(next, height);
        assert!((9..=12).contains(&pages), "{pages}"); // More than one batch.
        assert_eq!(entries.len(), 2 + 3 * pages);
    }

    #[test]
    fn wide_pictures_stay_on_one_page() {
        let image = Bitmap::new(3000, 2900, vec![OPAQUE; 3000 * 2900]).unwrap();
        let mut pdf = Vec::new();
        write(&mut pdf, &image).unwrap();
        assert!(after(&pdf, "/Count 1/").is_some());
        assert!(after(&pdf, "/MediaBox[0 0 841.89 595.28]").is_some());
    }
}
