//! The cache for series ids by raw metric names. It is the most important cache for data ingestion.
//!
//! A raw metric name is split into a set of labels and a metric group. Samples of the same row of data usually share
//! the labels, so the cache stores, hashes and compares the labels once for all the metric groups.
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};

use esm_cache::fastcache;
use esm_util::atomicutil::CachePadded;
use parking_lot::{RwLock, RwLockReadGuard};
use xxhash_rust::xxh64::xxh64;

use super::tsid::Tsid;

mod entry;
mod file;

pub(super) use entry::{Entry, Series};

/// The number of independently locked parts of the cache.
const SHARDS_COUNT: usize = 256;

/// The approximate size of an entry with its slot in the hash table and with the overhead of the allocator.
const ENTRY_OVERHEAD: usize = 200;

/// Keys are already hashes.
#[derive(Default)]
struct IdentityHasher(u64);

impl Hasher for IdentityHasher {
    fn write(&mut self, bytes: &[u8]) {
        self.0 = xxh64(bytes, self.0);
    }
    #[inline]
    fn write_u64(&mut self, h: u64) {
        self.0 = h;
    }
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}

/// A part of the cache. Entries are keyed by the hash of their labels.
///
/// In the unlikely case of a hash collision the last added entry wins.
#[derive(Default)]
pub(super) struct Shard {
    entries: HashMap<u64, Entry, BuildHasherDefault<IdentityHasher>>,
    size_bytes: usize,
    series_count: usize,
}

impl Shard {
    /// Returns the entry for `labels` with the given hash.
    #[inline]
    pub(super) fn get(&self, h: u64, labels: &[u8]) -> Option<&Entry> {
        self.entries.get(&h).filter(|e| e.labels() == labels)
    }

    fn set(&mut self, h: u64, labels: &[u8], metric_group: &[u8], tsid: Tsid, epoch: u32) {
        let is_same = self.get(h, labels).is_some();
        if !is_same && let Some(e) = self.entries.insert(h, Entry::new(labels)) {
            self.series_count -= e.len();
            self.size_bytes -= e.size_bytes() + ENTRY_OVERHEAD;
        }
        let Some(e) = self.entries.get_mut(&h) else { return };
        if is_same {
            self.series_count -= e.len();
            self.size_bytes -= e.size_bytes() + ENTRY_OVERHEAD;
        }
        e.set(metric_group, tsid, epoch);
        self.series_count += e.len();
        self.size_bytes += e.size_bytes() + ENTRY_OVERHEAD;
    }

    /// Drops the series, which were requested the last time before `min_epoch`.
    fn drop_unused(&mut self, min_epoch: u32) {
        let before = self.entries.len();
        self.entries.retain(|_, e| e.retain_since(min_epoch));
        if self.entries.len() < before / 2 {
            self.entries.shrink_to_fit();
        }
        self.update_sizes();
    }

    /// Frees at least a quarter of the shard. Series, which weren't requested since `min_epoch`, are dropped first.
    fn evict(&mut self, min_epoch: u32) {
        let max_bytes = self.size_bytes / 4 * 3;
        self.drop_unused(min_epoch);
        if self.size_bytes > max_bytes {
            self.shrink_to(max_bytes);
        }
    }

    /// Drops arbitrary entries until the shard fits `max_bytes`. The last of them may be dropped partially,
    /// since an entry may contain most of the series in the cache.
    fn shrink_to(&mut self, max_bytes: usize) {
        let mut excess = self.size_bytes.saturating_sub(max_bytes);
        self.entries.retain(|_, e| {
            if excess == 0 {
                return true;
            }
            let size = e.size_bytes() + ENTRY_OVERHEAD;
            if size <= excess {
                excess -= size;
                return false;
            }
            e.drop_oldest(std::mem::take(&mut excess))
        });
        self.update_sizes();
    }

    fn update_sizes(&mut self) {
        self.series_count = self.entries.values().map(Entry::len).sum();
        self.size_bytes = self.entries.values().map(|e| e.size_bytes() + ENTRY_OVERHEAD).sum();
    }
}

/// The cache. Series which aren't requested for a long time are evicted.
///
/// Go uses `workingsetcache` with two generations of entries. This cache stores the generation (epoch) of the last
/// request in every series instead, so there is always a single copy of every entry.
pub(super) struct TsidCache {
    shards: Box<[CachePadded<RwLock<Shard>>]>,
    max_bytes: usize,
    /// The total size of all the shards. There is no limit per shard, since the sizes of entries are very different.
    size_bytes: AtomicUsize,
    /// The number of the shard to evict from when the cache is full.
    next_evicted: AtomicUsize,
    epoch: AtomicU32,
    requests: AtomicU64,
    misses: AtomicU64,
    collisions: AtomicU64,
    /// The number of requests for series, which weren't requested in the current epoch before.
    old_series_requests: AtomicU64,
    /// `requests` and `old_series_requests` seen by the last [`Self::drop_old_series_if_unused`] call.
    prev_requests: [AtomicU64; 2],
}

/// Counters of requests, which are collected locally in order to avoid contention between threads.
#[derive(Default)]
pub(super) struct Requests {
    pub(super) total: u64,
    pub(super) old_series: u64,
}

/// Returns the hash expected by the methods of [`TsidCache`].
#[inline]
pub(super) fn hash(labels: &[u8]) -> u64 {
    xxh64(labels, 0)
}

impl TsidCache {
    pub(super) fn new(max_bytes: usize) -> Self {
        Self {
            shards: (0..SHARDS_COUNT).map(|_| CachePadded::default()).collect(),
            max_bytes,
            size_bytes: AtomicUsize::new(0),
            next_evicted: AtomicUsize::new(0),
            epoch: AtomicU32::new(1),
            requests: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            collisions: AtomicU64::new(0),
            old_series_requests: AtomicU64::new(0),
            prev_requests: Default::default(),
        }
    }

    /// Locks the part of the cache for labels with the given hash.
    ///
    /// The caller must register its requests with [`Series::touch`] and [`Self::add_requests`].
    #[inline]
    pub(super) fn read(&self, h: u64) -> RwLockReadGuard<'_, Shard> {
        // The hash table uses other bits.
        self.shards[(h >> 40) as usize % SHARDS_COUNT].read()
    }

    #[inline]
    pub(super) fn epoch(&self) -> u32 {
        self.epoch.load(Relaxed)
    }

    pub(super) fn add_requests(&self, r: &Requests) {
        self.requests.fetch_add(r.total, Relaxed);
        if r.old_series > 0 {
            self.old_series_requests.fetch_add(r.old_series, Relaxed);
        }
    }

    /// Calls `f` for the cached series. The caller must check whether it is deleted.
    pub(super) fn get<R>(&self, h: u64, labels: &[u8], metric_group: &[u8], f: impl FnOnce(&Series) -> R) -> Option<R> {
        self.requests.fetch_add(1, Relaxed);
        let shard = self.read(h);
        let entry = shard.get(h, labels);
        let series = entry.and_then(|e| e.find(metric_group, 0)).map(|(_, series)| series);
        let Some(series) = series else {
            if entry.is_none() && shard.entries.contains_key(&h) {
                self.collisions.fetch_add(1, Relaxed);
            }
            self.misses.fetch_add(1, Relaxed);
            return None;
        };
        if series.touch(self.epoch()) {
            self.old_series_requests.fetch_add(1, Relaxed);
        }
        Some(f(series))
    }

    /// Remembers that the given cached series is registered for `date` and `hour` if they are set.
    pub(super) fn set_registered(
        &self,
        h: u64,
        labels: &[u8],
        metric_group: &[u8],
        metric_id: u64,
        (date, hour): (Option<u64>, Option<u64>),
    ) {
        let shard = self.read(h);
        let Some((_, series)) = shard.get(h, labels).and_then(|e| e.find(metric_group, 0)) else { return };
        // The series could be replaced by a concurrent thread.
        if series.tsid.metric_id != metric_id {
            return;
        }
        if let Some(date) = date {
            series.set_registered_for_date(date);
        }
        if let Some(hour) = hour {
            series.set_registered_for_hour(hour);
        }
    }

    pub(super) fn set(&self, h: u64, labels: &[u8], metric_group: &[u8], tsid: Tsid) {
        let epoch = self.epoch();
        // Make space before adding the series, so it isn't evicted immediately.
        self.evict_excess(epoch);
        self.change(&self.shards[(h >> 40) as usize % SHARDS_COUNT], |shard| {
            shard.set(h, labels, metric_group, tsid, epoch);
        });
    }

    /// Evicts series from the shards in turn until the cache fits its limit.
    fn evict_excess(&self, epoch: u32) {
        for _ in 0..SHARDS_COUNT {
            if self.size_bytes.load(Relaxed) <= self.max_bytes {
                return;
            }
            let i = self.next_evicted.fetch_add(1, Relaxed) % SHARDS_COUNT;
            self.change(&self.shards[i], |shard| shard.evict(epoch));
        }
    }

    /// Changes a shard and updates the total size.
    fn change<R>(&self, shard: &RwLock<Shard>, f: impl FnOnce(&mut Shard) -> R) -> R {
        let mut shard = shard.write();
        let old_size = shard.size_bytes;
        let result = f(&mut shard);
        // The difference may be negative, while atomic operations wrap around.
        self.size_bytes.fetch_add(shard.size_bytes.wrapping_sub(old_size), Relaxed);
        result
    }

    /// Drops all the entries. The counters of requests are preserved.
    pub(super) fn reset(&self) {
        for shard in &self.shards {
            // Free the memory outside the lock.
            let _old = self.change(shard, std::mem::take);
        }
    }

    /// Starts new epoch, and drops the series which weren't requested during the previous one.
    pub(super) fn rotate(&self) {
        let epoch = self.epoch.fetch_add(1, Relaxed) + 1;
        self.drop_unused(epoch - 1);
    }

    /// Drops the series, which weren't requested in the current epoch, if the share of requests for such series
    /// since the previous call is smaller than `min_share`.
    pub(super) fn drop_old_series_if_unused(&self, min_share: f64) {
        let [requests, old_requests] = [&self.requests, &self.old_series_requests].map(|c| c.load(Relaxed));
        let requests = requests - self.prev_requests[0].swap(requests, Relaxed);
        let old_requests = old_requests - self.prev_requests[1].swap(old_requests, Relaxed);
        if requests as f64 >= 1.0 / min_share && old_requests as f64 / (requests as f64) < min_share {
            self.drop_unused(self.epoch());
        }
    }

    fn drop_unused(&self, min_epoch: u32) {
        for shard in &self.shards {
            self.change(shard, |shard| shard.drop_unused(min_epoch));
        }
    }

    /// Forgets which dates the series are registered for.
    ///
    /// It must be called after dropping a partition, since its index may be created again.
    pub(super) fn forget_registrations(&self) {
        for shard in &self.shards {
            shard.read().entries.values().flat_map(Entry::series).for_each(Series::forget_registration);
        }
    }

    pub(super) fn update_stats(&self, s: &mut fastcache::Stats) {
        s.get_calls += self.requests.load(Relaxed);
        s.misses += self.misses.load(Relaxed);
        s.collisions += self.collisions.load(Relaxed);
        s.max_bytes_size += self.max_bytes as u64;
        for shard in &self.shards {
            let shard = shard.read();
            s.entries_count += shard.series_count as u64;
            s.bytes_size += shard.size_bytes as u64;
        }
    }
}

#[cfg(test)]
mod tests;
