use flate2::Compression;
use flate2::write::ZlibEncoder;
use std::io::Write;
use std::path::Path;

const A4_WIDTH_PT: f64 = 595.28;
const A4_HEIGHT_PT: f64 = 841.89;
const MARGIN_PT: f64 = 24.0;
const MAX_SCALE: f64 = 0.75; // 96 DPI -> 72 pt/in

/// Splits a tall image into page row ranges, searching the final quarter of each page
/// for the plainest row (fewest color transitions) to avoid slicing through lines of text.
pub fn split_rows(bgra: &[u8], width: u32, height: u32, max_rows_per_page: u32) -> Vec<(u32, u32)> {
    if height == 0 || width == 0 {
        return Vec::new();
    }
    let page_h = max_rows_per_page.max(1);
    let mut ranges = Vec::new();
    let mut top = 0u32;
    let stride = (width * 4) as usize;
    while top < height {
        let max_bottom = (top + page_h).min(height);
        if max_bottom == height || max_bottom - top < 16 {
            ranges.push((top, max_bottom - top));
            break;
        }
        let search_start = top + ((max_bottom - top) * 3) / 4;
        let mut best_row = max_bottom;
        let mut best_changes = u32::MAX;
        for row in search_start..=max_bottom.min(height - 1) {
            let changes =
                count_color_changes(&bgra[row as usize * stride..(row as usize + 1) * stride]);
            if changes < best_changes {
                best_changes = changes;
                best_row = row;
                if changes == 0 {
                    break;
                }
            }
        }
        let slice_h = best_row.saturating_sub(top).max(1);
        ranges.push((top, slice_h));
        top += slice_h;
    }
    ranges
}

fn count_color_changes(row_bgra: &[u8]) -> u32 {
    let mut changes = 0u32;
    let mut prev: Option<(i32, i32, i32)> = None;
    for px in row_bgra.as_chunks::<4>().0 {
        let cur = (px[2] as i32, px[1] as i32, px[0] as i32);
        if let Some(p) = prev {
            let delta = (cur.0 - p.0).abs() + (cur.1 - p.1).abs() + (cur.2 - p.2).abs();
            if delta > 30 {
                changes += 1;
            }
        }
        prev = Some(cur);
    }
    changes
}

/// Writes a lossless FlateDecode (Zlib + PNG Up filter predictor 15) multi-page A4 PDF 1.4 file.
pub fn write_bgra_pdf(bgra: &[u8], width: u32, height: u32, path: &Path) -> Result<usize, String> {
    if width == 0 || height == 0 {
        return Err("Empty image".into());
    }
    let avail_w = A4_WIDTH_PT - 2.0 * MARGIN_PT;
    let avail_h = A4_HEIGHT_PT - 2.0 * MARGIN_PT;
    let scale = (avail_w / width as f64).min(MAX_SCALE);
    let max_rows = ((avail_h / scale).floor() as u32).max(1);
    let pages = split_rows(bgra, width, height, max_rows);

    let mut pdf = Vec::<u8>::with_capacity(64 * 1024);
    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    let mut offsets: Vec<usize> = vec![0]; // 1-indexed object offsets
    let page_count = pages.len();
    // Object IDs: 1 = Catalog, 2 = Pages, then per page: (3 + i*3) = Page, (4 + i*3) = Content, (5 + i*3) = Image
    let kids: Vec<String> = (0..page_count)
        .map(|i| format!("{} 0 R", 3 + i * 3))
        .collect();

    // Obj 1: Catalog
    offsets.push(pdf.len());
    pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    // Obj 2: Pages
    offsets.push(pdf.len());
    let pages_obj = format!(
        "2 0 obj\n<< /Type /Pages /Kids [{}] /Count {} >>\nendobj\n",
        kids.join(" "),
        page_count
    );
    pdf.extend_from_slice(pages_obj.as_bytes());

    let stride = (width * 4) as usize;
    for (idx, &(top, rows)) in pages.iter().enumerate() {
        let page_id = 3 + idx * 3;
        let content_id = page_id + 1;
        let img_id = page_id + 2;

        let draw_w = width as f64 * scale;
        let draw_h = rows as f64 * scale;
        let draw_x = (A4_WIDTH_PT - draw_w) * 0.5;
        let draw_y = A4_HEIGHT_PT - MARGIN_PT - draw_h;

        // Compress RGB slice with PNG Up filter (predictor 15) + Zlib
        let row_rgb = (width * 3) as usize;
        let mut prev_row = vec![0u8; row_rgb];
        let mut cur_row = vec![0u8; row_rgb];
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        for r in 0..rows as usize {
            let src = &bgra[(top as usize + r) * stride..(top as usize + r + 1) * stride];
            for (px, dst) in src
                .as_chunks::<4>()
                .0
                .iter()
                .zip(cur_row.as_chunks_mut::<3>().0)
            {
                dst[0] = px[2];
                dst[1] = px[1];
                dst[2] = px[0];
            }
            // PNG filter type 2 (Up)
            enc.write_all(&[2u8]).map_err(|e| e.to_string())?;
            for i in 0..row_rgb {
                enc.write_all(&[cur_row[i].wrapping_sub(prev_row[i])])
                    .map_err(|e| e.to_string())?;
            }
            prev_row.copy_from_slice(&cur_row);
        }
        let compressed = enc.finish().map_err(|e| e.to_string())?;

        // Page object
        offsets.push(pdf.len());
        let page_str = format!(
            "{page_id} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {A4_WIDTH_PT:.2} {A4_HEIGHT_PT:.2}] /Resources << /XObject << /Im0 {img_id} 0 R >> >> /Contents {content_id} 0 R >>\nendobj\n"
        );
        pdf.extend_from_slice(page_str.as_bytes());

        // Content stream
        let content =
            format!("q {draw_w:.2} 0 0 {draw_h:.2} {draw_x:.2} {draw_y:.2} cm /Im0 Do Q\n");
        offsets.push(pdf.len());
        let content_obj = format!(
            "{content_id} 0 obj\n<< /Length {} >>\nstream\n{content}endstream\nendobj\n",
            content.len()
        );
        pdf.extend_from_slice(content_obj.as_bytes());

        // Image XObject
        offsets.push(pdf.len());
        let img_hdr = format!(
            "{img_id} 0 obj\n<< /Type /XObject /Subtype /Image /Width {width} /Height {rows} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode /DecodeParms << /Predictor 15 /Colors 3 /BitsPerComponent 8 /Columns {width} >> /Length {} >>\nstream\n",
            compressed.len()
        );
        pdf.extend_from_slice(img_hdr.as_bytes());
        pdf.extend_from_slice(&compressed);
        pdf.extend_from_slice(b"\nendstream\nendobj\n");
    }

    // XRef table
    let xref_pos = pdf.len();
    let total_objs = offsets.len();
    pdf.extend_from_slice(format!("xref\n0 {total_objs}\n0000000000 65535 f \n").as_bytes());
    for &off in &offsets[1..] {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<< /Size {total_objs} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n")
            .as_bytes(),
    );

    std::fs::write(path, &pdf).map_err(|e| e.to_string())?;
    Ok(page_count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdf_writer_produces_valid_multipage_pdf() {
        let w = 200u32;
        let h = 2400u32;
        let mut bgra = vec![255u8; (w * h * 4) as usize];
        // Draw some colored bands
        for y in 0..h {
            if y % 40 < 10 {
                for x in 0..w {
                    let off = ((y * w + x) * 4) as usize;
                    bgra[off] = 40;
                    bgra[off + 1] = 80;
                    bgra[off + 2] = 200;
                }
            }
        }
        let path = std::env::temp_dir().join(format!("mad_test_{}.pdf", std::process::id()));
        let pages = write_bgra_pdf(&bgra, w, h, &path).unwrap();
        assert!(pages >= 2);
        let raw = std::fs::read(&path).unwrap();
        assert!(raw.starts_with(b"%PDF-1.4"));
        assert!(raw.ends_with(b"%%EOF\n"));
        let _ = std::fs::remove_file(&path);
    }
}
