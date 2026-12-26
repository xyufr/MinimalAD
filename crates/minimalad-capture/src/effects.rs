//! Mosaic, blur and solid masks on a part of a picture.
//!
//! Mosaic and soft blur sample the original screenshot in blocks counted from its top-left corner, as the C# version
//! does. The UI can draw with the small pictures from [`pixelate`] and [`smooth`], or apply an effect to a bitmap here.

use rayon::prelude::*;

use crate::bitmap::{self, Bitmap, OPAQUE};
use crate::error::Result;
use crate::geometry::PixelRect;
use crate::simd::{Level, multiversion};

/// An area to change: a rectangle, or the ellipse that fills it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mask {
    pub area: PixelRect,
    pub ellipse: bool,
}

impl Mask {
    pub fn rectangle(area: PixelRect) -> Self {
        Self { area, ellipse: false }
    }

    pub fn ellipse(area: PixelRect) -> Self {
        Self { area, ellipse: true }
    }

    /// First and last + 1 column covered in row `y`. For an ellipse, every pixel it touches at the height of its
    /// row center, so that a redaction leaves nothing partly visible.
    pub fn span(&self, y: i32) -> (i32, i32) {
        let PixelRect { x, width, height, .. } = self.area;
        if y < self.area.y || y >= self.area.bottom() {
            return (x, x);
        }
        if !self.ellipse {
            return (x, x + width);
        }
        let (rx, ry) = (width as f64 / 2.0, height as f64 / 2.0);
        let dy = ((y - self.area.y) as f64 + 0.5 - ry) / ry;
        let half = rx * (1.0 - dy * dy).max(0.0).sqrt();
        (x + (rx - half).floor() as i32, x + (rx + half).ceil() as i32)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Effect {
    /// Average colour of every block. Use an opaque mask for sensitive text.
    Mosaic {
        block: usize,
    },
    /// Smoothly interpolated averages: the blur of the C# version.
    SoftBlur {
        block: usize,
    },
    BoxBlur {
        radius: usize,
    },
    /// Three box blurs, which come close to a Gaussian with this standard deviation from about 2 on.
    GaussianBlur {
        sigma: f32,
    },
    /// `0xRRGGBB`.
    Solid(u32),
}

/// Applies an effect to `target`. `original` is the untouched screenshot of the same size that is sampled, and the
/// areas in `keep` stay as they are, so that a mosaic never uncovers what an opaque mask hides.
pub fn apply(target: &mut Bitmap, original: &Bitmap, mask: Mask, effect: Effect, keep: &[Mask]) -> Result<()> {
    apply_with(Level::best(), target, original, mask, effect, keep)
}

pub fn apply_with(
    level: Level,
    target: &mut Bitmap,
    original: &Bitmap,
    mask: Mask,
    effect: Effect,
    keep: &[Mask],
) -> Result<()> {
    if (target.width(), target.height()) != (original.width(), original.height()) {
        return Err(crate::CaptureError::WrongSize);
    }
    let area = mask.area.intersect(target.bounds());
    if area.is_empty() {
        return Ok(());
    }
    let changed = match effect {
        Effect::Solid(_) => None,
        Effect::Mosaic { block } => Some(mosaic(level, original, area, block.max(1))?),
        Effect::SoftBlur { block } => Some(soft_blur(level, original, area, block.max(1))?),
        Effect::BoxBlur { radius } => Some(box_blur(level, original, area, &[radius])?),
        Effect::GaussianBlur { sigma } => Some(box_blur(level, original, area, &gaussian_boxes(sigma))?),
    };
    let stride = target.width();
    let rows =
        target.make_mut()[area.y as usize * stride..][..area.height as usize * stride].par_chunks_exact_mut(stride);
    rows.enumerate().with_min_len(32).for_each(|(i, row)| {
        let y = area.y + i as i32;
        let (start, end) = mask.span(y);
        let mut from = start.max(area.x);
        let end = end.min(area.right());
        while from < end {
            // Jumps over the kept areas and copies what lies between them.
            let (mut to, mut next) = (end, end);
            for (a, b) in keep.iter().map(|k| k.span(y)).filter(|(a, b)| a < b && *b > from && *a < end) {
                if a <= from {
                    (to, next) = (from, b);
                    break;
                }
                if a < to {
                    (to, next) = (a, b);
                }
            }
            let part = from as usize..to as usize;
            match (&changed, effect) {
                (Some(pixels), _) => {
                    let offset = i * area.width as usize + (from - area.x) as usize;
                    row[part].copy_from_slice(&pixels[offset..offset + (to - from) as usize]);
                }
                (None, Effect::Solid(color)) => row[part].fill(color | OPAQUE),
                _ => {}
            }
            from = next;
        }
    });
    Ok(())
}

/// Averages blocks of `block` x `block` pixels into one pixel each.
pub fn pixelate(image: &Bitmap, block: usize) -> Result<Bitmap> {
    let block = block.max(1);
    pixelate_blocks(Level::best(), image, block, 0..image.width().div_ceil(block), 0..image.height().div_ceil(block))
}

fn pixelate_blocks(
    level: Level,
    image: &Bitmap,
    block: usize,
    columns: std::ops::Range<usize>,
    rows: std::ops::Range<usize>,
) -> Result<Bitmap> {
    let (left, right) = (columns.start * block, (columns.end * block).min(image.width()));
    let mut result = bitmap::allocate(columns.len(), rows.len())?;
    result.par_chunks_exact_mut(columns.len()).enumerate().for_each_init(Vec::new, |sums, (i, line)| {
        let top = (rows.start + i) * block;
        let bottom = (top + block).min(image.height());
        sums.clear();
        sums.resize(columns.len(), [0; 3]);
        for y in top..bottom {
            add_blocks(level, &image.row(y)[left..right], block, sums);
        }
        for (column, (out, sum)) in line.iter_mut().zip(&*sums).enumerate() {
            let width = block.min(right - left - column * block);
            let count = (width * (bottom - top)) as u32;
            *out = OPAQUE | (sum[2] / count) << 16 | (sum[1] / count) << 8 | (sum[0] / count);
        }
    });
    Bitmap::new(columns.len(), rows.len(), result)
}

multiversion! {
    pub fn add_blocks(row: &[u32], block: usize, sums: &mut [[u32; 3]]) {
        for (pixels, sum) in row.chunks(block).zip(sums) {
            let (mut b, mut g, mut r) = (0u32, 0u32, 0u32);
            for p in pixels {
                b += p & 0xFF;
                g += p >> 8 & 0xFF;
                r += p >> 16 & 0xFF;
            }
            sum[0] += b;
            sum[1] += g;
            sum[2] += r;
        }
    }
}

/// Smooths a small picture with a 3x3 binomial kernel. Enlarged with linear interpolation it gives the soft blur.
pub fn smooth(small: &Bitmap) -> Result<Bitmap> {
    let (width, height) = (small.width(), small.height());
    let mut result = bitmap::allocate(width, height)?;
    for (y, out) in result.chunks_exact_mut(width).enumerate() {
        let rows = [small.row(y.saturating_sub(1)), small.row(y), small.row((y + 1).min(height - 1))];
        for (x, pixel) in out.iter_mut().enumerate() {
            let (left, right) = (x.saturating_sub(1), (x + 1).min(width - 1));
            let channel = |shift: u32| {
                let row =
                    |r: &[u32]| (r[left] >> shift & 0xFF) + 2 * (r[x] >> shift & 0xFF) + (r[right] >> shift & 0xFF);
                ((row(rows[0]) + 2 * row(rows[1]) + row(rows[2]) + 8) / 16) << shift
            };
            *pixel = OPAQUE | channel(16) | channel(8) | channel(0);
        }
    }
    Bitmap::new(width, height, result)
}

/// The blocks that cover `area`, with `border` more on each side when the picture has them.
fn blocks_for(image: &Bitmap, area: PixelRect, block: usize, border: usize) -> [std::ops::Range<usize>; 2] {
    [(area.x, area.right(), image.width()), (area.y, area.bottom(), image.height())].map(|(start, end, size)| {
        (start as usize / block).saturating_sub(border)
            ..((end as usize).div_ceil(block) + border).min(size.div_ceil(block))
    })
}

fn mosaic(level: Level, image: &Bitmap, area: PixelRect, block: usize) -> Result<Vec<u32>> {
    let [columns, rows] = blocks_for(image, area, block, 0);
    let small = pixelate_blocks(level, image, block, columns.clone(), rows.clone())?;
    let width = area.width as usize;
    let mut result = bitmap::allocate(width, area.height as usize)?;
    result.par_chunks_exact_mut(width).enumerate().with_min_len(32).for_each(|(i, out)| {
        let line = small.row((area.y as usize + i) / block - rows.start);
        let mut x = area.x as usize;
        let mut rest = out;
        for color in &line[x / block - columns.start..] {
            let count = (block - x % block).min(rest.len());
            let (part, next) = rest.split_at_mut(count);
            part.fill(*color);
            rest = next;
            x += count;
        }
    });
    Ok(result)
}

fn soft_blur(level: Level, image: &Bitmap, area: PixelRect, block: usize) -> Result<Vec<u32>> {
    // One block for the interpolation and one for the smoothing.
    let [columns, rows] = blocks_for(image, area, block, 2);
    let small = smooth(&pixelate_blocks(level, image, block, columns.clone(), rows.clone())?)?;
    let width = area.width as usize;
    // Left neighbour and weight of the right one, in 1/256, for a position between two block centers.
    let place = |position: usize, first: usize, count: usize| {
        let twice = (2 * position + 1) as i64 - block as i64;
        let cell = twice.div_euclid(2 * block as i64);
        let weight = (twice.rem_euclid(2 * block as i64) * 128 / block as i64) as u32;
        let at = |cell: i64| (cell - first as i64).clamp(0, count as i64 - 1) as usize;
        (at(cell), at(cell + 1), weight)
    };
    let across: Vec<_> = (area.x..area.right()).map(|x| place(x as usize, columns.start, columns.len())).collect();
    let widen = |row: usize, out: &mut Vec<u16>| {
        let line = small.row(row);
        out.clear();
        out.extend(across.iter().flat_map(|(a, b, weight)| {
            let (a, b) = (line[*a].to_le_bytes(), line[*b].to_le_bytes());
            std::array::from_fn::<u16, 4, _>(|c| (a[c] as u32 * (256 - weight) + b[c] as u32 * weight) as u16)
        }));
    };
    let mut result = bitmap::allocate(width, area.height as usize)?;
    let band = (area.height as usize).div_ceil(rayon::current_num_threads()).max(32);
    result.par_chunks_mut(width * band).enumerate().for_each(|(n, part)| {
        let (mut above, mut below) = ((usize::MAX, Vec::new()), (usize::MAX, Vec::new()));
        for (i, out) in part.chunks_exact_mut(width).enumerate() {
            let (a, b, weight) = place(area.y as usize + n * band + i, rows.start, rows.len());
            if above.0 != a {
                if below.0 == a {
                    std::mem::swap(&mut above, &mut below);
                } else {
                    widen(a, &mut above.1);
                    above.0 = a;
                }
            }
            if below.0 != b {
                widen(b, &mut below.1);
                below.0 = b;
            }
            blend_rows(level, &above.1, &below.1, weight, bitmap::as_bytes_mut(out));
        }
    });
    Ok(result)
}

multiversion! {
    pub fn blend_rows(above: &[u16], below: &[u16], weight: u32, out: &mut [u8]) {
        for ((a, b), out) in above.iter().zip(below).zip(out) {
            *out = ((*a as u32 * (256 - weight) + *b as u32 * weight + 0x8000) >> 16) as u8;
        }
    }
}

/// Radii of three box blurs that together have the variance of a Gaussian.
fn gaussian_boxes(sigma: f32) -> [usize; 3] {
    let sigma = (sigma as f64).clamp(0.0, 500.0);
    let ideal = (4.0 * sigma * sigma + 1.0).sqrt();
    let small = ((ideal - 1.0) / 2.0).floor();
    let size = 2.0 * small + 1.0;
    let count = ((12.0 * sigma * sigma - 3.0 * size * size - 12.0 * size - 9.0) / (-4.0 * size - 4.0)).round();
    std::array::from_fn(|i| small as usize + usize::from(i as f64 >= count))
}

fn box_blur(level: Level, image: &Bitmap, area: PixelRect, radii: &[usize]) -> Result<Vec<u32>> {
    let radii: Vec<usize> = radii.iter().map(|r| (*r).min(2000)).filter(|r| *r > 0).collect();
    // Pixels beside the area belong to the average as well.
    let border = radii.iter().sum::<usize>() as i32;
    let outer = PixelRect::new(area.x - border, area.y - border, area.width + 2 * border, area.height + 2 * border)
        .intersect(image.bounds());
    let (width, height) = (outer.width as usize, outer.height as usize);
    let mut pixels = bitmap::reserve(width * height)?;
    for y in outer.y..outer.bottom() {
        pixels.extend_from_slice(&image.row(y as usize)[outer.x as usize..][..width]);
    }
    let mut other = bitmap::allocate(width, height)?;
    for radius in &radii {
        other.par_chunks_exact_mut(width).zip(pixels.par_chunks_exact(width)).with_min_len(32).for_each(
            |(out, row)| {
                blur_row(level, row, *radius, out);
            },
        );
        std::mem::swap(&mut pixels, &mut other);
    }
    // The order of the passes does not matter for the sums, but each rounds, so it is always the same.
    for radius in &radii {
        let band = height.div_ceil(rayon::current_num_threads()).max(*radius).max(32);
        other.par_chunks_mut(width * band).enumerate().for_each(|(n, out)| {
            blur_columns(level, &pixels, width, height, n * band, *radius, out);
        });
        std::mem::swap(&mut pixels, &mut other);
    }
    let mut result = bitmap::reserve(area.width as usize * area.height as usize)?;
    for y in area.y - outer.y..area.bottom() - outer.y {
        let start = y as usize * width + (area.x - outer.x) as usize;
        result.extend(pixels[start..start + area.width as usize].iter().map(|p| p | OPAQUE));
    }
    Ok(result)
}

/// Factor for dividing by the window size with a multiplication and a shift by 24.
fn reciprocal(radius: usize) -> u32 {
    let size = 2 * radius as u32 + 1;
    ((1 << 24) + size / 2) / size
}

multiversion! {
    pub fn blur_row(row: &[u32], radius: usize, out: &mut [u32]) {
        let last = row.len() - 1;
        let factor = reciprocal(radius);
        let channels = |p: u32| [p & 0xFF, p >> 8 & 0xFF, p >> 16 & 0xFF, 0];
        let mut sum = channels(row[0]).map(|c| c * (radius as u32 + 1));
        for i in 1..=radius {
            let add = channels(row[i.min(last)]);
            for c in 0..4 {
                sum[c] += add[c];
            }
        }
        for (x, out) in out.iter_mut().enumerate() {
            let scaled = |c: usize| (sum[c] * factor + (1 << 23)) >> 24;
            *out = scaled(0) | scaled(1) << 8 | scaled(2) << 16;
            let (add, gone) = (channels(row[(x + radius + 1).min(last)]), channels(row[x.saturating_sub(radius)]));
            for c in 0..4 {
                sum[c] = sum[c] + add[c] - gone[c];
            }
        }
    }
}

multiversion! {
    pub fn blur_columns(pixels: &[u32], width: usize, height: usize, first: usize, radius: usize, out: &mut [u32]) {
        let factor = reciprocal(radius);
        let row = |y: usize| bitmap::as_bytes(&pixels[y.min(height - 1) * width..][..width]);
        let mut sums = vec![0u32; width * 4];
        for i in 0..=2 * radius {
            for (sum, c) in sums.iter_mut().zip(row((first + i).saturating_sub(radius))) {
                *sum += *c as u32;
            }
        }
        for (i, out) in out.chunks_exact_mut(width).enumerate() {
            let y = first + i;
            let (add, gone) = (row(y + radius + 1), row(y.saturating_sub(radius)));
            let old = sums.iter_mut().zip(add.iter().zip(gone));
            for ((sum, (add, gone)), out) in old.zip(bitmap::as_bytes_mut(out)) {
                *out = ((*sum * factor + (1 << 23)) >> 24) as u8;
                *sum = *sum + *add as u32 - *gone as u32;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_page::Random;

    fn noise(width: usize, height: usize) -> Bitmap {
        let mut random = Random::new(11);
        let pixels = (0..width * height).map(|_| random.next(0x100_0000) as u32 | OPAQUE).collect();
        Bitmap::new(width, height, pixels).unwrap()
    }

    fn channel(p: u32, c: usize) -> u32 {
        p >> (8 * c) & 0xFF
    }

    fn join(c: [u32; 3]) -> u32 {
        OPAQUE | c[0] | c[1] << 8 | c[2] << 16
    }

    /// Straightforward average over a window with repeated edge pixels.
    fn slow_box(image: &[u32], w: usize, h: usize, r: i32, dx: i32, dy: i32) -> Vec<u32> {
        let f = reciprocal(r as usize) as u64;
        let at = |x: i32, y: i32| image[y.clamp(0, h as i32 - 1) as usize * w + x.clamp(0, w as i32 - 1) as usize];
        (0..(w * h) as i32)
            .map(|i| {
                let (x, y) = (i % w as i32, i / w as i32);
                join(std::array::from_fn(|c| {
                    let sum: u64 = (-r..=r).map(|n| channel(at(x + n * dx, y + n * dy), c) as u64).sum();
                    ((sum * f + (1 << 23)) >> 24) as u32
                }))
            })
            .collect()
    }

    #[test]
    fn box_blur_equals_the_slow_version_on_every_level() {
        let (w, h) = (83, 71);
        let image = noise(w, h);
        for radius in [1, 4, 40, 90] {
            let expected = slow_box(&slow_box(image.pixels(), w, h, radius, 1, 0), w, h, radius, 0, 1);
            for level in Level::available() {
                let mut target = image.clone();
                let effect = Effect::BoxBlur { radius: radius as usize };
                apply_with(level, &mut target, &image, Mask::rectangle(image.bounds()), effect, &[]).unwrap();
                assert!(target.pixels() == expected, "{level:?} {radius}");
                // A part gets the same pixels as the whole.
                let area = PixelRect::new(20, 30, 31, 17);
                let mut part = image.clone();
                apply_with(level, &mut part, &image, Mask::rectangle(area), effect, &[]).unwrap();
                assert_eq!(part.crop(area).unwrap().unwrap().pixels(), target.crop(area).unwrap().unwrap().pixels());
                assert_eq!(part.row(29), image.row(29));
            }
        }
    }

    #[test]
    fn flat_colors_survive_every_blur() {
        let image = Bitmap::new(60, 50, vec![0xFFFF_01FE; 3000]).unwrap();
        for effect in [
            Effect::BoxBlur { radius: 7 },
            Effect::GaussianBlur { sigma: 5.5 },
            Effect::SoftBlur { block: 12 },
            Effect::Mosaic { block: 7 },
        ] {
            let mut target = image.clone();
            apply(&mut target, &image, Mask::rectangle(image.bounds()), effect, &[]).unwrap();
            assert_eq!(target.pixels(), image.pixels(), "{effect:?}");
        }
    }

    #[test]
    fn gaussian_boxes_have_the_right_variance() {
        for sigma in [2.0f32, 3.0, 5.5, 20.0] {
            let variance: f64 = gaussian_boxes(sigma).iter().map(|r| ((2 * r + 1).pow(2) - 1) as f64 / 12.0).sum();
            assert!((variance.sqrt() - sigma as f64).abs() < 0.12 * sigma as f64, "{sigma}: {}", variance.sqrt());
        }
    }

    #[test]
    fn mosaic_averages_blocks_from_the_picture_corner() {
        let (w, h, block) = (50, 37, 8);
        let image = noise(w, h);
        let average = |x: usize, y: usize| {
            let (left, top) = (x / block * block, y / block * block);
            let all: Vec<u32> = (top..(top + block).min(h))
                .flat_map(|y| (left..(left + block).min(w)).map(move |x| (x, y)))
                .map(|(x, y)| image.pixels()[y * w + x])
                .collect();
            join(std::array::from_fn(|c| all.iter().map(|p| channel(*p, c)).sum::<u32>() / all.len() as u32))
        };
        let area = PixelRect::new(5, 6, 45, 31);
        for level in Level::available() {
            let mut target = image.clone();
            apply_with(level, &mut target, &image, Mask::rectangle(area), Effect::Mosaic { block }, &[]).unwrap();
            for (i, p) in target.pixels().iter().enumerate() {
                let (x, y) = (i % w, i / w);
                let expected = if area.contains(x as f64, y as f64) { average(x, y) } else { image.pixels()[i] };
                assert_eq!(*p, expected, "{level:?} {x} {y}");
            }
        }
        let small = pixelate(&image, block).unwrap();
        assert_eq!((small.width(), small.height()), (7, 5));
        assert_eq!(small.pixels()[7 * 4 + 6], average(49, 36));
    }

    #[test]
    fn soft_blur_is_the_same_for_parts_and_levels() {
        let image = noise(200, 150);
        let effect = Effect::SoftBlur { block: 12 };
        let whole: Vec<Bitmap> = Level::available()
            .into_iter()
            .map(|level| {
                let mut target = image.clone();
                apply_with(level, &mut target, &image, Mask::rectangle(image.bounds()), effect, &[]).unwrap();
                target
            })
            .collect();
        assert!(whole.iter().all(|b| b.pixels() == whole[0].pixels()));
        // In the middle of a block with an odd size the interpolation gives the smoothed average itself.
        let mut odd = image.clone();
        apply(&mut odd, &image, Mask::rectangle(image.bounds()), Effect::SoftBlur { block: 11 }, &[]).unwrap();
        let small = smooth(&pixelate(&image, 11).unwrap()).unwrap();
        assert_eq!(odd.row(5 + 33)[5 + 22], small.row(3)[2]);

        let area = PixelRect::new(61, 47, 53, 38);
        let mut part = image.clone();
        apply(&mut part, &image, Mask::rectangle(area), effect, &[]).unwrap();
        assert_eq!(part.crop(area).unwrap().unwrap().pixels(), whole[0].crop(area).unwrap().unwrap().pixels());
    }

    #[test]
    fn masks_cover_their_shape_and_keep_what_is_protected() {
        let image = noise(40, 40);
        let mut target = image.clone();
        let ellipse = Mask::ellipse(PixelRect::new(5, 5, 20, 10));
        apply(&mut target, &image, ellipse, Effect::Solid(0x12_3456), &[]).unwrap();
        assert_eq!(target.row(10)[5], 0xFF12_3456);
        assert_eq!(target.row(10)[24], 0xFF12_3456);
        assert_eq!(target.row(5)[5], image.row(5)[5]);
        assert_eq!(target.row(10)[25], image.row(10)[25]);

        // A mosaic over the mask must not bring back what is below it, not even with overlapping masks.
        let masked = target.clone();
        let keep =
            [ellipse, Mask::rectangle(PixelRect::new(10, 0, 5, 12)), Mask::rectangle(PixelRect::new(30, 0, 50, 50))];
        apply(
            &mut target,
            &image,
            Mask::rectangle(PixelRect::new(-5, -5, 100, 100)),
            Effect::Mosaic { block: 8 },
            &keep,
        )
        .unwrap();
        let mosaic = {
            let mut all = image.clone();
            apply(&mut all, &image, Mask::rectangle(image.bounds()), Effect::Mosaic { block: 8 }, &[]).unwrap();
            all
        };
        for y in 0..40 {
            for x in 0..40usize {
                let kept = keep.iter().any(|m| (m.span(y).0..m.span(y).1).contains(&(x as i32)));
                let expected = if kept { &masked } else { &mosaic };
                assert_eq!(target.row(y as usize)[x], expected.row(y as usize)[x], "{x} {y}");
            }
        }
    }
}
