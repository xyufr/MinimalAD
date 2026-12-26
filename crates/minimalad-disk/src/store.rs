//! Storage for millions of small records without an allocation for each.

use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::OsStringExt;

/// A list that grows in blocks. Unlike a vector that doubles, it never copies its content while other threads wait,
/// and has little unused space.
pub(crate) struct Blocks<T> {
    blocks: Vec<Vec<T>>,
    len: usize,
}

const SHIFT: usize = 13;
const BLOCK: usize = 1 << SHIFT;

impl<T> Blocks<T> {
    pub fn new() -> Self {
        Self { blocks: Vec::new(), len: 0 }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn push(&mut self, item: T) {
        if self.len == self.blocks.len() << SHIFT {
            // The first block grows by itself, so that small results stay small.
            let room = if self.blocks.is_empty() { 0 } else { BLOCK };
            self.blocks.push(Vec::with_capacity(room));
        }
        self.blocks[self.len >> SHIFT].push(item);
        self.len += 1;
    }

    pub fn bytes(&self) -> usize {
        self.blocks.iter().map(|b| b.capacity() * size_of::<T>()).sum()
    }
}

impl<T> std::ops::Index<usize> for Blocks<T> {
    type Output = T;

    #[inline]
    fn index(&self, index: usize) -> &T {
        &self.blocks[index >> SHIFT][index & (BLOCK - 1)]
    }
}

impl<T> std::ops::IndexMut<usize> for Blocks<T> {
    #[inline]
    fn index_mut(&mut self, index: usize) -> &mut T {
        &mut self.blocks[index >> SHIFT][index & (BLOCK - 1)]
    }
}

const POOL_SHIFT: usize = 18;
const POOL_BLOCK: usize = 1 << POOL_SHIFT;

/// A name in the encoding of `OsStr`: ASCII takes one byte per character. All names come back exactly as they were,
/// even those that are not valid Unicode, because files are deleted by name.
///
/// Only made from complete `OsStr` values or ASCII, which is what makes [`EncodedName::as_os_str`] sound.
#[derive(Clone, Copy)]
pub(crate) struct EncodedName<'a>(&'a [u8]);

impl<'a> EncodedName<'a> {
    pub fn new(name: &'a OsStr) -> Self {
        Self(name.as_encoded_bytes())
    }

    pub fn as_os_str(self) -> &'a OsStr {
        // SAFETY: the bytes are a whole `OsStr` encoded by this program, or ASCII, which is valid in any encoding of it.
        unsafe { OsStr::from_encoded_bytes_unchecked(self.0) }
    }
}

/// Names one after the other, each behind its length.
pub(crate) struct NamePool {
    blocks: Vec<Vec<u8>>,
}

impl NamePool {
    pub fn new() -> Self {
        Self { blocks: Vec::new() }
    }

    /// `None` when the pool is full, after 4 GB of names.
    pub fn add(&mut self, name: EncodedName) -> Option<u32> {
        // File names have at most 255 UTF-16 units, but the root of a network drive can be a longer path.
        let bytes = name.0;
        let length = u16::try_from(bytes.len()).ok().filter(|l| *l < 0x8000)?;
        let size = bytes.len() + 2;
        if self.blocks.last().is_none_or(|b| b.len() + size > POOL_BLOCK) {
            let room = if self.blocks.is_empty() { 0 } else { POOL_BLOCK };
            self.blocks.push(Vec::with_capacity(room));
        }
        let index = self.blocks.len() - 1;
        let block = self.blocks.last_mut()?;
        let start = u32::try_from((index << POOL_SHIFT) + block.len()).ok()?;
        if length < 0x80 {
            block.push(length as u8);
        } else {
            block.extend([(length >> 8) as u8 | 0x80, length as u8]);
        }
        block.extend_from_slice(bytes);
        Some(start)
    }

    pub fn get(&self, start: u32) -> EncodedName<'_> {
        let block = &self.blocks[start as usize >> POOL_SHIFT];
        let at = start as usize & (POOL_BLOCK - 1);
        let first = usize::from(block[at]);
        let (from, length) =
            if first < 0x80 { (at + 1, first) } else { (at + 2, (first & 0x7F) << 8 | usize::from(block[at + 1])) };
        EncodedName(&block[from..from + length])
    }

    /// Whether all names of another pool can be added. In the same order, they need at most one block more.
    pub fn has_room_for(&self, other: &NamePool) -> bool {
        self.blocks.len() + other.blocks.len() < 1 << (32 - POOL_SHIFT)
    }

    pub fn bytes(&self) -> usize {
        self.blocks.iter().map(Vec::capacity).sum()
    }
}

/// The names of one folder on their way into the pool.
#[derive(Default)]
pub(crate) struct NameBuffer(Vec<u8>);

impl NameBuffer {
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// Adds UTF-16 as it is in a directory entry.
    pub fn push(&mut self, name: &[u8]) -> std::ops::Range<u32> {
        let start = self.0.len();
        let mut beyond_ascii = 0;
        self.0.extend(name.as_chunks::<2>().0.iter().map(|c| {
            beyond_ascii |= c[1] | c[0] & 0x80;
            c[0]
        }));
        if beyond_ascii != 0 {
            self.0.truncate(start);
            let units: Vec<u16> = name.as_chunks().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
            self.0.extend_from_slice(OsString::from_wide(&units).as_encoded_bytes());
        }
        start as u32..self.0.len() as u32
    }

    pub fn get(&self, range: std::ops::Range<u32>) -> EncodedName<'_> {
        EncodedName(&self.0[range.start as usize..range.end as usize])
    }
}
