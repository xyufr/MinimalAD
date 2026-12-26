//! Recognizes the text of a raw picture several times.
//! `ocr_bench <file> <width> <height> <language> [runs]`: the file holds 32-bit pixels in the order blue, green, red, unused.

use std::sync::atomic::AtomicBool;
use std::time::Instant;

use minimalad_capture::Bitmap;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [file, width, height, language, rest @ ..] = args.as_slice() else {
        panic!("see the first lines of the source")
    };
    let bytes = std::fs::read(file).expect("read the picture");
    let pixels = bytes.as_chunks::<4>().0.iter().map(|p| u32::from_le_bytes(*p)).collect();
    let size = (width.parse().expect("width"), height.parse().expect("height"));
    let image = Bitmap::new(size.0, size.1, pixels).expect("a picture of this size");
    let runs = rest.first().map_or(7, |r| r.parse().expect("runs"));
    let mut text = String::new();
    let mut times: Vec<f64> = (0..runs)
        .map(|_| {
            let start = Instant::now();
            text = minimalad_ocr::recognize(&image, language, &AtomicBool::new(false)).expect("recognize");
            start.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    let first = times[0];
    times.sort_by(f64::total_cmp);
    println!(
        "OCR {width} x {height}: {:.1} ms, first {first:.1} ms, {} characters",
        times[runs / 2],
        text.chars().count()
    );
}
