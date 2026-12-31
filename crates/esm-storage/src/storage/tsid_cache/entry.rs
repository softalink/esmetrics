//! Series with the same set of labels.
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use xxhash_rust::xxh64::xxh64;

use crate::storage::tsid::Tsid;

/// Entries with more series have a hash table for metric groups.
const MAX_SERIES_WITHOUT_INDEX: usize = 8;

/// A cached series.
pub(in crate::storage) struct Series {
    pub(in crate::storage) tsid: Tsid,
    /// The end of the metric group in [`Entry::names`].
    name_end: u32,
    /// The epoch of the last request.
    epoch: AtomicU32,
    /// The last seen date, for which the series is registered in the per-day index. Zero means unknown date.
    ///
    /// Unlike in caches of the index, there is no need in additional memory accesses for checking it.
    date: AtomicU32,
    /// The last hour, for which the series belongs to the set of series seen during the hour. Zero means unknown hour.
    hour: AtomicU32,
}

impl Series {
    fn new(tsid: Tsid, name_end: usize, epoch: u32) -> Self {
        Self {
            tsid,
            name_end: name_end as u32,
            epoch: AtomicU32::new(epoch),
            date: AtomicU32::new(0),
            hour: AtomicU32::new(0),
        }
    }

    /// Protects the series from eviction. Returns true if this is the first request in the given epoch.
    #[inline]
    pub(in crate::storage) fn touch(&self, epoch: u32) -> bool {
        // Avoid writing to shared memory if possible.
        let is_old = self.epoch.load(Relaxed) != epoch;
        if is_old {
            self.epoch.store(epoch, Relaxed);
        }
        is_old
    }

    /// Returns true if the series is known to be registered for `date`.
    #[inline]
    pub(in crate::storage) fn is_registered_for_date(&self, date: u64) -> bool {
        u64::from(self.date.load(Relaxed)) == date
    }

    pub(in crate::storage) fn set_registered_for_date(&self, date: u64) {
        self.date.store(u32::try_from(date).unwrap_or(0), Relaxed);
    }

    /// Returns true if the series is known to be registered as seen during `hour`.
    #[inline]
    pub(in crate::storage) fn is_registered_for_hour(&self, hour: u64) -> bool {
        u64::from(self.hour.load(Relaxed)) == hour
    }

    pub(in crate::storage) fn set_registered_for_hour(&self, hour: u64) {
        self.hour.store(u32::try_from(hour).unwrap_or(0), Relaxed);
    }

    pub(super) fn forget_registration(&self) {
        self.date.store(0, Relaxed);
        self.hour.store(0, Relaxed);
    }
}

/// A set of labels with the series for all the metric groups seen with it.
pub(in crate::storage) struct Entry {
    labels: Box<[u8]>,
    /// Concatenated metric groups.
    names: Vec<u8>,
    series: Vec<Series>,
    /// Open-addressing hash table with positions in `series` plus one. It is empty if there are few series.
    index: Vec<u32>,
}

/// Buffers bigger than this grow slower.
const BIG_BUFFER_BYTES: usize = 64 * 1024;

/// Growing by half instead of doubling saves memory, since most of the entries are never changed.
///
/// Big buffers grow by 1/8, so a single entry cannot exceed the limit on the size of the cache too much.
fn reserve<T>(v: &mut Vec<T>, additional: usize) {
    if v.capacity() - v.len() < additional {
        let share = if v.len() * size_of::<T>() < BIG_BUFFER_BYTES { 2 } else { 8 };
        v.reserve_exact(additional.max(v.len() / share));
    }
}

impl Entry {
    pub(super) fn new(labels: &[u8]) -> Self {
        Self { labels: labels.into(), names: Vec::new(), series: Vec::new(), index: Vec::new() }
    }

    #[inline]
    pub(super) fn labels(&self) -> &[u8] {
        &self.labels
    }

    #[inline]
    pub(in crate::storage) fn len(&self) -> usize {
        self.series.len()
    }

    pub(super) fn size_bytes(&self) -> usize {
        self.labels.len()
            + self.names.capacity()
            + self.series.capacity() * size_of::<Series>()
            + self.index.capacity() * size_of::<u32>()
    }

    pub(super) fn series(&self) -> impl Iterator<Item = &Series> {
        self.series.iter()
    }

    /// Returns the metric group for the series at position `i`.
    #[inline]
    pub(super) fn name(&self, i: usize) -> &[u8] {
        let start = if i == 0 { 0 } else { self.series[i - 1].name_end as usize };
        &self.names[start..self.series[i].name_end as usize]
    }

    /// Returns the series for `metric_group` with its position.
    ///
    /// `guess` is the most likely position. Metric groups usually come in the same order for every set of labels.
    #[inline]
    pub(in crate::storage) fn find(&self, metric_group: &[u8], guess: usize) -> Option<(usize, &Series)> {
        let mut i = guess;
        if i >= self.series.len() || self.name(i) != metric_group {
            i = self.find_slow(metric_group)?;
        }
        Some((i, &self.series[i]))
    }

    fn find_slow(&self, metric_group: &[u8]) -> Option<usize> {
        if self.index.is_empty() {
            return (0..self.series.len()).find(|&i| self.name(i) == metric_group);
        }
        self.probe(metric_group).ok()
    }

    /// Returns the position of the series, or the free slot for it in the index.
    fn probe(&self, metric_group: &[u8]) -> Result<usize, usize> {
        let mask = self.index.len() - 1;
        let mut slot = xxh64(metric_group, 0) as usize & mask;
        loop {
            match self.index[slot] {
                0 => return Err(slot),
                n if self.name(n as usize - 1) == metric_group => return Ok(n as usize - 1),
                _ => slot = (slot + 1) & mask,
            }
        }
    }

    pub(super) fn set(&mut self, metric_group: &[u8], tsid: Tsid, epoch: u32) {
        if let Some(i) = self.find_slow(metric_group) {
            let name_end = self.series[i].name_end as usize;
            // The new id isn't registered yet.
            self.series[i] = Series::new(tsid, name_end, epoch);
            return;
        }
        if self.names.len() + metric_group.len() > u32::MAX as usize {
            // `name_end` cannot address more names. The entry is filled again on demand.
            *self = Self::new(&self.labels);
        }
        reserve(&mut self.names, metric_group.len());
        self.names.extend_from_slice(metric_group);
        reserve(&mut self.series, 1);
        self.series.push(Series::new(tsid, self.names.len(), epoch));
        self.update_index();
    }

    /// Adds the last series to the index. The index is created from scratch if it is empty or too small.
    fn update_index(&mut self) {
        let len = self.series.len();
        if len <= MAX_SERIES_WITHOUT_INDEX {
            return;
        }
        let start = if self.index.len() < 2 * len {
            self.index = vec![0; (2 * len).next_power_of_two()];
            0
        } else {
            len - 1
        };
        for i in start..len {
            if let Err(slot) = self.probe(self.name(i)) {
                self.index[slot] = i as u32 + 1;
            }
        }
    }

    /// Drops the series, which were requested the last time before `min_epoch`. Returns false if nothing is left.
    pub(super) fn retain_since(&mut self, min_epoch: u32) -> bool {
        self.retain(|_, series| series.epoch.load(Relaxed) >= min_epoch)
    }

    /// Drops the oldest series, which take at least `bytes`. Returns false if nothing is left.
    pub(super) fn drop_oldest(&mut self, bytes: usize) -> bool {
        let count = (self.len() as u128 * bytes as u128).div_ceil(self.size_bytes() as u128) as usize;
        self.retain(|i, _| i >= count)
    }

    /// Drops the series for which `is_kept` returns false. Returns false if nothing is left.
    fn retain(&mut self, is_kept: impl Fn(usize, &Series) -> bool) -> bool {
        if self.series.iter().enumerate().all(|(i, series)| is_kept(i, series)) {
            return !self.series.is_empty();
        }
        let names = &mut self.names;
        let (mut i, mut start, mut names_len) = (0, 0, 0);
        self.series.retain_mut(|series| {
            let name = start..series.name_end as usize;
            start = name.end;
            let is_kept = is_kept(i, series);
            i += 1;
            if is_kept {
                let len = name.len();
                names.copy_within(name, names_len);
                names_len += len;
                series.name_end = names_len as u32;
            }
            is_kept
        });
        names.truncate(names_len);
        names.shrink_to_fit();
        self.series.shrink_to_fit();
        self.index = Vec::new();
        self.update_index();
        !self.series.is_empty()
    }
}
