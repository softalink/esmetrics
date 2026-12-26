//! A port of `github.com/VictoriaMetrics/fastcache`: a thread-safe cache for a big number of
//! entries, stored in 64KiB chunks. The chunks are allocated on first write only.
//!
//! The on-disk format is the same as in Go.
mod big;
mod bucket;
mod file;
#[cfg(test)]
mod file_tests;
#[cfg(test)]
mod tests;

use std::sync::atomic::{AtomicU64, Ordering};

use bucket::Bucket;
use xxhash_rust::xxh64::xxh64;

const BUCKETS_COUNT: usize = 512;
const CHUNK_SIZE: usize = 64 * 1024;

/// Cache stats, see [`Cache::update_stats`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub get_calls: u64,
    pub set_calls: u64,
    pub misses: u64,
    /// The number of collisions must be close to zero.
    pub collisions: u64,
    /// Corruptions may occur when a corrupted cache is loaded from file.
    pub corruptions: u64,
    pub entries_count: u64,
    /// The current size of the cache in bytes.
    pub bytes_size: u64,
    /// The capacity of the cache in bytes.
    pub max_bytes_size: u64,
    /// Stats of `get_big` and `set_big`.
    pub big: BigStats,
}

impl Stats {
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Stats of [`Cache::get_big`] and [`Cache::set_big`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BigStats {
    pub get_big_calls: u64,
    pub set_big_calls: u64,
    pub too_big_key_errors: u64,
    pub invalid_metavalue_errors: u64,
    pub invalid_value_len_errors: u64,
    pub invalid_value_hash_errors: u64,
}

#[derive(Default)]
struct BigCounters {
    get_big_calls: AtomicU64,
    set_big_calls: AtomicU64,
    too_big_key_errors: AtomicU64,
    invalid_metavalue_errors: AtomicU64,
    invalid_value_len_errors: AtomicU64,
    invalid_value_hash_errors: AtomicU64,
}

impl BigCounters {
    fn all(&self) -> [&AtomicU64; 6] {
        [
            &self.get_big_calls,
            &self.set_big_calls,
            &self.too_big_key_errors,
            &self.invalid_metavalue_errors,
            &self.invalid_value_len_errors,
            &self.invalid_value_hash_errors,
        ]
    }
}

/// The cache. All the methods may be called concurrently.
///
/// Entries may be evicted at any time, either on overflow or due to an unlikely hash collision.
pub struct Cache {
    buckets: Box<[Bucket]>,
    big_stats: BigCounters,
}

/// The hash which the `*_hashed` methods expect.
#[inline]
pub(crate) fn hash(k: &[u8]) -> u64 {
    xxh64(k, 0)
}

impl Cache {
    /// Returns a cache with the given capacity. The minimum capacity is 32MiB.
    ///
    /// Panics if `max_bytes` is zero.
    pub fn new(max_bytes: usize) -> Self {
        assert!(max_bytes > 0, "maxBytes must be greater than 0; got {max_bytes}");
        let max_bucket_bytes = (max_bytes as u64).div_ceil(BUCKETS_COUNT as u64);
        let buckets = (0..BUCKETS_COUNT).map(|_| Bucket::new(max_bucket_bytes)).collect();
        Self { buckets, big_stats: BigCounters::default() }
    }

    #[inline]
    fn bucket(&self, h: u64) -> &Bucket {
        &self.buckets[(h % BUCKETS_COUNT as u64) as usize]
    }

    /// Stores `(k, v)`. Entries with a total size of 64KiB or more aren't stored, see
    /// [`Cache::set_big`].
    pub fn set(&self, k: &[u8], v: &[u8]) {
        self.set_hashed(k, v, hash(k));
    }

    pub(crate) fn set_hashed(&self, k: &[u8], v: &[u8], h: u64) {
        self.bucket(h).set(k, v, h);
    }

    /// Appends the value of `k` stored via [`Cache::set`] to `dst`.
    pub fn get(&self, dst: &mut Vec<u8>, k: &[u8]) {
        self.has_get(dst, k);
    }

    /// Like [`Cache::get`], but also reports whether the key exists, which tells apart a stored
    /// empty value from a missing one.
    pub fn has_get(&self, dst: &mut Vec<u8>, k: &[u8]) -> bool {
        self.get_hashed(dst, k, hash(k))
    }

    pub(crate) fn get_hashed(&self, dst: &mut Vec<u8>, k: &[u8], h: u64) -> bool {
        self.bucket(h).get(Some(dst), k, h)
    }

    /// Returns true if the entry for `k` exists.
    pub fn has(&self, k: &[u8]) -> bool {
        self.has_hashed(k, hash(k))
    }

    pub(crate) fn has_hashed(&self, k: &[u8], h: u64) -> bool {
        self.bucket(h).get(None, k, h)
    }

    /// Deletes the entry for `k`.
    pub fn del(&self, k: &[u8]) {
        let h = hash(k);
        self.bucket(h).del(h);
    }

    /// Makes [`Cache::reset`] block until the returned guard is dropped.
    #[cfg(test)]
    pub(crate) fn block_reset(&self) -> impl Drop + '_ {
        self.buckets[0].inner.read()
    }

    /// Reports whether a [`Cache::reset`] waits for the guard of [`Cache::block_reset`].
    #[cfg(test)]
    pub(crate) fn is_reset_blocked(&self) -> bool {
        self.buckets[0].inner.try_read().is_none()
    }

    /// Removes all the entries and frees their memory.
    pub fn reset(&self) {
        for b in &self.buckets {
            b.reset();
        }
        for c in self.big_stats.all() {
            c.store(0, Ordering::Relaxed);
        }
    }

    /// Adds the cache stats to `s`. Call [`Stats::reset`] first if `s` is reused.
    pub fn update_stats(&self, s: &mut Stats) {
        for b in &self.buckets {
            b.update_stats(s);
        }
        let [get, set, key, meta, len, value_hash] = self.big_stats.all().map(|c| c.load(Ordering::Relaxed));
        s.big.get_big_calls += get;
        s.big.set_big_calls += set;
        s.big.too_big_key_errors += key;
        s.big.invalid_metavalue_errors += meta;
        s.big.invalid_value_len_errors += len;
        s.big.invalid_value_hash_errors += value_hash;
    }
}
