use std::sync::atomic::{AtomicU64, Ordering};

use xxhash_rust::xxh64::xxh64;

const HASHES_COUNT: u64 = 4;
const BITS_PER_ITEM: usize = 16;

/// `words` zero words whose pages aren't touched: `vec!` asks for zeroed memory, which is
/// mapped lazily, while converting the items one by one would write to every page.
fn zeroed(words: usize) -> Vec<AtomicU64> {
    let mut v = std::mem::ManuallyDrop::new(vec![0u64; words]);
    // SAFETY: the parts are those of a `Vec` which isn't dropped, and `AtomicU64` has the
    // size, the alignment (both 8 on the 64-bit targets built for) and the bit validity of `u64`.
    unsafe { Vec::from_raw_parts(v.as_mut_ptr().cast(), v.len(), v.capacity()) }
}

const _: () = assert!(align_of::<AtomicU64>() == align_of::<u64>());

pub(super) struct Filter {
    pub(super) max_items: usize,
    bits: Vec<AtomicU64>,
}

impl Filter {
    pub(super) fn new(max_items: usize) -> Self {
        // A limit beyond `i32::MAX` is no limit; its bits must not overflow or exhaust memory.
        let words = (max_items.min(i32::MAX as usize) * BITS_PER_ITEM).div_ceil(64);
        Self { max_items, bits: zeroed(words) }
    }

    /// The word index and the bit mask of every hash of `h`.
    fn positions(&self, h: u64) -> impl Iterator<Item = (usize, u64)> {
        let max_bits = self.bits.len() as u64 * 64;
        (0..HASHES_COUNT).map(move |i| {
            let idx = xxh64(&h.wrapping_add(i).to_le_bytes(), 0) % max_bits;
            ((idx / 64) as usize, 1 << (idx % 64))
        })
    }

    pub(super) fn has(&self, h: u64) -> bool {
        self.positions(h).all(|(i, mask)| self.bits[i].load(Ordering::Relaxed) & mask != 0)
    }

    /// Adds `h` and returns true if it was missing.
    ///
    /// Concurrent additions of the same `h` may all return true.
    pub(super) fn add(&self, h: u64) -> bool {
        let mut is_new = false;
        for (i, mask) in self.positions(h) {
            if self.bits[i].load(Ordering::Relaxed) & mask == 0 {
                is_new |= self.bits[i].fetch_or(mask, Ordering::Relaxed) & mask == 0;
            }
        }
        is_new
    }

    /// Resets the filter. No other threads may use it during the call.
    #[cfg(test)]
    fn reset(&mut self) {
        for w in &mut self.bits {
            *w.get_mut() = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::time::{Duration, Instant};

    use super::Filter;
    use crate::go_rand::GoRand;

    fn check_filter(max_items: usize) {
        let mut r = GoRand::new(0);
        let mut f = Filter::new(max_items);
        let mut items = HashSet::with_capacity(max_items);

        // Populate f with max_items
        let mut collisions = 0;
        for i in 0..max_items {
            let h = r.uint64();
            items.insert(h);
            if !f.add(h) {
                collisions += 1;
            }
            assert!(!f.add(h), "unexpected double addition of item {h} on iteration {i} for maxItems {max_items}");
        }
        let p = f64::from(collisions) / max_items as f64;
        assert!(p <= 0.0006, "too big collision share for maxItems={max_items}: {p:.5}, collisions: {collisions}");

        // Verify that the added items exist in f.
        for &h in &items {
            assert!(f.has(h), "cannot find item {h} for maxItems {max_items}");
        }

        // Verify false hits rate.
        let mut i = 0;
        let mut false_hits = 0;
        while i < max_items {
            let h = r.uint64();
            if items.contains(&h) {
                continue;
            }
            i += 1;
            if f.has(h) {
                false_hits += 1;
            }
        }
        let p = f64::from(false_hits) / max_items as f64;
        assert!(p <= 0.003, "too big false hits share for maxItems={max_items}: {p:.5}, falseHits: {false_hits}");

        // Check filter reset
        f.reset();
        for _ in 0..max_items {
            let h = r.uint64();
            assert!(!f.has(h), "unexpected item found in empty filter: {h}");
        }
    }

    #[test]
    fn filter() {
        for max_items in [1, 10, 100, 1000, 10_000, 100_000] {
            check_filter(max_items);
        }
    }

    /// A `__series_limit__` label may ask for any number of series.
    #[test]
    fn a_huge_limit_is_usable() {
        assert!(Filter::new(1 << 60).add(1));
    }

    #[test]
    fn filter_concurrent() {
        let max_items = 10000;
        let f = Filter::new(max_items);
        let start = Instant::now();
        std::thread::scope(|s| {
            for seed in 0..3 {
                let f = &f;
                s.spawn(move || {
                    let mut r = GoRand::new(seed);
                    for _ in 0..max_items {
                        let h = r.uint64();
                        f.add(h);
                        assert!(f.has(h), "the item {h} must exist");
                    }
                });
            }
        });
        assert!(start.elapsed() < Duration::from_secs(5), "timeout!");
    }
}
