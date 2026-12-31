//! `lib/blockcache`: a sharded size-limited cache of blocks belonging to parts.
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::time::Duration;

use esm_util::atomicutil::CachePadded;
use esm_util::fasttime;
use esm_util::timeutil::add_jitter_to_duration;
use parking_lot::Mutex;
use xxhash_rust::xxh64::xxh64;

use crate::hash::MixBuildHasher;
use crate::last_access::AccessHeap;
use crate::periodic::Periodic;

esm_runtime::flag!(pub MISSES_BEFORE_CACHING: i64, "blockcache.missesBeforeCaching", 2,
    "The number of cache misses before putting the block into cache. Higher values may reduce indexdb/dataBlocks cache size at the cost of higher CPU and disk read usage");

/// Identifies a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    /// A unique id of the part which the block belongs to, e.g. its address.
    pub part: u64,
    /// The offset of the block in the part.
    pub offset: u64,
}

/// An item which may be cached.
pub trait Block: Send + Sync + 'static {
    /// The approximate size of the block in bytes.
    fn size_bytes(&self) -> usize;
}

struct Item<B> {
    key: Key,
    block: Arc<B>,
    /// The block size at insertion.
    size: i64,
}

struct Inner<B> {
    /// Cached blocks by part and offset; the values are ids in `lah`.
    m: HashMap<u64, HashMap<u64, usize, MixBuildHasher>, MixBuildHasher>,
    /// Blocks with up to `-blockcache.missesBeforeCaching` misses aren't stored, so they don't evict
    /// the frequently accessed ones.
    per_key_misses: HashMap<Key, i64, MixBuildHasher>,
    /// The heap for removing the least recently used entries.
    lah: AccessHeap<Item<B>>,
}

struct Shard<B> {
    requests: AtomicU64,
    misses: AtomicU64,
    size_bytes: AtomicI64,
    inner: Mutex<Inner<B>>,
}

impl<B: Block> Shard<B> {
    fn new() -> Self {
        Self {
            requests: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            size_bytes: AtomicI64::new(0),
            inner: Mutex::new(Inner {
                m: HashMap::default(),
                per_key_misses: HashMap::default(),
                lah: AccessHeap::default(),
            }),
        }
    }

    fn size_bytes(&self) -> usize {
        usize::try_from(self.size_bytes.load(Ordering::Relaxed)).unwrap_or(0)
    }

    fn remove_blocks_for_part(&self, part: u64) {
        let mut inner = self.inner.lock();
        let Some(blocks) = inner.m.remove(&part) else {
            return;
        };
        // The entries of per_key_misses are removed by the cleaner later.
        let size: i64 = blocks.into_values().map(|id| inner.lah.remove(id).size).sum();
        self.size_bytes.fetch_sub(size, Ordering::Relaxed);
    }

    fn clean_per_key_misses(&self) {
        let mut inner = self.inner.lock();
        inner.per_key_misses = HashMap::with_capacity_and_hasher(inner.per_key_misses.len(), Default::default());
    }

    fn clean_by_timeout(&self) {
        // Three minutes should be enough for repeated queries.
        let deadline = fasttime::unix_timestamp().saturating_sub(3 * 60);
        let mut inner = self.inner.lock();
        while let Some((id, last_access_time)) = inner.lah.peek() {
            if deadline < last_access_time {
                break;
            }
            self.remove_entry(&mut inner, id);
        }
    }

    fn remove_entry(&self, inner: &mut Inner<B>, id: usize) {
        let item = inner.lah.remove(id);
        self.size_bytes.fetch_sub(item.size, Ordering::Relaxed);
        if let Some(blocks) = inner.m.get_mut(&item.key.part) {
            blocks.remove(&item.key.offset);
            if blocks.is_empty() {
                inner.m.remove(&item.key.part);
            }
        }
    }

    fn get_block(&self, k: Key) -> Option<Arc<B>> {
        self.requests.fetch_add(1, Ordering::Relaxed);
        let mut inner = self.inner.lock();
        if let Some(&id) = inner.m.get(&k.part).and_then(|blocks| blocks.get(&k.offset)) {
            return Some(Arc::clone(&inner.lah.touch(id, fasttime::unix_timestamp()).block));
        }
        *inner.per_key_misses.entry(k).or_default() += 1;
        self.misses.fetch_add(1, Ordering::Relaxed);
        None
    }

    fn try_put_block(&self, k: Key, b: Arc<B>, max_size_bytes: usize) -> bool {
        let mut inner = self.inner.lock();
        let misses = inner.per_key_misses.get(&k).copied().unwrap_or(0);
        if misses > 0 && misses <= *MISSES_BEFORE_CACHING.get() {
            // A block without misses has just been created and will be accessed soon. One with a
            // few misses may be a one-time wonder, so don't cache it.
            return false;
        }
        // Resetting the counter helps to reduce memory usage on fast cache eviction.
        inner.per_key_misses.insert(k, 0);
        if inner.m.get(&k.part).is_some_and(|blocks| blocks.contains_key(&k.offset)) {
            // Registered by a concurrent thread.
            return true;
        }
        let size = b.size_bytes() as i64;
        let id = inner.lah.push(fasttime::unix_timestamp(), Item { key: k, block: b, size });
        inner.m.entry(k.part).or_default().insert(k.offset, id);
        self.size_bytes.fetch_add(size, Ordering::Relaxed);
        while self.size_bytes() > max_size_bytes {
            let Some((id, _)) = inner.lah.peek() else {
                break;
            };
            self.remove_entry(&mut inner, id);
        }
        true
    }

    fn len(&self) -> usize {
        self.inner.lock().m.values().map(HashMap::len).sum()
    }
}

struct Shared<B> {
    shards: Vec<CachePadded<Shard<B>>>,
    get_max_size_bytes: Box<dyn Fn() -> usize + Send + Sync>,
}

impl<B: Block> Shared<B> {
    fn max_shard_bytes(&self) -> usize {
        (self.get_max_size_bytes)() / self.shards.len()
    }

    fn shard(&self, k: Key) -> &Shard<B> {
        if self.shards.len() == 1 {
            return &self.shards[0];
        }
        let mut buf = [0; 16];
        buf[..8].copy_from_slice(&k.part.to_le_bytes());
        buf[8..].copy_from_slice(&k.offset.to_le_bytes());
        &self.shards[(xxh64(&buf, 0) % self.shards.len() as u64) as usize]
    }
}

/// The block cache.
pub struct Cache<B: Block> {
    shared: Arc<Shared<B>>,
    _cleaner: Periodic,
}

impl<B: Block> Cache<B> {
    /// Creates a cache limited by the size returned by `get_max_size_bytes`.
    pub fn new(get_max_size_bytes: impl Fn() -> usize + Send + Sync + 'static) -> Self {
        let cpus = crate::available_cpus();
        // More shards per CPU on bigger machines reduce the contention on their mutexes.
        let shards_count = cpus * cpus.min(16);
        let shards = (0..shards_count).map(|_| CachePadded(Shard::new())).collect();
        let shared = Arc::new(Shared { shards, get_max_size_bytes: Box::new(get_max_size_bytes) });
        let cleaned = Arc::clone(&shared);
        let periods =
            [add_jitter_to_duration(Duration::from_secs(60)), add_jitter_to_duration(Duration::from_secs(3 * 60))];
        let cleaner = Periodic::spawn(periods, move |task| {
            for shard in &cleaned.shards {
                if task == 0 {
                    shard.clean_by_timeout();
                } else {
                    shard.clean_per_key_misses();
                }
            }
        });
        Self { shared, _cleaner: cleaner }
    }

    /// Stops the background cleaner. It is also done on drop.
    pub fn must_stop(self) {}

    /// Removes all the blocks of the given part.
    pub fn remove_blocks_for_part(&self, part: u64) {
        for shard in &self.shared.shards {
            shard.remove_blocks_for_part(part);
        }
    }

    /// Returns the block for `k`.
    pub fn get_block(&self, k: Key) -> Option<Arc<B>> {
        self.shared.shard(k).get_block(k)
    }

    /// Puts `b` under `k` and returns true if the block is in the cache.
    pub fn try_put_block(&self, k: Key, b: Arc<B>) -> bool {
        self.shared.shard(k).try_put_block(k, b, self.shared.max_shard_bytes())
    }

    /// Returns the number of blocks.
    pub fn len(&self) -> usize {
        self.shared.shards.iter().map(|s| s.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns an approximate size of all the blocks in bytes.
    pub fn size_bytes(&self) -> usize {
        self.shared.shards.iter().map(|s| s.size_bytes()).sum()
    }

    /// Returns the maximum allowed size in bytes.
    pub fn size_max_bytes(&self) -> usize {
        self.shared.max_shard_bytes() * self.shared.shards.len()
    }

    pub fn requests(&self) -> u64 {
        self.shared.shards.iter().map(|s| s.requests.load(Ordering::Relaxed)).sum()
    }

    pub fn misses(&self) -> u64 {
        self.shared.shards.iter().map(|s| s.misses.load(Ordering::Relaxed)).sum()
    }

    #[cfg(test)]
    fn clean_per_key_misses(&self) {
        self.shared.shards.iter().for_each(|s| s.clean_per_key_misses());
    }

    #[cfg(test)]
    fn clean_by_timeout(&self) {
        self.shared.shards.iter().for_each(|s| s.clean_by_timeout());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestBlock;

    impl Block for TestBlock {
        fn size_bytes(&self) -> usize {
            42
        }
    }

    fn is(got: Option<Arc<TestBlock>>, want: &Arc<TestBlock>) -> bool {
        got.is_some_and(|got| Arc::ptr_eq(&got, want))
    }

    #[test]
    fn cache() {
        // Multiplied by the square of the available CPUs, so the shards get a proper share.
        let cpus = crate::available_cpus();
        let size_max_bytes = 64 * 1024 * cpus * cpus;
        let c = Cache::new(move || size_max_bytes);
        assert_eq!(c.size_bytes(), 0);
        assert_eq!(c.size_max_bytes(), size_max_bytes);
        let offset = 1234;
        let part = 1;
        let k = Key { offset, part };
        let b = Arc::new(TestBlock);
        let block_size = b.size_bytes();
        // Put a single entry into cache
        c.try_put_block(k, Arc::clone(&b));
        assert_eq!(c.len(), 1);
        assert_eq!(c.size_bytes(), block_size);
        assert_eq!((c.requests(), c.misses()), (0, 0));
        // Obtain this entry from the cache
        assert!(is(c.get_block(k), &b));
        assert_eq!((c.requests(), c.misses()), (1, 0));
        // Obtain non-existing entry from the cache
        assert!(c.get_block(Key { offset: offset + 1, part: 0 }).is_none());
        assert_eq!((c.requests(), c.misses()), (2, 1));
        // Remove entries for the given part from the cache
        c.remove_blocks_for_part(part);
        assert_eq!(c.size_bytes(), 0);
        // Verify that the entry has been removed from the cache
        assert!(c.get_block(k).is_none());
        assert_eq!((c.requests(), c.misses()), (3, 2));
        let misses_before_caching = *MISSES_BEFORE_CACHING.get() as u64;
        for i in 0..misses_before_caching {
            // Store the missed entry. It shouldn't be stored because of the previous cache miss
            c.try_put_block(k, Arc::clone(&b));
            assert_eq!(c.size_bytes(), 0);
            assert!(c.get_block(k).is_none());
            assert_eq!((c.requests(), c.misses()), (4 + i, 3 + i));
        }
        // Store the entry again. Now it must be stored because of the second cache miss.
        c.try_put_block(k, Arc::clone(&b));
        assert_eq!(c.size_bytes(), block_size);
        assert!(is(c.get_block(k), &b));
        assert_eq!((c.requests(), c.misses()), (4 + misses_before_caching, 2 + misses_before_caching));

        // The entry shouldn't be deleted by cleaning, because it was recently accessed.
        c.clean_per_key_misses();
        c.clean_by_timeout();
        assert_eq!(c.size_bytes(), block_size);
    }

    #[test]
    fn cache_concurrent_access() {
        let c = Cache::new(|| 16 * 1024 * 1024);
        std::thread::scope(|s| {
            for worker in 0..5u64 {
                let c = &c;
                s.spawn(move || {
                    for i in 0..1000 {
                        let b = Arc::new(TestBlock);
                        // Go's parts are the ints `i`; part 0 here stands for the nil part.
                        let k = Key { offset: worker * 1000 + i, part: i + 1 };
                        c.try_put_block(k, Arc::clone(&b));
                        assert!(is(c.get_block(k), &b), "unexpected block obtained");
                        assert!(c.get_block(Key { part: 0, offset: 0 }).is_none());
                    }
                });
            }
        });
    }
}
