//! `lib/slicesutil`.
use crate::pool::Pool;

/// Grows the capacity of `a`, so `items_to_add` items can be appended without reallocations.
pub fn extend_capacity<T>(a: &mut Vec<T>, items_to_add: usize) {
    a.reserve(items_to_add);
}

/// Sets `a.len()` to `new_len`. New items get the default value.
pub fn set_length<T: Default>(a: &mut Vec<T>, new_len: usize) {
    a.resize_with(new_len, T::default);
}

/// A simple buffer for `T`.
pub struct Buffer<T> {
    pub b: Vec<T>,
}

impl<T> Default for Buffer<T> {
    fn default() -> Self {
        Self { b: Vec::new() }
    }
}

impl<T> Buffer<T> {
    pub fn reset(&mut self) {
        self.b.clear();
    }
}

/// A pool of [`Buffer`]s.
pub struct BufferPool<T> {
    p: Pool<Buffer<T>>,
}

impl<T> BufferPool<T> {
    pub const fn new() -> Self {
        Self { p: Pool::new(64) }
    }

    pub fn get(&self) -> Buffer<T> {
        self.p.get_or(Buffer::default)
    }

    pub fn put(&self, mut b: Buffer<T>) {
        b.reset();
        self.p.put(b);
    }
}

impl<T> Default for BufferPool<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// Empties `v` and returns its allocation as a vector of another lifetime.
pub fn recycle_vec<T, U>(mut v: Vec<T>) -> Vec<U> {
    /// Arrays bigger than this many items are not kept.
    const MAX_RETAINED_ITEMS: usize = 256 * 1024;
    if v.capacity() > MAX_RETAINED_ITEMS {
        return Vec::new();
    }
    v.clear();
    // The in-place collect of an empty vector keeps its allocation.
    v.into_iter().filter_map(|_| None).collect()
}
