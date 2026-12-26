//! Pixel comparisons. SSE2 is part of every x64 processor, AVX2 is detected at run time, and the plain version is the
//! reference both are tested against. All give the same results.

use std::arch::x86_64::*;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Scalar,
    Sse2,
    Avx2,
}

impl Level {
    /// The fastest one this processor has.
    pub fn best() -> Self {
        static BEST: OnceLock<Level> = OnceLock::new();
        *BEST.get_or_init(|| if is_x86_feature_detected!("avx2") { Level::Avx2 } else { Level::Sse2 })
    }

    /// Every level that runs here.
    pub fn available() -> Vec<Self> {
        let mut all = vec![Level::Scalar, Level::Sse2];
        if Self::best() == Level::Avx2 {
            all.push(Level::Avx2);
        }
        all
    }

    /// A requested level, lowered when the processor does not have it. Makes the unsafe calls below sound.
    fn checked(self) -> Self {
        if self == Level::Avx2 { Self::best() } else { self }
    }
}

/// True if no colour channel differs by more than `tolerance`. Alpha is ignored.
#[inline(always)]
pub fn same(p: u32, q: u32, tolerance: u32) -> bool {
    (p ^ q) & 0xFF_FFFF == 0
        || ((p & 0xFF).abs_diff(q & 0xFF) <= tolerance
            && (p >> 8 & 0xFF).abs_diff(q >> 8 & 0xFF) <= tolerance
            && (p >> 16 & 0xFF).abs_diff(q >> 16 & 0xFF) <= tolerance)
}

/// Words needed for one bit per pixel.
pub fn mask_words(pixels: usize) -> usize {
    pixels.div_ceil(64)
}

/// Sets one bit for every pixel that is not the same in both rows.
pub fn different_mask(level: Level, a: &[u32], b: &[u32], tolerance: u8, mask: &mut [u64]) {
    assert!(a.len() == b.len() && mask.len() == mask_words(a.len()));
    for ((a, b), word) in a.chunks(64).zip(b.chunks(64)).zip(mask) {
        *word = different_word(level.checked(), a, b, tolerance);
    }
}

/// Counts the pixels that differ, but stops soon after `limit`. Returns at most `limit + 1`.
pub fn count_different(level: Level, a: &[u32], b: &[u32], tolerance: u8, limit: usize) -> usize {
    assert!(a.len() == b.len());
    let level = level.checked();
    let mut count = 0;
    for (a, b) in a.chunks(64).zip(b.chunks(64)) {
        count += different_word(level, a, b, tolerance).count_ones() as usize;
        if count > limit {
            return limit + 1;
        }
    }
    count
}

/// `level` was checked and both slices have the same length of at most 64.
#[inline(always)]
fn different_word(level: Level, a: &[u32], b: &[u32], tolerance: u8) -> u64 {
    debug_assert!(a.len() == b.len() && a.len() <= 64);
    let (vector, bits) = match level {
        Level::Scalar => (0, 0),
        // SAFETY: SSE2 is always there on x64, and the lengths are equal.
        Level::Sse2 => unsafe { different_sse2(a, b, tolerance) },
        // SAFETY: AVX2 was detected, and the lengths are equal.
        Level::Avx2 => unsafe { different_avx2(a, b, tolerance) },
    };
    let rest = a[vector..].iter().zip(&b[vector..]).enumerate();
    rest.fold(bits, |bits, (i, (p, q))| bits | u64::from(!same(*p, *q, tolerance.into())) << (vector + i))
}

#[inline]
#[target_feature(enable = "sse2")]
unsafe fn different_sse2(a: &[u32], b: &[u32], tolerance: u8) -> (usize, u64) {
    let (limit, colors, zero) = (_mm_set1_epi8(tolerance as i8), _mm_set1_epi32(0xFF_FFFF), _mm_setzero_si128());
    let count = a.len() / 4 * 4;
    let mut bits = 0;
    for i in (0..count).step_by(4) {
        // SAFETY: i + 4 is inside both slices.
        let (p, q) = unsafe { (_mm_loadu_si128(a.as_ptr().add(i).cast()), _mm_loadu_si128(b.as_ptr().add(i).cast())) };
        let distance = _mm_or_si128(_mm_subs_epu8(p, q), _mm_subs_epu8(q, p));
        let over = _mm_and_si128(_mm_subs_epu8(distance, limit), colors);
        let equal = _mm_movemask_ps(_mm_castsi128_ps(_mm_cmpeq_epi32(over, zero)));
        bits |= u64::from(!equal as u32 & 0xF) << i;
    }
    (count, bits)
}

#[inline]
#[target_feature(enable = "avx2")]
unsafe fn different_avx2(a: &[u32], b: &[u32], tolerance: u8) -> (usize, u64) {
    let (limit, colors, zero) =
        (_mm256_set1_epi8(tolerance as i8), _mm256_set1_epi32(0xFF_FFFF), _mm256_setzero_si256());
    let count = a.len() / 8 * 8;
    let mut bits = 0;
    for i in (0..count).step_by(8) {
        // SAFETY: i + 8 is inside both slices.
        let (p, q) =
            unsafe { (_mm256_loadu_si256(a.as_ptr().add(i).cast()), _mm256_loadu_si256(b.as_ptr().add(i).cast())) };
        let distance = _mm256_or_si256(_mm256_subs_epu8(p, q), _mm256_subs_epu8(q, p));
        let over = _mm256_and_si256(_mm256_subs_epu8(distance, limit), colors);
        let equal = _mm256_movemask_ps(_mm256_castsi256_ps(_mm256_cmpeq_epi32(over, zero)));
        bits |= u64::from(!equal as u32 & 0xFF) << i;
    }
    (count, bits)
}

/// Selected pixels of the new picture together with the ones above them, for comparing them at many offsets.
#[derive(Default)]
pub struct Samples {
    /// Positions in the picture, ascending and each at least one row from the top.
    pub index: Vec<u32>,
    pub pixel: Vec<u32>,
    pub above: Vec<u32>,
}

/// Counts the samples in `range` that look the same in `before`, `offset` pixels further on, including the pixel above.
pub fn count_matches(
    level: Level,
    before: &[u32],
    samples: &Samples,
    range: std::ops::Range<usize>,
    offset: usize,
    width: usize,
    tolerance: u8,
) -> usize {
    let (index, pixel, above) = (&samples.index[range.clone()], &samples.pixel[range.clone()], &samples.above[range]);
    let (Some(first), Some(last)) = (index.first(), index.last()) else { return 0 };
    assert!(*first as usize + offset >= width && *last as usize + offset < before.len());
    assert!(before.len() <= i32::MAX as usize);
    let mut done = 0;
    let mut count = 0;
    if level.checked() == Level::Avx2 {
        // SAFETY: AVX2 was detected. The indices ascend, so the two checks above cover all of them.
        (done, count) = unsafe { count_matches_avx2(before, index, pixel, above, offset, width, tolerance) };
    }
    // Loading single pixels leaves nothing to gain for SSE2.
    let tolerance = tolerance.into();
    for ((i, p), q) in index.iter().zip(pixel).zip(above).skip(done) {
        let at = *i as usize + offset;
        count += usize::from(same(*p, before[at], tolerance) && same(*q, before[at - width], tolerance));
    }
    count
}

#[target_feature(enable = "avx2")]
unsafe fn count_matches_avx2(
    before: &[u32],
    index: &[u32],
    pixel: &[u32],
    above: &[u32],
    offset: usize,
    width: usize,
    tolerance: u8,
) -> (usize, usize) {
    let (limit, colors, zero) =
        (_mm256_set1_epi8(tolerance as i8), _mm256_set1_epi32(0xFF_FFFF), _mm256_setzero_si256());
    let count = index.len() / 8 * 8;
    let mut matched = 0;
    for i in (0..count).step_by(8) {
        // SAFETY: the three slices have the same length, and the caller checked the smallest and largest position.
        let (p, q, p2, q2) = unsafe {
            let at =
                _mm256_add_epi32(_mm256_loadu_si256(index.as_ptr().add(i).cast()), _mm256_set1_epi32(offset as i32));
            let up = _mm256_sub_epi32(at, _mm256_set1_epi32(width as i32));
            (
                _mm256_loadu_si256(pixel.as_ptr().add(i).cast()),
                _mm256_i32gather_epi32::<4>(before.as_ptr().cast(), at),
                _mm256_loadu_si256(above.as_ptr().add(i).cast()),
                _mm256_i32gather_epi32::<4>(before.as_ptr().cast(), up),
            )
        };
        let distance = _mm256_or_si256(
            _mm256_or_si256(
                _mm256_subs_epu8(_mm256_subs_epu8(p, q), limit),
                _mm256_subs_epu8(_mm256_subs_epu8(q, p), limit),
            ),
            _mm256_or_si256(
                _mm256_subs_epu8(_mm256_subs_epu8(p2, q2), limit),
                _mm256_subs_epu8(_mm256_subs_epu8(q2, p2), limit),
            ),
        );
        let equal = _mm256_cmpeq_epi32(_mm256_and_si256(distance, colors), zero);
        matched += (_mm256_movemask_ps(_mm256_castsi256_ps(equal)) as u32).count_ones() as usize;
    }
    (count, matched)
}

/// Compiles one plain loop twice, for SSE2 and for AVX2. Only integer arithmetic, so both give the same results.
macro_rules! multiversion {
    ($(#[$doc:meta])* pub fn $name:ident($($arg:ident: $type:ty),* $(,)?) $body:block) => {
        $(#[$doc])*
        pub fn $name(level: $crate::simd::Level, $($arg: $type),*) {
            #[inline(always)]
            fn plain($($arg: $type),*) $body
            #[target_feature(enable = "avx2")]
            fn avx2($($arg: $type),*) { plain($($arg),*) }
            if level == $crate::simd::Level::Avx2 && $crate::simd::Level::best() == $crate::simd::Level::Avx2 {
                // SAFETY: AVX2 was detected.
                unsafe { avx2($($arg),*) }
            } else {
                plain($($arg),*)
            }
        }
    };
}
pub(crate) use multiversion;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_page::Random;

    /// Pairs whose channels are often exactly at the tolerance or one beside it.
    fn rows(length: usize, seed: i32) -> (Vec<u32>, Vec<u32>) {
        let mut random = Random::new(seed);
        (0..length)
            .map(|_| {
                let a: [u8; 4] = std::array::from_fn(|_| random.next(256) as u8);
                let near = random.next(3) > 0;
                let b = a.map(|c| {
                    if near { c.saturating_add_signed(random.next(23) as i8 - 11) } else { random.next(256) as u8 }
                });
                (u32::from_le_bytes(a), u32::from_le_bytes(b))
            })
            .unzip()
    }

    #[test]
    fn all_levels_agree_on_differences() {
        for length in [1, 3, 4, 7, 8, 63, 64, 65, 200, 1003] {
            let (a, b) = rows(length, length as i32);
            for tolerance in [0, 10, 24, 255] {
                let expected: Vec<bool> = a.iter().zip(&b).map(|(p, q)| !same(*p, *q, tolerance.into())).collect();
                let total = expected.iter().filter(|d| **d).count();
                for level in Level::available() {
                    let mut mask = vec![0; mask_words(length)];
                    different_mask(level, &a, &b, tolerance, &mut mask);
                    let bits: Vec<bool> = (0..length).map(|i| mask[i / 64] >> (i % 64) & 1 != 0).collect();
                    assert_eq!(bits, expected, "{level:?} {length} {tolerance}");
                    for limit in [0, 5, length] {
                        let count = count_different(level, &a, &b, tolerance, limit);
                        assert_eq!(count, total.min(limit + 1), "{level:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn all_levels_agree_on_matches() {
        let width = 50;
        let (before, after) = rows(width * 40, 5);
        let index: Vec<u32> = (width as u32..1500).step_by(3).collect();
        let samples = Samples {
            pixel: index.iter().map(|i| after[*i as usize]).collect(),
            above: index.iter().map(|i| after[*i as usize - width]).collect(),
            index,
        };
        for offset in [0, 50, 100, 450] {
            let range = 3..samples.index.len() - 2;
            let expected = range
                .clone()
                .filter(|n| {
                    let i = samples.index[*n] as usize;
                    same(after[i], before[i + offset], 10) && same(after[i - width], before[i + offset - width], 10)
                })
                .count();
            assert!(offset > 0 || expected > 0);
            for level in Level::available() {
                assert_eq!(count_matches(level, &before, &samples, range.clone(), offset, width, 10), expected);
            }
        }
    }
}
