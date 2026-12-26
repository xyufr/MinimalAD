//! What the user draws on a screenshot. The same commands show it on the screen and make the final picture, so both
//! look the same.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use minimalad_capture::annotation::{Color as Rgb, LineShape, Point, TEXT_FONTS};
use minimalad_capture::effects::{Mask, pixelate, smooth};
use minimalad_capture::{Bitmap, CaptureError, PixelRect};
use minimalad_toolkit::renderer::layered::Layered;
use minimalad_toolkit::renderer::{Brushed, Picture, TextEngine};
use minimalad_toolkit::window::text_engine;
use minimalad_toolkit::{Color, Scene, TextStyle, pt, rect};

/// Everything is in pixels of the screenshot.
#[derive(Clone, Debug, PartialEq)]
pub enum Annotation {
    Shape {
        from: Point,
        to: Point,
        ellipse: bool,
        width: f64,
        color: Rgb,
    },
    Line {
        shape: LineShape,
        width: f64,
        color: Rgb,
    },
    /// Pencil, and marker with less opacity.
    Stroke {
        points: Vec<Point>,
        width: f64,
        color: Color,
    },
    /// Hides what is below for good.
    Cover {
        mask: Mask,
        color: Color,
    },
    MosaicStroke {
        points: Vec<Point>,
        width: f64,
        block: usize,
    },
    Mosaic {
        mask: Mask,
        block: usize,
        soft: bool,
    },
    /// Brings the original screenshot back.
    Erase {
        points: Vec<Point>,
        width: f64,
    },
    Text {
        at: Point,
        text: Rc<str>,
        size: f64,
        color: Rgb,
    },
}

pub fn opaque((r, g, b): Rgb) -> Color {
    Color::rgb(u32::from_be_bytes([0, r, g, b]))
}

struct Shared(Bitmap);

impl AsRef<[u8]> for Shared {
    fn as_ref(&self) -> &[u8] {
        self.0.bytes()
    }
}

/// For drawing, without a copy of the pixels.
pub fn picture(image: &Bitmap) -> Option<Rc<Picture>> {
    Picture::shared(image.width() as u32, image.height() as u32, Arc::new(Shared(image.clone())))
}

/// The screenshot and its coarse copies, which are made when they are needed first.
pub struct Sources {
    pub image: Bitmap,
    pub picture: Rc<Picture>,
    small: RefCell<BTreeMap<(usize, bool), Rc<Picture>>>,
}

impl Sources {
    pub fn new(image: Bitmap) -> Result<Self, CaptureError> {
        let picture = picture(&image).ok_or(CaptureError::WrongSize)?;
        Ok(Self { image, picture, small: RefCell::default() })
    }

    fn small(&self, block: usize, soft: bool) -> Option<Rc<Picture>> {
        if let Some(found) = self.small.borrow().get(&(block, soft)) {
            return Some(found.clone());
        }
        let mut small = pixelate(&self.image, block).ok()?;
        if soft {
            small = smooth(&small).ok()?;
        }
        let made = picture(&small)?;
        self.small.borrow_mut().insert((block, soft), made.clone());
        Some(made)
    }
}

/// How pixels of the screenshot map to units of a scene.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    /// The pixel at the top left corner of the scene.
    pub origin: (f64, f64),
    /// Pixels per unit.
    pub scale: f64,
}

impl Place {
    pub fn point(&self, p: Point) -> minimalad_toolkit::Point {
        pt(((p.x - self.origin.0) / self.scale) as f32, ((p.y - self.origin.1) / self.scale) as f32)
    }

    pub fn length(&self, length: f64) -> f32 {
        (length / self.scale) as f32
    }

    pub fn rect(&self, r: PixelRect) -> minimalad_toolkit::Rect {
        let at = self.point(Point::new(r.x.into(), r.y.into()));
        rect(at.x, at.y, self.length(r.width.into()), self.length(r.height.into()))
    }

    fn points(&self, points: &[Point]) -> Rc<[minimalad_toolkit::Point]> {
        let mut list: Vec<_> = points.iter().map(|p| self.point(*p)).collect();
        if let [only] = list[..] {
            // With round ends, a very short line is the dot a single click leaves.
            list.push(pt(only.x + 0.01, only.y));
        }
        list.into()
    }
}

/// Font of text annotations. Chinese characters come from the fallback fonts of Windows.
pub fn text_style(engine: &TextEngine, size: f32) -> TextStyle {
    TextStyle::size(size).top().face(engine.custom_face(TEXT_FONTS[0]))
}

/// The same for every line, also when some of them need another font.
pub fn line_height(engine: &TextEngine, style: &TextStyle) -> f32 {
    engine.measure("Ág", style, 0.0).h
}

pub fn draw(scene: &mut Scene, sources: &Sources, place: Place, items: &[Annotation], preview: Option<&Annotation>) {
    // A mosaic samples the untouched screenshot, so it must not uncover what is hidden.
    let covers: Rc<[_]> = items
        .iter()
        .filter_map(|a| match a {
            Annotation::Cover { mask, .. } => Some((place.rect(mask.area), mask.ellipse)),
            _ => None,
        })
        .collect();
    let (corner, unit) = (place.point(Point::default()), place.length(1.0));
    for (index, item) in items.iter().chain(preview).enumerate() {
        match item {
            Annotation::Shape { from, to, ellipse, width, color } => {
                let (a, b) = (place.point(*from), place.point(*to));
                let width = place.length(*width);
                // Borders are drawn inside, but the line belongs on the points.
                let area = rect(a.x.min(b.x), a.y.min(b.y), (a.x - b.x).abs(), (a.y - b.y).abs()).outset(width / 2.0);
                let border = Some((width, opaque(*color)));
                if *ellipse {
                    scene.ellipse(area, Color::TRANSPARENT, border);
                } else {
                    scene.rounded(area, width / 2.0, Color::TRANSPARENT, border);
                }
            }
            Annotation::Line { shape, width, color } => {
                let color = opaque(*color);
                scene.curve(place.points(&shape.shaft), false, place.length(*width), color, None);
                if let Some(head) = &shape.head {
                    scene.polygon(place.points(head), color, 0.0, color);
                }
            }
            Annotation::Stroke { points, width, color } => {
                scene.curve(place.points(points), false, place.length(*width), *color, None);
            }
            Annotation::Cover { mask, color } if mask.ellipse => scene.ellipse(place.rect(mask.area), *color, None),
            Annotation::Cover { mask, color } => scene.fill(place.rect(mask.area), *color),
            Annotation::MosaicStroke { points, width, block } => {
                if let Some(small) = sources.small(*block, false) {
                    let shape = Brushed::Stroke { points: place.points(points), width: place.length(*width) };
                    let keep = covers_before(items, index, &covers);
                    scene.brushed(shape, &small, corner, unit * *block as f32, false, keep);
                }
            }
            Annotation::Mosaic { mask, block, soft } => {
                if let Some(small) = sources.small(*block, *soft) {
                    let area = place.rect(mask.area);
                    let shape = if mask.ellipse { Brushed::Ellipse(area) } else { Brushed::Rect(area) };
                    let keep = covers_before(items, index, &covers);
                    scene.brushed(shape, &small, corner, unit * *block as f32, *soft, keep);
                }
            }
            Annotation::Erase { points, width } => {
                let shape = Brushed::Stroke { points: place.points(points), width: place.length(*width) };
                scene.brushed(shape, &sources.picture, corner, unit, false, [].into());
            }
            Annotation::Text { at, text, size, color } => {
                let engine = text_engine();
                let style = text_style(&engine, place.length(*size));
                let (at, height) = (place.point(*at), line_height(&engine, &style));
                for (i, line) in text.split('\n').enumerate() {
                    let width = engine.measure(line, &style, 0.0).w + 2.0;
                    scene.text(rect(at.x, at.y + height * i as f32, width, height), line, style, opaque(*color));
                }
            }
        }
    }
}

fn covers_before(
    items: &[Annotation],
    index: usize,
    covers: &Rc<[(minimalad_toolkit::Rect, bool)]>,
) -> Rc<[(minimalad_toolkit::Rect, bool)]> {
    let count = items[..index.min(items.len())].iter().filter(|a| matches!(a, Annotation::Cover { .. })).count();
    if count == covers.len() { covers.clone() } else { covers[..count].into() }
}

/// The part `area` of the screenshot with the annotations.
pub fn render(sources: &Sources, items: &[Annotation], area: PixelRect) -> Result<Bitmap, CaptureError> {
    let area = area.intersect(sources.image.bounds());
    if items.is_empty() {
        return sources.image.crop(area)?.ok_or(CaptureError::WrongSize);
    }
    let (w, h) = (area.width.max(1), area.height.max(1));
    let mut scene = Scene::new();
    let place = Place { origin: (area.x.into(), area.y.into()), scale: 1.0 };
    let all = rect(0.0, 0.0, w as f32, h as f32);
    scene.picture(all, &sources.picture, rect(area.x as f32, area.y as f32, all.w, all.h), false, 1.0);
    draw(&mut scene, sources, place, items, None);
    let mut target = Layered::new((w, h), text_engine())?;
    target.draw(&scene, 96.0, Color::BLACK)?;
    let pixels = target.pixels().as_chunks::<4>().0.iter().map(|p| u32::from_le_bytes(*p) | 0xFF00_0000).collect();
    Bitmap::new(w as usize, h as usize, pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(w: usize, h: usize) -> Bitmap {
        let pixels = (0..w * h).map(|i| (i as u32).wrapping_mul(0x9E37_79B1) >> 4 | 0xFF00_0000).collect();
        Bitmap::new(w, h, pixels).unwrap()
    }

    fn p(x: f64, y: f64) -> Point {
        Point::new(x, y)
    }

    #[test]
    fn untouched_pixels_stay_exactly_the_same() {
        let sources = Sources::new(noise(120, 90)).unwrap();
        let area = PixelRect::new(10, 20, 100, 60);
        let plain = render(&sources, &[], area).unwrap();
        let line = Annotation::Stroke { points: vec![p(15.0, 25.0)], width: 4.0, color: Color::WHITE };
        let drawn = render(&sources, &[line], area).unwrap();
        assert_eq!(drawn.color_at(5, 5), Some((255, 255, 255)));
        let different = plain.pixels().iter().zip(drawn.pixels()).filter(|(a, b)| a != b).count();
        assert!((9..=25).contains(&different), "{different}");
    }

    #[test]
    fn mosaic_never_uncovers_and_the_eraser_does() {
        let image = noise(100, 100);
        let sources = Sources::new(image.clone()).unwrap();
        let cover = Annotation::Cover { mask: Mask::rectangle(PixelRect::new(20, 20, 20, 20)), color: Color::BLACK };
        let whole = Mask::rectangle(PixelRect::new(0, 0, 100, 100));
        let all = image.bounds();
        for soft in [false, true] {
            let mosaic = Annotation::Mosaic { mask: whole, block: 10, soft };
            let result = render(&sources, &[cover.clone(), mosaic.clone()], all).unwrap();
            for y in 20..40 {
                assert!(result.row(y)[20..40].iter().all(|c| *c == 0xFF00_0000), "row {y}");
            }
            assert_ne!(result.color_at(41, 41), image.color_at(41, 41));
            assert_ne!(result.color_at(19, 19), Some((0, 0, 0)));
            // Drawn later, the cover hides the mosaic anyway.
            let other = render(&sources, &[mosaic, cover.clone()], all).unwrap();
            assert_eq!(other.color_at(30, 30), Some((0, 0, 0)));
        }
        let erase = Annotation::Erase { points: vec![p(30.0, 30.0), p(35.0, 30.0)], width: 8.0 };
        let result = render(&sources, &[cover, erase], all).unwrap();
        assert_eq!(result.color_at(32, 30), image.color_at(32, 30));
        assert_eq!(result.color_at(22, 22), Some((0, 0, 0)));
    }

    #[test]
    fn mosaic_matches_the_engine() {
        let image = noise(64, 48);
        let sources = Sources::new(image.clone()).unwrap();
        let mask = Mask::rectangle(PixelRect::new(5, 7, 40, 30));
        let drawn = render(&sources, &[Annotation::Mosaic { mask, block: 6, soft: false }], image.bounds()).unwrap();
        let mut expected = image.clone();
        let effect = minimalad_capture::effects::Effect::Mosaic { block: 6 };
        minimalad_capture::effects::apply(&mut expected, &image, mask, effect, &[]).unwrap();
        assert_eq!(drawn.pixels(), expected.pixels());
    }

    #[test]
    fn text_and_shapes_leave_marks() {
        let white = Bitmap::new(200, 100, vec![u32::MAX; 20_000]).unwrap();
        let sources = Sources::new(white).unwrap();
        let count = |a: Annotation| {
            let r = render(&sources, &[a], PixelRect::new(0, 0, 200, 100)).unwrap();
            r.pixels().iter().filter(|c| **c != u32::MAX).count()
        };
        let red = (200, 0, 0);
        let one = count(Annotation::Text { at: p(5.0, 5.0), text: "Aé漢".into(), size: 24.0, color: red });
        let two = count(Annotation::Text { at: p(5.0, 5.0), text: "Aé漢\nAé漢".into(), size: 24.0, color: red });
        assert!(one > 100 && two > one * 19 / 10, "{one} {two}");
        for ellipse in [false, true] {
            let shape = Annotation::Shape { from: p(80.0, 80.0), to: p(20.0, 20.0), ellipse, width: 4.0, color: red };
            let marked = count(shape);
            assert!((600..1100).contains(&marked), "{marked}");
        }
    }
}
