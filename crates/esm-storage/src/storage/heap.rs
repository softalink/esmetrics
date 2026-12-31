//! A binary heap with replaceable top, which is what merging of sorted streams needs.

/// A min-heap of `(key, value)` pairs stored side by side, so comparisons stay in the CPU cache.
///
/// Items with equal keys are ordered in the same way as by Go's `container/heap`,
/// so merges produce the same results.
pub(super) struct MinHeap<K, V> {
    items: Vec<(K, V)>,
}

impl<K, V> Default for MinHeap<K, V> {
    fn default() -> Self {
        Self { items: Vec::new() }
    }
}

impl<K: Ord, V> MinHeap<K, V> {
    pub(super) fn new(items: impl IntoIterator<Item = (K, V)>) -> Self {
        let mut h = Self { items: items.into_iter().collect() };
        for i in (0..h.items.len() / 2).rev() {
            h.down(i);
        }
        h
    }

    /// Returns the item with the smallest key.
    #[inline]
    pub(super) fn peek(&self) -> Option<(&K, &V)> {
        self.items.first().map(|(k, v)| (k, v))
    }

    /// Replaces the item with the smallest key.
    #[inline]
    pub(super) fn replace_top(&mut self, key: K, value: V) {
        self.items[0] = (key, value);
        self.down(0);
    }

    /// Removes the item with the smallest key.
    pub(super) fn pop(&mut self) {
        if !self.items.is_empty() {
            self.items.swap_remove(0);
            self.down(0);
        }
    }

    #[inline]
    fn down(&mut self, mut i: usize) {
        let items = &mut self.items[..];
        loop {
            let mut child = 2 * i + 1;
            if child >= items.len() {
                return;
            }
            if child + 1 < items.len() && items[child + 1].0 < items[child].0 {
                child += 1;
            }
            if items[child].0 >= items[i].0 {
                return;
            }
            items.swap(i, child);
            i = child;
        }
    }
}
