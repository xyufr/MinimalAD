//! The synthetic pages of the C# tests, made with the same random numbers.

use crate::bitmap::Bitmap;

pub const PAGE_WIDTH: usize = 200;

/// `System.Random` with a seed.
pub struct Random {
    seeds: [i32; 56],
    next: usize,
    nextp: usize,
}

impl Random {
    pub fn new(seed: i32) -> Self {
        let mut seeds = [0; 56];
        let mut mj = 161_803_398 - if seed == i32::MIN { i32::MAX } else { seed.abs() };
        seeds[55] = mj;
        let mut mk = 1;
        let mut ii = 0;
        for _ in 1..55 {
            ii += 21;
            if ii >= 55 {
                ii -= 55;
            }
            seeds[ii] = mk;
            mk = mj - mk;
            if mk < 0 {
                mk += i32::MAX;
            }
            mj = seeds[ii];
        }
        for _ in 1..5 {
            for i in 1..56 {
                let mut n = i + 30;
                if n >= 55 {
                    n -= 55;
                }
                seeds[i] = seeds[i].wrapping_sub(seeds[1 + n]);
                if seeds[i] < 0 {
                    seeds[i] += i32::MAX;
                }
            }
        }
        Self { seeds, next: 0, nextp: 21 }
    }

    pub fn next(&mut self, max: i32) -> i32 {
        self.next = if self.next + 1 >= 56 { 1 } else { self.next + 1 };
        self.nextp = if self.nextp + 1 >= 56 { 1 } else { self.nextp + 1 };
        let mut value = self.seeds[self.next].wrapping_sub(self.seeds[self.nextp]);
        if value == i32::MAX {
            value -= 1;
        }
        if value < 0 {
            value += i32::MAX;
        }
        self.seeds[self.next] = value;
        (value as f64 * (1.0 / i32::MAX as f64) * max as f64) as i32
    }
}

/// A long page with text-like marks that differ on every line, white between the lines.
pub fn create_page(height: usize) -> Vec<u32> {
    let mut random = Random::new(7);
    let mut page = vec![0xFF_FFFF; PAGE_WIDTH * height];
    for line in (5..).step_by(20).take_while(|line| line + 10 < height) {
        for x in (5..150).step_by(6) {
            for y in random.next(5) as usize..10 {
                let at = (line + y) * PAGE_WIDTH + x;
                page[at] = 0x202020;
                page[at + 1] = 0x202020;
            }
        }
    }
    page
}

pub fn frame_pixels(page: &[u32], scroll: usize, height: usize, header: usize, footer: usize) -> Vec<u32> {
    let mut frame = page[scroll * PAGE_WIDTH..][..PAGE_WIDTH * height].to_vec();
    let thumb = scroll * height / (page.len() / PAGE_WIDTH);
    for (y, row) in frame.as_chunks_mut::<PAGE_WIDTH>().0.iter_mut().enumerate() {
        if y < header || y >= height - footer {
            // Stripes, so that the fixed parts have edges as well.
            row.fill(if y % 4 < 2 { 0x1A56DB } else { 0xFF_FFFF });
        }
        row[PAGE_WIDTH - 3..].fill(if (thumb..thumb + 40).contains(&y) { 0x808080 } else { 0xE0E0E0 });
    }
    frame
}

/// What a window shows: fixed header and footer, the page in between and a moving scroll bar.
pub fn take_frame(page: &[u32], scroll: usize, height: usize, header: usize, footer: usize) -> Bitmap {
    Bitmap::new(PAGE_WIDTH, height, frame_pixels(page, scroll, height, header, footer)).unwrap()
}

#[test]
fn random_numbers_are_those_of_dotnet() {
    let mut random = Random::new(7);
    let first: Vec<i32> = (0..6).map(|_| random.next(1000)).collect();
    assert_eq!(first, DOTNET_SEED_7);
}

const DOTNET_SEED_7: [i32; 6] = [383, 871, 660, 52, 366, 676];
