//! A table of distinct series ids, which assigns small consecutive slots to them.
use esm_runtime::panicf;

use super::MAX_SERIES;
use crate::storage::tsid::Tsid;

#[derive(Default)]
pub(super) struct SeriesTable {
    /// Ids by slot.
    tsids: Vec<Tsid>,
    /// Open-addressing hash table with `slot+1` items; zero means an empty item. The size is a power of two.
    index: Vec<u32>,
    /// Slots ordered by series ids. Newly added series are missing here until [`Self::take_sorted_slots`] is called.
    sorted: Vec<u32>,
    /// The slot expected for the next lookup.
    next: u32,
    /// The number of series used by the rows, which were marshaled the last time.
    pub(super) used: usize,
}

impl SeriesTable {
    pub(super) fn len(&self) -> usize {
        self.tsids.len()
    }

    pub(super) fn get(&self, slot: u32) -> &Tsid {
        &self.tsids[slot as usize]
    }

    /// Returns the slot for `tsid`.
    ///
    /// Series usually come in the same order as before, so check the slot after the previously returned one
    /// before touching the hash table.
    #[inline]
    pub(super) fn get_or_insert(&mut self, tsid: &Tsid) -> u32 {
        let mut slot = self.next;
        if self.tsids.get(slot as usize) != Some(tsid) {
            slot = self.find_or_insert(tsid);
        }
        self.next = if slot as usize + 1 == self.tsids.len() { 0 } else { slot + 1 };
        slot
    }

    fn find_or_insert(&mut self, tsid: &Tsid) -> u32 {
        if self.index.len() < 2 * (self.tsids.len() + 1) {
            self.grow();
        }
        let mask = self.index.len() - 1;
        let mut i = self.position(tsid);
        loop {
            match self.index[i] {
                0 => break,
                n if self.tsids[n as usize - 1] == *tsid => return n - 1,
                _ => i = (i + 1) & mask,
            }
        }
        if self.tsids.len() >= MAX_SERIES {
            panicf!("BUG: too many series in raw rows; the limit is {MAX_SERIES}");
        }
        self.tsids.push(*tsid);
        self.index[i] = self.tsids.len() as u32;
        self.tsids.len() as u32 - 1
    }

    fn position(&self, tsid: &Tsid) -> usize {
        // Metric ids are sequential, so spread them with Fibonacci hashing.
        let h = tsid.metric_id.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        (h >> (u64::BITS - self.index.len().trailing_zeros())) as usize
    }

    fn grow(&mut self) {
        let size = (self.index.len() * 2).max(1024);
        self.index.clear();
        self.index.resize(size, 0);
        for slot in 0..self.tsids.len() {
            let mut i = self.position(&self.tsids[slot]);
            while self.index[i] != 0 {
                i = (i + 1) & (size - 1);
            }
            self.index[i] = slot as u32 + 1;
        }
    }

    /// Takes the list of all the slots ordered by series ids. It should be returned via [`Self::put_sorted_slots`].
    pub(super) fn take_sorted_slots(&mut self) -> Vec<u32> {
        if self.sorted.len() < self.tsids.len() {
            let new_slots = self.sorted.len() as u32..self.tsids.len() as u32;
            let mut items: Vec<(Tsid, u32)> =
                self.sorted.iter().copied().chain(new_slots).map(|slot| (*self.get(slot), slot)).collect();
            // The stable sort takes advantage of the already sorted prefix.
            items.sort_by_key(|item| item.0);
            self.sorted.clear();
            self.sorted.extend(items.iter().map(|item| item.1));
        }
        std::mem::take(&mut self.sorted)
    }

    pub(super) fn put_sorted_slots(&mut self, sorted: Vec<u32>) {
        self.sorted = sorted;
    }

    /// Drops all the series if most of them weren't used by the last rows.
    pub(super) fn drop_if_stale(&mut self) {
        self.next = 0;
        if self.len() > 2 * self.used {
            self.tsids.clear();
            self.sorted.clear();
            self.index.fill(0);
        }
    }
}
