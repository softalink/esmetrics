//! A tiny cache for results of processing timestamps.

/// The maximum number of cached items.
///
/// Series are written in the order of their ids, so series collected at different times alternate. Series added together
/// have identical timestamps, but there may be dozens of such groups in a part: rows of concurrent requests are spread
/// over multiple buffers, and every full buffer splits a group.
const MAX_ITEMS: usize = 64;

/// Limits the memory: the maximum number of timestamps in all the items.
const MAX_TIMESTAMPS: usize = 16 * 1024;

/// Recently used items.
#[derive(Default)]
pub(super) struct Recent<T> {
    /// Hashes of timestamps for valid items. The memory of other items is kept for reuse.
    hashes: Vec<u64>,
    items: Vec<T>,
    /// The position of the last added item.
    last: usize,
}

fn hash(timestamps: &[i64]) -> u64 {
    timestamps.iter().fold(timestamps.len() as u64, |h, &timestamp| {
        (h ^ timestamp as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(29)
    })
}

impl<T: Default> Recent<T> {
    pub(super) fn clear(&mut self) {
        self.hashes.clear();
    }

    /// Returns the item for `timestamps`. It must be matched by `is_match`, or it is created by `fill`,
    /// which must overwrite the previous contents of the item.
    pub(super) fn get_or_fill(
        &mut self,
        timestamps: &[i64],
        is_match: impl Fn(&T) -> bool,
        fill: impl FnOnce(&mut T),
    ) -> &T {
        let h = hash(timestamps);
        // The hash is only a hint, so items are always compared.
        if let Some(i) = self.hashes.iter().position(|&x| x == h)
            && is_match(&self.items[i])
        {
            return &self.items[i];
        }
        let max_items = (MAX_TIMESTAMPS / timestamps.len().max(1)).clamp(1, MAX_ITEMS);
        self.hashes.truncate(max_items);
        // Replace items in turn when there is no free space.
        let i = if self.hashes.len() < max_items { self.hashes.len() } else { (self.last + 1) % max_items };
        if i == self.items.len() {
            self.items.push(T::default());
        }
        if i == self.hashes.len() {
            self.hashes.push(h);
        }
        self.hashes[i] = h;
        self.last = i;
        fill(&mut self.items[i]);
        &self.items[i]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_items_are_reused() {
        let mut fills = 0;
        let mut recent = Recent::<Vec<i64>>::default();
        let mut get = |recent: &mut Recent<Vec<i64>>, timestamps: &[i64]| {
            let item = recent.get_or_fill(
                timestamps,
                |item| item == timestamps,
                |item| {
                    fills += 1;
                    item.clear();
                    item.extend_from_slice(timestamps);
                },
            );
            assert_eq!(item, timestamps);
            fills
        };
        for _ in 0..3 {
            for i in 0..MAX_ITEMS as i64 {
                get(&mut recent, &[i, i + 1]);
            }
        }
        assert_eq!(get(&mut recent, &[0, 1]), MAX_ITEMS);
        // Only the oldest item is replaced.
        assert_eq!(get(&mut recent, &[100]), MAX_ITEMS + 1);
        for i in 1..MAX_ITEMS as i64 {
            assert_eq!(get(&mut recent, &[i, i + 1]), MAX_ITEMS + 1);
        }
        // Big items displace all the others.
        let big = vec![1; MAX_TIMESTAMPS];
        assert_eq!(get(&mut recent, &big), MAX_ITEMS + 2);
        assert_eq!(get(&mut recent, &big), MAX_ITEMS + 2);
        assert_eq!(recent.hashes.len(), 1);
        assert_eq!(get(&mut recent, &[5, 6]), MAX_ITEMS + 3);
        recent.clear();
        assert_eq!(get(&mut recent, &[5, 6]), MAX_ITEMS + 4);
    }
}
