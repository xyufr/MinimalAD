//! Reads SVG path data (`M L H V C Q A Z`, absolute and relative) into simple segments.

use crate::geometry::{Point, pt};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Segment {
    Move(Point),
    Line(Point),
    Cubic(Point, Point, Point),
    Quadratic(Point, Point),
    Arc { to: Point, radius: (f32, f32), rotation: f32, large: bool, clockwise: bool },
    Close,
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn skip(&mut self) {
        while let [b' ' | b',' | b'\n' | b'\r' | b'\t', rest @ ..] = self.0 {
            self.0 = rest;
        }
    }

    fn number(&mut self) -> Option<f32> {
        self.skip();
        let mut end = 0;
        let (mut dot, mut exponent) = (false, false);
        while let Some(&b) = self.0.get(end) {
            match b {
                b'0'..=b'9' => {}
                b'-' | b'+' if end == 0 || matches!(self.0[end - 1], b'e' | b'E') => {}
                b'.' if !dot && !exponent => dot = true,
                b'e' | b'E' if !exponent && end > 0 => exponent = true,
                _ => break,
            }
            end += 1;
        }
        let value = std::str::from_utf8(&self.0[..end]).ok()?.parse().ok()?;
        self.0 = &self.0[end..];
        Some(value)
    }

    /// Arc flags may be written without a separator.
    fn flag(&mut self) -> Option<bool> {
        self.skip();
        let (first, rest) = self.0.split_first()?;
        self.0 = rest;
        matches!(first, b'0' | b'1').then_some(*first == b'1')
    }

    fn has_number(&mut self) -> bool {
        self.skip();
        matches!(self.0.first(), Some(b'0'..=b'9' | b'-' | b'+' | b'.'))
    }
}

/// Stops at the first mistake and returns what was read up to there.
pub fn parse(data: &str) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut r = Reader(data.as_bytes());
    let (mut at, mut start) = (pt(0.0, 0.0), pt(0.0, 0.0));
    loop {
        r.skip();
        let Some((&command, rest)) = r.0.split_first() else {
            return out;
        };
        r.0 = rest;
        let relative = command.is_ascii_lowercase();
        let mut kind = command.to_ascii_uppercase();
        if kind == b'Z' {
            out.push(Segment::Close);
            at = start;
            continue;
        }
        loop {
            let base = if relative { at } else { pt(0.0, 0.0) };
            let point = |r: &mut Reader| Some(pt(base.x + r.number()?, base.y + r.number()?));
            let segment = match kind {
                b'M' => point(&mut r).map(Segment::Move),
                b'L' => point(&mut r).map(Segment::Line),
                b'H' => r.number().map(|x| Segment::Line(pt(base.x + x, at.y))),
                b'V' => r.number().map(|y| Segment::Line(pt(at.x, base.y + y))),
                b'C' => (|| Some(Segment::Cubic(point(&mut r)?, point(&mut r)?, point(&mut r)?)))(),
                b'Q' => (|| Some(Segment::Quadratic(point(&mut r)?, point(&mut r)?)))(),
                b'A' => (|| {
                    let radius = (r.number()?, r.number()?);
                    let (rotation, large, clockwise) = (r.number()?, r.flag()?, r.flag()?);
                    Some(Segment::Arc { to: point(&mut r)?, radius, rotation, large, clockwise })
                })(),
                _ => None,
            };
            let Some(segment) = segment else {
                debug_assert!(false, "bad path data: {data}");
                return out;
            };
            at = match segment {
                Segment::Move(p) => {
                    start = p;
                    p
                }
                Segment::Line(p) | Segment::Cubic(_, _, p) | Segment::Quadratic(_, p) => p,
                Segment::Arc { to, .. } => to,
                Segment::Close => start,
            };
            out.push(segment);
            if !r.has_number() {
                break;
            }
            // More pairs after a move are lines.
            if kind == b'M' {
                kind = b'L';
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_relative_and_repeated_commands() {
        assert_eq!(
            parse("M1,2 3-4h5v-1.5z l1 1"),
            [
                Segment::Move(pt(1.0, 2.0)),
                Segment::Line(pt(3.0, -4.0)),
                Segment::Line(pt(8.0, -4.0)),
                Segment::Line(pt(8.0, -5.5)),
                Segment::Close,
                Segment::Line(pt(2.0, 3.0)),
            ]
        );
        assert_eq!(
            parse("M0 0a5 5 0 011 1"),
            [
                Segment::Move(pt(0.0, 0.0)),
                Segment::Arc { to: pt(1.0, 1.0), radius: (5.0, 5.0), rotation: 0.0, large: false, clockwise: true },
            ]
        );
    }
}
