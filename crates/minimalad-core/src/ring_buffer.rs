/// Fixed-capacity zero-allocation-after-init circular buffer for time-series telemetry.
#[derive(Debug, Clone)]
pub struct RingBuffer<T: Copy> {
    items: Box<[T]>,
    head: usize,
    count: usize,
}

impl<T: Copy + Default> RingBuffer<T> {
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            items: vec![T::default(); cap].into_boxed_slice(),
            head: 0,
            count: 0,
        }
    }
}

impl<T: Copy> RingBuffer<T> {
    pub fn capacity(&self) -> usize {
        self.items.len()
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn clear(&mut self) {
        self.head = 0;
        self.count = 0;
    }

    #[inline]
    pub fn push(&mut self, value: T) {
        self.items[self.head] = value;
        self.head += 1;
        if self.head == self.items.len() {
            self.head = 0;
        }
        if self.count < self.items.len() {
            self.count += 1;
        }
    }

    /// Returns the newest item, if any.
    pub fn latest(&self) -> Option<T> {
        if self.count == 0 {
            return None;
        }
        let idx = if self.head == 0 {
            self.items.len() - 1
        } else {
            self.head - 1
        };
        Some(self.items[idx])
    }

    /// Copies all stored elements in chronological order (oldest -> newest) into `out`.
    pub fn copy_all_to(&self, out: &mut Vec<T>) {
        out.clear();
        if self.count == 0 {
            return;
        }
        out.reserve(self.count);
        let cap = self.items.len();
        let start = if self.count == cap { self.head } else { 0 };
        let first_part = (cap - start).min(self.count);
        out.extend_from_slice(&self.items[start..start + first_part]);
        if first_part < self.count {
            out.extend_from_slice(&self.items[..self.count - first_part]);
        }
    }

    /// Copies up to `dst.len()` most-recent elements chronologically into `dst`.
    /// Returns the number of elements written.
    pub fn copy_recent_to(&self, dst: &mut [T]) -> usize {
        let n = self.count.min(dst.len());
        if n == 0 {
            return 0;
        }
        let cap = self.items.len();
        let start = (self.head + cap - n) % cap;
        let first_part = (cap - start).min(n);
        dst[..first_part].copy_from_slice(&self.items[start..start + first_part]);
        if first_part < n {
            dst[first_part..n].copy_from_slice(&self.items[..n - first_part]);
        }
        n
    }

    /// Iterates in chronological order (oldest -> newest) without allocation.
    pub fn iter(&self) -> impl Iterator<Item = T> + '_ {
        let cap = self.items.len();
        let start = if self.count == cap { self.head } else { 0 };
        (0..self.count).map(move |i| self.items[(start + i) % cap])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_overwrites_oldest_and_copies_chronologically() {
        let mut rb = RingBuffer::<u32>::new(4);
        for v in 1..=6 {
            rb.push(v);
        }
        assert_eq!(rb.len(), 4);
        let mut all = Vec::new();
        rb.copy_all_to(&mut all);
        assert_eq!(all, vec![3, 4, 5, 6]);

        let mut recent = [0u32; 2];
        assert_eq!(rb.copy_recent_to(&mut recent), 2);
        assert_eq!(recent, [5, 6]);
    }
}
