//! Times of capture, effects, joining and export. Captured pictures are dropped at once and never saved.
//! `cargo run --release -p minimalad-capture --example capture_bench`

use std::hint::black_box;
use std::time::Instant;

use minimalad_capture::effects::{Effect, Mask, apply_with, pixelate};
use minimalad_capture::encode::{Format, to_memory};
use minimalad_capture::simd::Level;
use minimalad_capture::stitcher::ScrollStep;
use minimalad_capture::{Bitmap, ScrollStitcher, duplication, grab, pdf, screen};
use minimalad_win32::process::own_memory;

/// Median and shortest time in milliseconds.
fn time<T>(name: &str, runs: usize, mut work: impl FnMut() -> T) {
    let mut times: Vec<f64> = (0..runs)
        .map(|_| {
            let start = Instant::now();
            black_box(work());
            start.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    times.sort_by(f64::total_cmp);
    println!("{name:<44} {:>8.2} ms  (best {:.2})", times[runs / 2], times[0]);
}

const WIDTH: usize = 1200;
const VIEW: usize = 900;
const STEP: usize = 450;
const FRAMES: usize = 41;

/// Text-like marks with a simple generator that is easy to repeat in other languages.
fn page(height: usize) -> Vec<u32> {
    let mut state = 12345u32;
    let mut next = |max: u32| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 16) % max
    };
    let mut page = vec![0xFFFF_FFFF; WIDTH * height];
    for line in (5..height - 20).step_by(20) {
        for x in (20..WIDTH - 220).step_by(7) {
            for y in next(6) as usize..12 {
                page[(line + y) * WIDTH + x..][..2].fill(0xFF20_2020);
            }
        }
    }
    page
}

fn main() {
    let area = screen::virtual_screen();
    println!(
        "Screen {} x {}, HDR: {}, best level: {:?}",
        area.width,
        area.height,
        duplication::has_hdr(area),
        Level::best()
    );
    let start = own_memory().private_bytes;
    time("GDI, one picture", 15, || grab::ScreenGrabber::default().grab(area).is_ok());
    let mut grabber = grab::ScreenGrabber::default();
    let mut buffer = Vec::new();
    time("GDI, buffers reused", 15, || grabber.grab_into(area, &mut buffer).is_ok());
    drop((grabber, buffer));
    time("capture() with the HDR check", 15, || grab::capture(area).is_ok());
    let full_hd = minimalad_capture::PixelRect::new(area.x, area.y, 1920.min(area.width), 1080.min(area.height));
    time("capture(), 1920 x 1080", 15, || grab::capture(full_hd).is_ok());
    let after = own_memory().private_bytes;
    println!("  private memory kept after GDI: {:.1} MB", (after as f64 - start as f64) / 1e6);
    match duplication::capture(area) {
        Ok(image) => {
            // Both must show the same, apart from what moved on the screen in between.
            if let Ok(gdi) = grab::ScreenGrabber::default().grab(area) {
                let different = image.pixels().iter().zip(gdi.pixels()).filter(|(a, b)| a != b).count();
                println!(
                    "  pixels that differ from GDI: {:.3} %",
                    different as f64 * 100.0 / gdi.pixels().len() as f64
                );
            }
            time("Desktop Duplication, one picture", 9, || duplication::capture(area).is_ok());
        }
        Err(e) => println!("Desktop Duplication does not work here: {e}"),
    }
    println!("  private memory kept after it: {:.1} MB", (own_memory().private_bytes as f64 - after as f64) / 1e6);

    let pixels = (0..3840 * 2160u32).map(|i| i.wrapping_mul(2_654_435_761) | 0xFF00_0000).collect();
    let image = Bitmap::new(3840, 2160, pixels).unwrap();
    let whole = Mask::rectangle(image.bounds());
    println!("4K picture, whole area:");
    time("pixelate for the UI, block 12", 15, || pixelate(&image, 12));
    for level in [Level::Sse2, Level::Avx2] {
        for effect in [
            Effect::Mosaic { block: 12 },
            Effect::SoftBlur { block: 12 },
            Effect::BoxBlur { radius: 12 },
            Effect::GaussianBlur { sigma: 8.0 },
            Effect::Solid(0),
        ] {
            let mut target = image.clone();
            target.make_mut();
            time(&format!("{level:?} {effect:?}"), 9, || apply_with(level, &mut target, &image, whole, effect, &[]));
        }
    }

    println!("Joining {FRAMES} pictures of {WIDTH} x {VIEW}, {STEP} rows apart:");
    let page = page(VIEW + STEP * FRAMES);
    let frame = |i: usize| Bitmap::new(WIDTH, VIEW, page[i * STEP * WIDTH..][..VIEW * WIDTH].to_vec()).unwrap();
    let frames: Vec<Bitmap> = (0..FRAMES).map(frame).collect();
    for level in Level::available() {
        time(&format!("{level:?}, all"), 5, || {
            let mut stitcher = ScrollStitcher::with_level(frames[0].clone(), level).unwrap();
            for frame in &frames[1..] {
                assert_eq!(stitcher.add(frame, STEP, 1.0).unwrap(), ScrollStep::Added);
            }
        });
    }
    let mut stitcher = ScrollStitcher::new(frames[0].clone()).unwrap();
    for frame in &frames[1..] {
        stitcher.add(frame, STEP, 1.0).unwrap();
    }
    println!(
        "  {} rows, {:.1} MB of {:.1} MB uncompressed",
        stitcher.height(),
        stitcher.memory() as f64 / 1e6,
        (stitcher.height() * WIDTH * 4) as f64 / 1e6
    );
    time("no overlap, one picture", 5, || {
        let far = Bitmap::new(WIDTH, VIEW, page[3 * STEP * WIDTH + 7 * WIDTH..][..VIEW * WIDTH].to_vec()).unwrap();
        ScrollStitcher::new(frames[0].clone()).unwrap().add(&far, 0, 1.0).unwrap()
    });
    let (mut pdf_size, mut png_size) = (0, 0);
    time("PDF", 3, || {
        let mut file = Vec::new();
        pdf::write(&mut file, &stitcher).unwrap();
        pdf_size = file.len();
    });
    time("PNG", 3, || png_size = to_memory(&stitcher, Format::Png).unwrap().len());
    println!("  PDF {:.2} MB, PNG {:.2} MB", pdf_size as f64 / 1e6, png_size as f64 / 1e6);
}
