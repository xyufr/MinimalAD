//! Just enough gzip and tar to read small ClamAV `.cvd` containers.

const MAX_BITS: usize = 15;

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    buffer: u32,
    count: u32,
}

impl Bits<'_> {
    fn take(&mut self, n: u32) -> Option<u32> {
        while self.count < n {
            self.buffer |= u32::from(*self.data.get(self.at)?) << self.count;
            self.at += 1;
            self.count += 8;
        }
        let value = self.buffer & ((1u32 << n) - 1);
        self.buffer >>= n;
        self.count -= n;
        Some(value)
    }
}

/// Canonical Huffman code: how many codes there are per length, and the symbols in code order.
struct Huffman {
    counts: [u16; MAX_BITS + 1],
    symbols: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Self {
        let mut counts = [0u16; MAX_BITS + 1];
        for length in lengths {
            counts[usize::from(*length)] += 1;
        }
        counts[0] = 0;
        let mut offsets = [0usize; MAX_BITS + 2];
        for i in 1..=MAX_BITS {
            offsets[i + 1] = offsets[i] + usize::from(counts[i]);
        }
        let mut symbols = vec![0; lengths.len()];
        for (symbol, length) in lengths.iter().enumerate().filter(|(_, l)| **l != 0) {
            let slot = &mut offsets[usize::from(*length)];
            symbols[*slot] = symbol as u16;
            *slot += 1;
        }
        Self { counts, symbols }
    }

    fn decode(&self, bits: &mut Bits) -> Option<u16> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for count in &self.counts[1..] {
            code |= bits.take(1)? as i32;
            let count = i32::from(*count);
            if code - count < first {
                return self.symbols.get((index + code - first) as usize).copied();
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        None
    }
}

const LENGTH_BASE: [u16; 29] =
    [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LENGTH_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DISTANCE_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145,
    8193, 12289, 16385, 24577,
];

/// Raw DEFLATE. `None` for damaged data, or when the result would be larger than `limit`.
pub fn inflate(data: &[u8], limit: usize) -> Option<Vec<u8>> {
    let mut bits = Bits { data, at: 0, buffer: 0, count: 0 };
    let mut out = Vec::new();
    loop {
        let last = bits.take(1)? == 1;
        match bits.take(2)? {
            0 => {
                bits.buffer = 0;
                bits.count = 0;
                let header = data.get(bits.at..bits.at + 4)?;
                let length = usize::from(u16::from_le_bytes([header[0], header[1]]));
                if length != usize::from(!u16::from_le_bytes([header[2], header[3]])) || out.len() + length > limit {
                    return None;
                }
                bits.at += 4;
                out.extend_from_slice(data.get(bits.at..bits.at + length)?);
                bits.at += length;
            }
            1 => {
                let mut lengths = [8u8; 288];
                lengths[144..256].fill(9);
                lengths[256..280].fill(7);
                block(&mut bits, &Huffman::new(&lengths), &Huffman::new(&[5; 30]), &mut out, limit)?;
            }
            2 => {
                let (literals, distances) = dynamic_codes(&mut bits)?;
                block(&mut bits, &literals, &distances, &mut out, limit)?;
            }
            _ => return None,
        }
        if last {
            return Some(out);
        }
    }
}

fn dynamic_codes(bits: &mut Bits) -> Option<(Huffman, Huffman)> {
    const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
    let literals = bits.take(5)? as usize + 257;
    let distances = bits.take(5)? as usize + 1;
    let mut lengths = [0u8; 19];
    for slot in &ORDER[..bits.take(4)? as usize + 4] {
        lengths[*slot] = bits.take(3)? as u8;
    }
    let code = Huffman::new(&lengths);
    let mut lengths = Vec::with_capacity(literals + distances);
    while lengths.len() < literals + distances {
        let (value, repeat) = match code.decode(bits)? {
            symbol @ 0..=15 => (symbol as u8, 1),
            16 => (*lengths.last()?, 3 + bits.take(2)?),
            17 => (0, 3 + bits.take(3)?),
            _ => (0, 11 + bits.take(7)?),
        };
        lengths.extend(std::iter::repeat_n(value, repeat as usize));
    }
    if lengths.len() != literals + distances {
        return None;
    }
    Some((Huffman::new(&lengths[..literals]), Huffman::new(&lengths[literals..])))
}

fn block(bits: &mut Bits, literals: &Huffman, distances: &Huffman, out: &mut Vec<u8>, limit: usize) -> Option<()> {
    loop {
        match literals.decode(bits)? {
            symbol @ 0..=255 => out.push(symbol as u8),
            256 => return Some(()),
            symbol => {
                let index = usize::from(symbol) - 257;
                let length = usize::from(*LENGTH_BASE.get(index)?) + bits.take(LENGTH_EXTRA[index].into())? as usize;
                let index = usize::from(distances.decode(bits)?);
                let extra = (index as u32 / 2).saturating_sub(1);
                let distance = usize::from(*DISTANCE_BASE.get(index)?) + bits.take(extra)? as usize;
                let start = out.len().checked_sub(distance)?;
                for i in start..start + length {
                    out.push(out[i]);
                }
            }
        }
        if out.len() > limit {
            return None;
        }
    }
}

pub fn is_gzip(data: &[u8]) -> bool {
    data.starts_with(&[0x1f, 0x8b, 8])
}

pub fn gunzip(data: &[u8], limit: usize) -> Option<Vec<u8>> {
    if !is_gzip(data) {
        return None;
    }
    let flags = *data.get(3)?;
    let mut at = 10;
    if flags & 4 != 0 {
        at += 2 + usize::from(u16::from_le_bytes([*data.get(at)?, *data.get(at + 1)?]));
    }
    for flag in [8, 16] {
        // File name and comment, both null-terminated.
        if flags & flag != 0 {
            at += data.get(at..)?.iter().position(|b| *b == 0)? + 1;
        }
    }
    if flags & 2 != 0 {
        at += 2;
    }
    inflate(data.get(at..)?, limit)
}

/// Calls `found` with the name and content of every regular file in a tar archive.
pub fn untar(mut data: &[u8], mut found: impl FnMut(&str, &[u8])) {
    while let Some((header, rest)) = data.split_at_checked(512) {
        if header.iter().all(|b| *b == 0) {
            return;
        }
        let text = |range: std::ops::Range<usize>| {
            let field = &header[range];
            let end = field.iter().position(|b| *b == 0).unwrap_or(field.len());
            String::from_utf8_lossy(&field[..end]).into_owned()
        };
        let Ok(size) = usize::from_str_radix(text(124..136).trim(), 8) else { return };
        let Some(content) = rest.get(..size) else { return };
        if matches!(header[156], b'0' | 0) {
            found(&text(0..100), content);
        }
        data = rest.get(size.next_multiple_of(512)..).unwrap_or_default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inflates_stored_fixed_and_dynamic_blocks() {
        assert_eq!(inflate(&[1, 3, 0, 0xfc, 0xff, b'a', b'b', b'c'], 10).unwrap(), b"abc");
        // zlib, "aaaaaaaaaa" with the fixed code: one literal and one overlapping copy.
        assert_eq!(inflate(&[0x4b, 0x4c, 0x84, 0x01, 0x00], 10).unwrap(), b"aaaaaaaaaa");
        assert!(inflate(&[0x4b, 0x4c, 0x84, 0x01, 0x00], 9).is_none());
        assert!(inflate(&[7], 9).is_none());

        // zlib, a dynamic block with the squares of 0 to 59.
        let packed = concat!(
            "158ec101c0300802576104516b74ffc50a2f1205bc00d13870901f6ad087692cc10830a5dddaca71b2c8939f74",
            "0f952dbfd2f2754bb7f1e5e17b83916fa44fffa7f96a7ff2ddb85741861a4855d19d4c95b37ca57deef3dd31c0",
            "98e48988db661061862968e28c435634b283225322c7afe7d97a7bf29513a57e438bbcd457bdfc01",
        );
        let packed: Vec<u8> =
            (0..packed.len() / 2).map(|i| u8::from_str_radix(&packed[i * 2..][..2], 16).unwrap()).collect();
        let squares = (0..60).map(|i| (i * i).to_string()).collect::<Vec<_>>().join(" ");
        assert_eq!(packed[0] & 6, 4);
        assert_eq!(inflate(&packed, 1000).unwrap(), squares.as_bytes());
        // Damaged data must end in an error or in other text, never in a panic.
        for i in 0..packed.len() {
            let mut damaged = packed.clone();
            damaged[i] ^= 0x55;
            let _ = inflate(&damaged, 1000);
            let _ = inflate(&packed[..i], 1000);
        }
    }
}
