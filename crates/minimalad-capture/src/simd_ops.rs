/// Runtime-detected SIMD capability (AVX2 / SSE2 / Scalar fallback).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimdCapability {
    Avx2,
    Sse2,
    Scalar,
}

pub fn detect_simd_capability() -> SimdCapability {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            return SimdCapability::Avx2;
        }
        if std::arch::is_x86_feature_detected!("sse2") {
            return SimdCapability::Sse2;
        }
    }
    SimdCapability::Scalar
}

/// Computes the sum of absolute byte differences between two equal-length BGRA rows.
/// Uses runtime-dispatched AVX2 (`_mm256_sad_epu8`) when supported, falling back to SSE2/scalar.
pub fn row_abs_diff(a: &[u8], b: &[u8]) -> u64 {
    let len = a.len().min(b.len());
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") && len >= 32 {
            // SAFETY: AVX2 availability verified at runtime.
            return unsafe { row_abs_diff_avx2(&a[..len], &b[..len]) };
        }
        if std::arch::is_x86_feature_detected!("sse2") && len >= 16 {
            // SAFETY: SSE2 availability verified at runtime.
            return unsafe { row_abs_diff_sse2(&a[..len], &b[..len]) };
        }
    }
    row_abs_diff_scalar(&a[..len], &b[..len])
}

#[inline]
pub fn row_abs_diff_scalar(a: &[u8], b: &[u8]) -> u64 {
    a.iter()
        .zip(b.iter())
        .map(|(&x, &y)| x.abs_diff(y) as u64)
        .sum()
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn row_abs_diff_avx2(a: &[u8], b: &[u8]) -> u64 {
    use std::arch::x86_64::*;
    let len = a.len();
    let mut i = 0usize;
    let mut acc = _mm256_setzero_si256();
    while i + 32 <= len {
        let va = unsafe { _mm256_loadu_si256(a.as_ptr().add(i) as *const __m256i) };
        let vb = unsafe { _mm256_loadu_si256(b.as_ptr().add(i) as *const __m256i) };
        let sad = _mm256_sad_epu8(va, vb);
        acc = _mm256_add_epi64(acc, sad);
        i += 32;
    }
    let mut tmp = [0u64; 4];
    unsafe { _mm256_storeu_si256(tmp.as_mut_ptr() as *mut __m256i, acc) };
    let mut total = tmp[0] + tmp[1] + tmp[2] + tmp[3];
    total += row_abs_diff_scalar(&a[i..], &b[i..]);
    total
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn row_abs_diff_sse2(a: &[u8], b: &[u8]) -> u64 {
    use std::arch::x86_64::*;
    let len = a.len();
    let mut i = 0usize;
    let mut acc = _mm_setzero_si128();
    while i + 16 <= len {
        let va = unsafe { _mm_loadu_si128(a.as_ptr().add(i) as *const __m128i) };
        let vb = unsafe { _mm_loadu_si128(b.as_ptr().add(i) as *const __m128i) };
        let sad = _mm_sad_epu8(va, vb);
        acc = _mm_add_epi64(acc, sad);
        i += 16;
    }
    let mut tmp = [0u64; 2];
    unsafe { _mm_storeu_si128(tmp.as_mut_ptr() as *mut __m128i, acc) };
    let mut total = tmp[0] + tmp[1];
    total += row_abs_diff_scalar(&a[i..], &b[i..]);
    total
}

/// Applies crisp block mosaic pixelation directly onto a BGRA buffer.
#[allow(clippy::too_many_arguments, clippy::manual_checked_ops)]
pub fn apply_mosaic_rect(
    bgra: &mut [u8],
    img_w: u32,
    img_h: u32,
    rx: i32,
    ry: i32,
    rw: i32,
    rh: i32,
    block_size: u32,
) {
    let bs = block_size.max(2) as i32;
    let x0 = rx.clamp(0, img_w as i32);
    let y0 = ry.clamp(0, img_h as i32);
    let x1 = (rx + rw).clamp(0, img_w as i32);
    let y1 = (ry + rh).clamp(0, img_h as i32);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let stride = (img_w * 4) as usize;
    let mut by = y0;
    while by < y1 {
        let by_end = (by + bs).min(y1);
        let mut bx = x0;
        while bx < x1 {
            let bx_end = (bx + bs).min(x1);
            let (mut sb, mut sg, mut sr, mut count) = (0u64, 0u64, 0u64, 0u64);
            for y in by..by_end {
                let row = y as usize * stride;
                for x in bx..bx_end {
                    let off = row + x as usize * 4;
                    sb += bgra[off] as u64;
                    sg += bgra[off + 1] as u64;
                    sr += bgra[off + 2] as u64;
                    count += 1;
                }
            }
            if count > 0 {
                let ab = (sb / count) as u8;
                let ag = (sg / count) as u8;
                let ar = (sr / count) as u8;
                for y in by..by_end {
                    let row = y as usize * stride;
                    for x in bx..bx_end {
                        let off = row + x as usize * 4;
                        bgra[off] = ab;
                        bgra[off + 1] = ag;
                        bgra[off + 2] = ar;
                        bgra[off + 3] = 255;
                    }
                }
            }
            bx += bs;
        }
        by += bs;
    }
}

/// Applies a fast separable box-blur approximation of Gaussian blur on a BGRA rectangle.
#[allow(clippy::too_many_arguments)]
pub fn apply_blur_rect(
    bgra: &mut [u8],
    img_w: u32,
    img_h: u32,
    rx: i32,
    ry: i32,
    rw: i32,
    rh: i32,
    radius: u32,
) {
    let x0 = rx.clamp(0, img_w as i32) as usize;
    let y0 = ry.clamp(0, img_h as i32) as usize;
    let x1 = (rx + rw).clamp(0, img_w as i32) as usize;
    let y1 = (ry + rh).clamp(0, img_h as i32) as usize;
    if x1 <= x0 + 1 || y1 <= y0 + 1 {
        return;
    }
    let r = radius.clamp(1, 24) as usize;
    let w = x1 - x0;
    let h = y1 - y0;
    let stride = img_w as usize * 4;
    let mut temp = vec![0u8; w * h * 4];

    // 2 passes of separable horizontal + vertical box blur
    for _pass in 0..2 {
        // Horizontal pass -> temp
        for ly in 0..h {
            let src_row = (y0 + ly) * stride + x0 * 4;
            let dst_row = ly * w * 4;
            for lx in 0..w {
                let a = lx.saturating_sub(r);
                let b = (lx + r).min(w - 1);
                let cnt = (b - a + 1) as u32;
                let (mut sb, mut sg, mut sr) = (0u32, 0u32, 0u32);
                for kx in a..=b {
                    let off = src_row + kx * 4;
                    sb += bgra[off] as u32;
                    sg += bgra[off + 1] as u32;
                    sr += bgra[off + 2] as u32;
                }
                let doff = dst_row + lx * 4;
                temp[doff] = (sb / cnt) as u8;
                temp[doff + 1] = (sg / cnt) as u8;
                temp[doff + 2] = (sr / cnt) as u8;
                temp[doff + 3] = 255;
            }
        }
        // Vertical pass -> bgra
        for ly in 0..h {
            let a = ly.saturating_sub(r);
            let b = (ly + r).min(h - 1);
            let cnt = (b - a + 1) as u32;
            let dst_row = (y0 + ly) * stride + x0 * 4;
            for lx in 0..w {
                let (mut sb, mut sg, mut sr) = (0u32, 0u32, 0u32);
                for ky in a..=b {
                    let off = (ky * w + lx) * 4;
                    sb += temp[off] as u32;
                    sg += temp[off + 1] as u32;
                    sr += temp[off + 2] as u32;
                }
                let doff = dst_row + lx * 4;
                bgra[doff] = (sb / cnt) as u8;
                bgra[doff + 1] = (sg / cnt) as u8;
                bgra[doff + 2] = (sr / cnt) as u8;
                bgra[doff + 3] = 255;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn apply_solid_rect(
    bgra: &mut [u8],
    img_w: u32,
    img_h: u32,
    rx: i32,
    ry: i32,
    rw: i32,
    rh: i32,
    r: u8,
    g: u8,
    b: u8,
) {
    let x0 = rx.clamp(0, img_w as i32) as usize;
    let y0 = ry.clamp(0, img_h as i32) as usize;
    let x1 = (rx + rw).clamp(0, img_w as i32) as usize;
    let y1 = (ry + rh).clamp(0, img_h as i32) as usize;
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let stride = img_w as usize * 4;
    for y in y0..y1 {
        let row = y * stride;
        for x in x0..x1 {
            let off = row + x * 4;
            bgra[off] = b;
            bgra[off + 1] = g;
            bgra[off + 2] = r;
            bgra[off + 3] = 255;
        }
    }
}

pub fn apply_blackout(bgra: &mut [u8], img_w: u32, img_h: u32, rx: i32, ry: i32, rw: i32, rh: i32) {
    apply_solid_rect(bgra, img_w, img_h, rx, ry, rw, rh, 0, 0, 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simd_sad_matches_scalar_exactly() {
        let a: Vec<u8> = (0..1027).map(|i| (i * 17) as u8).collect();
        let b: Vec<u8> = (0..1027).map(|i| (i * 31 + 7) as u8).collect();
        assert_eq!(row_abs_diff(&a, &b), row_abs_diff_scalar(&a, &b));
    }
}
