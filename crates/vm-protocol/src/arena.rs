//! Space for unescaped names while rows borrow the parsed buffer.

/// Unescaping only shrinks, so a buffer as long as the input holds all of its unescaped parts.
pub(crate) struct Arena<'a> {
    free: &'a mut [u8],
}

impl<'a> Arena<'a> {
    /// An arena of `len` bytes backed by `scratch`.
    pub(crate) fn new(scratch: &'a mut Vec<u8>, len: usize) -> Self {
        scratch.clear();
        scratch.resize(len, 0);
        Self { free: scratch.as_mut_slice() }
    }

    /// Calls `fill` with the free space and returns the bytes it reports as written.
    pub(crate) fn alloc(&mut self, fill: impl FnOnce(&mut [u8]) -> usize) -> &'a [u8] {
        let free = std::mem::take(&mut self.free);
        let len = fill(free);
        let (head, tail) = free.split_at_mut(len);
        self.free = tail;
        head
    }
}

/// Empties `v` and returns its allocation as a vector of another lifetime.
pub(crate) fn recycle_vec<T, U>(mut v: Vec<T>) -> Vec<U> {
    /// Arrays bigger than this many items are not kept.
    const MAX_RETAINED_ITEMS: usize = 256 * 1024;
    if v.capacity() > MAX_RETAINED_ITEMS {
        return Vec::new();
    }
    v.clear();
    // The in-place collect of an empty vector keeps its allocation.
    v.into_iter().filter_map(|_| None).collect()
}
