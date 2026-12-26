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

/// Growing by half instead of doubling saves memory, since most of the entries are never changed.
fn reserve<T>(v: &mut Vec<T>, additional: usize) {
    if v.capacity() - v.len() < additional {
        v.reserve_exact(additional.max(v.len() / 2));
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
        match self.probe(metric_group) {
            Ok(i) => Some(i),
            Err(_) => None,
        }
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
        reserve(&mut self.names, metric_group.len());
        self.names.extend_from_slice(metric_group);
        reserve(&mut self.series, 1);
        self.series.push(Series::new(tsid, self.names.len(), epoch));
        self.add_last_to_index();
    }

    fn add_last_to_index(&mut self) {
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
        let is_used = |series: &Series| series.epoch.load(Relaxed) >= min_epoch;
        if self.series.iter().all(is_used) {
            return true;
        }
        let mut used = Self::new(&[]);
        for (i, series) in self.series.iter().enumerate().filter(|(_, series)| is_used(series)) {
            used.set(self.name(i), series.tsid, series.epoch.load(Relaxed));
        }
        used.labels = std::mem::take(&mut self.labels);
        *self = used;
        !self.series.is_empty()
    }
}
