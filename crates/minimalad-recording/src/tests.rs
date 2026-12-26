//! Tests of the real shaders and encoders with made-up pictures. The shaders run on the software renderer of Windows,
//! so that they need no graphics card.

use std::time::Duration;

use windows::Win32::Graphics::Dxgi::Common::*;

use crate::cursor;
use crate::geometry::PixelRect;
use crate::gpu::{Compositor, MemoryConverter, Turn, create_device};
use crate::pointer_effects::*;
use crate::video_format::{FrameRate, VideoFormat};

struct Picture {
    compositor: Compositor,
    device: windows::Win32::Graphics::Direct3D11::ID3D11Device,
    effects: PointerEffects,
}

impl Picture {
    fn new(width: i32, height: i32, scale: f64, effect: MouseEffect) -> Self {
        let (device, context) = create_device(None).unwrap();
        let format = VideoFormat::for_area(width, height, FrameRate::Fps30).unwrap();
        let mut effects = PointerEffects::new(scale);
        effects.set_effect(effect);
        Self { compositor: Compositor::new(&device, &context, (width, height), format).unwrap(), device, effects }
    }

    fn set(&mut self, pixels: &[u32]) {
        let bytes: Vec<u8> = pixels.iter().flat_map(|p| p.to_le_bytes()).collect();
        self.compositor.set_screen(&bytes);
    }

    fn draw(&mut self, pointer: Option<(i32, i32)>, held: Option<u32>, now: Duration) -> Vec<u32> {
        let mut highlights = Highlights::default();
        self.effects.draw(&mut highlights, self.compositor.size(), pointer, held, now);
        self.compositor.compose(&highlights, None);
        self.compositor.read_back().unwrap()
    }
}

/// Colors on the graphics card may be rounded differently.
fn is_close(a: u32, b: u32) -> bool {
    [0, 8, 16].iter().all(|s| (a >> s & 0xFF).abs_diff(b >> s & 0xFF) <= 1)
}

const fn ms(time: u64) -> Duration {
    Duration::from_millis(time)
}

#[test]
fn draws_halo_and_ring_that_disappears() {
    let mut picture = Picture::new(200, 200, 1.0, MouseEffect::Colors);
    picture.effects.click(100, 100, false, Duration::ZERO);
    let pixels = picture.draw(None, None, Duration::ZERO);
    assert_eq!(0, pixels[100 * 200 + 100]);
    assert!(is_close(LEFT_COLOR, pixels[100 * 200 + 110]), "{:06X}", pixels[100 * 200 + 110]);

    // The part that was drawn over is restored too.
    assert!(picture.draw(None, None, RING_TIME).iter().all(|p| *p == 0));

    let pixels = picture.draw(Some((100, 100)), None, RING_TIME);
    assert_ne!(0, pixels[100 * 200 + 100]);
    assert_eq!(0, pixels[100 * 200 + 130]);
}

#[test]
fn effects_are_cut_off_at_the_edge() {
    for effect in [MouseEffect::Colors, MouseEffect::Lens] {
        for (x, y) in [(0, 0), (199, 99), (-20, 50), (-5000, 9000)] {
            let mut picture = Picture::new(200, 100, 2.0, effect);
            picture.effects.click(x, y, true, Duration::ZERO);
            for time in (0..2000).step_by(400) {
                picture.draw(Some((x, y)), Some(RIGHT_COLOR), ms(time));
            }
        }
    }
}

#[test]
fn shows_either_colors_or_the_lens() {
    const SIZE: usize = 600;
    let original: Vec<u32> = (0..SIZE * SIZE).map(|i| if i % SIZE == 340 { 0 } else { 0x808080 }).collect();
    for (effect, colors, lens) in
        [(MouseEffect::Colors, true, false), (MouseEffect::Lens, false, true), (MouseEffect::None, false, false)]
    {
        let mut picture = Picture::new(SIZE as i32, SIZE as i32, 1.0, effect);
        picture.set(&original);
        picture.effects.click(300, 300, false, Duration::ZERO);
        let pixels = picture.draw(Some((300, 300)), Some(LEFT_COLOR), ms(300));
        assert_eq!(colors, pixels.iter().any(|p| (p & 0xFF).abs_diff(p >> 16 & 0xFF) > 2), "{effect:?}");
        // The line has moved away from the pointer.
        assert_eq!(lens, pixels[250 * SIZE + 340] != 0, "{effect:?}");
    }
}

#[test]
fn enlarges_the_clicked_place_for_a_moment() {
    const SIZE: usize = 600;
    const CLICK: usize = 300;
    let mut picture = Picture::new(SIZE as i32, SIZE as i32, 1.0, MouseEffect::Lens);
    let original: Vec<u32> = (0..SIZE * SIZE).map(|i| if i % SIZE == CLICK + 50 { 0x00FF00 } else { 0 }).collect();
    picture.set(&original);
    let click = CLICK as i32;
    picture.effects.click(click, click, false, Duration::ZERO);
    let mut line_distance = |now: Duration, pointer_x: i32, again: bool| {
        if again {
            picture.effects.click(click, click, false, now);
        }
        let pixels = picture.draw(Some((pointer_x, click)), None, now);
        // The brightest green that is not the white rim.
        let green = |d: usize| {
            let pixel = pixels[CLICK * SIZE + CLICK + d];
            (pixel >> 8 & 0xFF) as i32 - (pixel & 0xFF) as i32
        };
        (45..110).rev().max_by_key(|d| green(*d)).unwrap()
    };

    // A line 50 pixels beside the click moves to 50 x 1.8.
    assert_eq!(50, line_distance(Duration::ZERO, click, false));
    assert!((60..=80).contains(&line_distance(LENS_GROW_TIME / 2, click, false)));
    assert!((89..=91).contains(&line_distance(ms(700), click, false)));
    assert!((50..=140).contains(&line_distance(LENS_TIME, click, false)));
    assert_eq!(50, line_distance(LENS_TIME + LENS_GROW_TIME * 2, click, false));

    // Leaving the clicked place closes the lens early.
    let again = Duration::from_secs(5);
    line_distance(again, click, true);
    line_distance(again + LENS_GROW_TIME, click, false);
    line_distance(again + LENS_GROW_TIME, click - 100, false);
    assert_eq!(50, line_distance(again + LENS_GROW_TIME * 2, click - 100, false));
}

#[test]
fn many_clicks_fit_into_the_shader() {
    let mut effects = PointerEffects::new(1.0);
    for i in 0..100 {
        effects.click(i, i, false, ms(1));
    }
    let mut highlights = Highlights::default();
    effects.draw(&mut highlights, (200, 200), Some((5, 5)), None, ms(2));
    assert_eq!(MAX_RINGS, highlights.rings.len());
    assert_eq!(99, highlights.rings.last().unwrap().x);
}

#[test]
fn draws_every_kind_of_pointer() {
    let mut picture = Picture::new(200, 200, 1.0, MouseEffect::None);
    for (shape, background) in [(cursor::arrow(), 0x336699), (cursor::text_pointer(), 0xFFFFFF)] {
        let shape = shape.expect("the pointers of Windows");
        picture.set(&vec![background; 200 * 200]);
        picture.compositor.set_pointer(&shape).unwrap();
        // Partly outside, then completely visible.
        picture.compositor.compose(&Highlights::default(), Some((-5, 190)));
        picture.compositor.compose(&Highlights::default(), Some((50, 50)));
        let pixels = picture.compositor.read_back().unwrap();
        let changed = pixels.iter().filter(|p| !is_close(**p, background)).count();
        assert!((10..2000).contains(&changed), "{changed} pixels");
        // Everything around the pointer is as before.
        let outside = |i: usize| {
            !(50..50 + shape.width as usize).contains(&(i % 200))
                || !(50..50 + shape.height as usize).contains(&(i / 200))
        };
        assert!(pixels.iter().enumerate().all(|(i, p)| !outside(i) || *p == background));
    }
}

#[test]
fn turned_monitors_arrive_upright() {
    // Both corners of a monitor of 30 x 20 on the desktop.
    for (rotation, first, last) in [
        (DXGI_MODE_ROTATION_IDENTITY, (0, 0), (29, 19)),
        (DXGI_MODE_ROTATION_ROTATE90, (0, 29), (19, 0)),
        (DXGI_MODE_ROTATION_ROTATE180, (29, 19), (0, 0)),
        (DXGI_MODE_ROTATION_ROTATE270, (19, 0), (0, 29)),
    ] {
        let turn = Turn::new(rotation, 30, 20);
        assert_eq!((first, last), (turn.at(0, 0), turn.at(29, 19)), "{rotation:?}");
    }
}

#[test]
fn turned_monitors_are_copied() {
    use windows::Win32::Graphics::Direct3D11::*;
    // A monitor of 100 x 80 on the desktop, turned by 90 degrees: its picture has 80 x 100 pixels.
    let turn = Turn::new(DXGI_MODE_ROTATION_ROTATE90, 100, 80);
    let desktop = |x: i32, y: i32| 0x100000 | (x as u32) << 8 | y as u32;
    let mut stored = vec![0u32; 80 * 100];
    for y in 0..80 {
        for x in 0..100 {
            let (sx, sy) = turn.at(x, y);
            stored[(sy * 80 + sx) as usize] = desktop(x, y);
        }
    }
    let mut picture = Picture::new(70, 64, 1.0, MouseEffect::None);
    let description = D3D11_TEXTURE2D_DESC {
        Width: 80,
        Height: 100,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        ..Default::default()
    };
    let data = D3D11_SUBRESOURCE_DATA { pSysMem: stored.as_ptr().cast(), SysMemPitch: 320, SysMemSlicePitch: 0 };
    let mut texture = None;
    // SAFETY: the data covers the described texture.
    unsafe { picture.device.CreateTexture2D(&description, Some(&data), Some(&mut texture)).unwrap() };
    picture.compositor.copy_screen(&texture.unwrap(), turn, PixelRect::new(20, 10, 60, 50), (5, 7)).unwrap();
    picture.compositor.compose(&Highlights::default(), None);
    let pixels = picture.compositor.read_back().unwrap();
    for y in 0..64 {
        for x in 0..70 {
            let inside = (5..65).contains(&x) && (7..57).contains(&y);
            let expected = if inside { desktop(x - 5 + 20, y - 7 + 10) } else { 0 };
            assert_eq!(expected, pixels[(y * 70 + x) as usize], "{x}, {y}");
        }
    }
}

#[test]
fn colors_of_the_memory_converter() {
    let mut picture = Picture::new(64, 64, 1.0, MouseEffect::None);
    // BT.709 with limited range.
    for (color, y, u, v) in [
        (0xFFFFFF, 235, 128, 128),
        (0x000000, 16, 128, 128),
        (0xFF0000, 63, 102, 240),
        (0x00FF00, 173, 42, 26),
        (0x0000FF, 32, 240, 118),
    ] {
        picture.set(&vec![color; 64 * 64]);
        picture.compositor.compose(&Highlights::default(), None);
        let mut out = vec![0; 64 * 64 * 3 / 2];
        MemoryConverter::new(&picture.compositor).unwrap().convert(&picture.compositor, &mut out).unwrap();
        for (i, expected) in
            [(0, y), (64 * 64 - 1, y), (64 * 64, u), (64 * 64 + 1, v), (64 * 96 - 2, u), (64 * 96 - 1, v)]
        {
            assert!(out[i].abs_diff(expected) <= 1, "{color:06X} at {i}: {} instead of {expected}", out[i]);
        }
    }
}

/// Encodes made-up pictures and compares the colors of the decoded video.
fn encode_and_decode(hardware: bool, (width, height): (i32, i32), pictures: i64) {
    use std::sync::Arc;
    use windows::Win32::Media::MediaFoundation::*;
    use windows::core::PCWSTR;

    use crate::audio_timeline::BYTES_PER_FRAME;
    use crate::encoder::{Encoder, PicturePool, Progress, memory_sample};
    use crate::gpu::VideoConverter;
    use crate::media::Media;

    let _com = minimalad_win32::shell::ComApartment::new(minimalad_win32::shell::COINIT_MULTITHREADED);
    let media = Arc::new(Media::start().expect("media components").unwrap());
    let card = crate::monitors().first().and_then(|m| crate::screen_source::adapter_of(m.bounds));
    if hardware && card.is_none() {
        println!("skipped: no graphics card shows a monitor");
        return;
    }
    let (device, context) = create_device(card.as_ref().filter(|_| hardware).map(|c| &c.0)).unwrap();
    let format = VideoFormat::for_area(width, height, FrameRate::Fps30).unwrap();
    let mut compositor = Compositor::new(&device, &context, (width, height), format).unwrap();
    let path = std::env::temp_dir().join(format!("minimalad-rec-colors-{}-{hardware}-{width}.mp4", std::process::id()));
    let progress = Arc::new(Progress::default());
    let (manager, token) = media.device_manager().unwrap();
    // SAFETY: the token belongs to this manager.
    unsafe { manager.ResetDevice(&device, token).unwrap() };
    let target = card.as_ref().filter(|_| hardware).map(|c| (&manager, c.1));
    let encoder = match Encoder::start(&media, &format, target, &path, &progress) {
        Ok(Some(encoder)) => encoder,
        other if hardware => {
            println!("skipped: no hardware encoder ({:?})", other.err());
            return;
        }
        other => panic!("no encoder: {:?}", other.err()),
    };
    println!("{}", encoder.name);
    // Four vertical bars.
    let colors = [
        (0xFFFFFFu32, [235u8, 128, 128]),
        (0xFF0000, [63, 102, 240]),
        (0x00FF00, [173, 42, 26]),
        (0x0000FF, [32, 240, 118]),
    ];
    let bytes: Vec<u8> =
        (0..width * height).flat_map(|i| colors[(i % width * 4 / width) as usize].0.to_le_bytes()).collect();
    compositor.set_screen(&bytes);
    let mut card_parts = hardware
        .then(|| (PicturePool::new(&media, &manager, &format).unwrap(), VideoConverter::new(&compositor).unwrap()));
    let frame_bytes = (format.width * format.height * 3 / 2) as usize;
    for number in 0..pictures {
        compositor.compose(&Highlights::default(), None);
        let sample = if let Some((pool, converter)) = &mut card_parts {
            let (sample, texture, index) = loop {
                match pool.take().unwrap() {
                    Some(free) => break free,
                    None => std::thread::sleep(ms(2)),
                }
            };
            converter.convert(&texture, index).unwrap();
            sample
        } else {
            let converter = MemoryConverter::new(&compositor).unwrap();
            memory_sample(&media, frame_bytes, |out| converter.convert(&compositor, out)).unwrap()
        };
        encoder.write_picture(sample, number * format.interval(), format.interval()).unwrap();
        encoder.write_sound(&media, number * 1600, &vec![0; 1600 * BYTES_PER_FRAME]).unwrap();
    }
    let ending = encoder.end(false);
    assert!(ending.is_complete && ending.error.is_none(), "{ending:?}");

    let name = minimalad_win32::wide(&path);
    let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    // SAFETY: plain calls; the buffer is only read while it is locked, within its length.
    unsafe {
        let reader = MFCreateSourceReaderFromURL(PCWSTR(name.as_ptr()), None).unwrap();
        let nv12 = media.media_type(&MFMediaType_Video, &MFVideoFormat_NV12).unwrap();
        reader.SetCurrentMediaType(video, None, &nv12).unwrap();
        let size = reader.GetCurrentMediaType(video).unwrap().GetUINT64(&MF_MT_FRAME_SIZE).unwrap();
        assert_eq!(format.width as u64, size >> 32);
        // The decoder may round the height up to whole blocks.
        let (stride, rows) = ((size >> 32) as usize, (size & 0xFFFF_FFFF) as usize);
        let mut count = 0;
        loop {
            let (mut flags, mut sample) = (0, None);
            reader.ReadSample(video, 0, None, Some(&mut flags), None, Some(&mut sample)).unwrap();
            if let Some(sample) = sample {
                count += 1;
                if count == pictures {
                    let buffer = sample.ConvertToContiguousBuffer().unwrap();
                    let (mut data, mut length) = (std::ptr::null_mut(), 0);
                    buffer.Lock(&mut data, None, Some(&mut length)).unwrap();
                    let picture = std::slice::from_raw_parts(data, length as usize);
                    for (bar, (color, expected)) in colors.iter().enumerate() {
                        let (x, y) = (((bar * 2 + 1) * stride / 8) & !1, (format.height as usize / 2) & !1);
                        let chroma = stride * rows + y / 2 * stride + x;
                        let found = [picture[y * stride + x], picture[chroma], picture[chroma + 1]];
                        assert!(
                            found.iter().zip(expected).all(|(a, b)| a.abs_diff(*b) <= 4),
                            "{color:06X}: {found:?} {expected:?}"
                        );
                    }
                    buffer.Unlock().unwrap();
                }
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                break;
            }
        }
        assert_eq!(pictures, count);
    }
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn hardware_video_has_the_right_colors() {
    encode_and_decode(true, (640, 360), 45);
}

#[test]
fn hardware_video_of_a_huge_area_is_scaled() {
    encode_and_decode(true, (5120, 2880), 10);
}

#[test]
fn software_video_has_the_right_colors() {
    encode_and_decode(false, (640, 360), 45);
}

#[test]
fn a_recording_that_cannot_be_written_reports_an_error() {
    use crate::{Recorder, RecordingOptions};

    let missing = std::env::temp_dir().join(format!("minimalad-rec-missing-{}", std::process::id()));
    let area = PixelRect::new(0, 0, 100, 100);
    let (sender, receiver) = std::sync::mpsc::channel();
    let mut options = RecordingOptions::new(area, missing.join("video.mp4"));
    options.on_finished = Some(Box::new(move || sender.send(()).unwrap()));
    let recorder = Recorder::start(options).unwrap();
    let error = recorder.wait(Duration::from_secs(20)).expect("a result").unwrap_err();
    assert!(error.code != 0 && !error.message.is_empty() && error.partial_file.is_none(), "{error:?}");
    receiver.recv_timeout(Duration::from_secs(5)).unwrap();

    // An existing file is not overwritten.
    let existing = std::env::temp_dir().join(format!("minimalad-rec-existing-{}.mp4", std::process::id()));
    std::fs::write(&existing, b"keep").unwrap();
    let recorder = Recorder::start(RecordingOptions::new(area, existing.clone())).unwrap();
    assert!(recorder.wait(Duration::from_secs(20)).expect("a result").is_err());
    assert_eq!(b"keep", std::fs::read(&existing).unwrap().as_slice());
    std::fs::remove_file(&existing).unwrap();

    let small = PixelRect::new(0, 0, 63, 500);
    assert!(Recorder::start(RecordingOptions::new(small, missing.join("video.mp4"))).is_err());
}
