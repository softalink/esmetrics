//! `lib/lrucache`: a size-limited LRU cache for data retrieval paths (thousands of requests per
//! second, not millions). Entries not accessed for 3 minutes are evicted too.
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use esm_util::fasttime;
use esm_util::timeutil::add_jitter_to_duration;
use esm_util::uint64set;
use parking_lot::Mutex;

use crate::last_access::AccessHeap;
use crate::periodic::Periodic;

/// An item which may be cached.
pub trait Entry: Send + Sync + 'static {
    /// The approximate size of the entry in bytes.
    fn size_bytes(&self) -> u64;
}

impl Entry for uint64set::Set {
    fn size_bytes(&self) -> u64 {
        self.size_bytes()
    }
}

struct Item<E> {
    key: Arc<[u8]>,
    entry: Arc<E>,
    /// The key and entry size at insertion.
    size: u64,
}

struct Inner<E> {
    /// Maps a key to its id in `lah`.
    m: HashMap<Arc<[u8]>, usize>,
    /// The heap for removing the least recently used entries.
    lah: AccessHeap<Item<E>>,
}

impl<E> Default for Inner<E> {
    fn default() -> Self {
        Self { m: HashMap::new(), lah: AccessHeap::default() }
    }
}

struct Shared<E> {
    resets: AtomicU64,
    requests: AtomicU64,
    misses: AtomicU64,
    size_bytes: AtomicU64,
    get_max_size_bytes: Box<dyn Fn() -> u64 + Send + Sync>,
    inner: Mutex<Inner<E>>,
}

impl<E: Entry> Shared<E> {
    fn remove_least_recently_accessed(&self, inner: &mut Inner<E>, id: usize) {
        let item = inner.lah.remove(id);
        self.size_bytes.fetch_sub(item.size, Ordering::Relaxed);
        inner.m.remove(&item.key);
    }

    fn clean_by_timeout(&self) {
        // Three minutes should be enough for repeated queries.
        let deadline = fasttime::unix_timestamp().saturating_sub(3 * 60);
        let mut inner = self.inner.lock();
        while let Some((id, last_access_time)) = inner.lah.peek() {
            if deadline < last_access_time {
                break;
            }
            self.remove_least_recently_accessed(&mut inner, id);
        }
    }
}

/// The LRU cache.
pub struct Cache<E: Entry> {
    shared: Arc<Shared<E>>,
    _cleaner: Periodic,
}

impl<E: Entry> Cache<E> {
    /// Creates a cache limited by the size returned by `get_max_size_bytes`.
    pub fn new(get_max_size_bytes: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
        let shared = Arc::new(Shared {
            resets: AtomicU64::new(0),
            requests: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            size_bytes: AtomicU64::new(0),
            get_max_size_bytes: Box::new(get_max_size_bytes),
            inner: Mutex::default(),
        });
        let cleaned = Arc::clone(&shared);
        let period = add_jitter_to_duration(Duration::from_secs(53));
        let cleaner = Periodic::spawn([period], move |_| cleaned.clean_by_timeout());
        Self { shared, _cleaner: cleaner }
    }

    /// Stops the background cleaner. It is also done on drop.
    pub fn must_stop(self) {}

    /// Removes all the entries.
    pub fn reset(&self) {
        self.shared.resets.fetch_add(1, Ordering::Relaxed);
        let mut inner = self.shared.inner.lock();
        *inner = Inner::default();
        self.shared.size_bytes.store(0, Ordering::Relaxed);
    }

    /// Returns the entry for `k`.
    pub fn get_entry(&self, k: impl AsRef<[u8]>) -> Option<Arc<E>> {
        self.shared.requests.fetch_add(1, Ordering::Relaxed);
        let mut inner = self.shared.inner.lock();
        let Some(&id) = inner.m.get(k.as_ref()) else {
            self.shared.misses.fetch_add(1, Ordering::Relaxed);
            return None;
        };
        Some(Arc::clone(&inner.lah.touch(id, fasttime::unix_timestamp()).entry))
    }

    /// Puts `e` under `k`, unless the key is already registered.
    pub fn put_entry(&self, k: impl AsRef<[u8]>, e: Arc<E>) {
        let k = k.as_ref();
        let shared = &*self.shared;
        let mut inner = shared.inner.lock();
        if inner.m.contains_key(k) {
            return;
        }
        let key: Arc<[u8]> = Arc::from(k);
        let size = k.len() as u64 + e.size_bytes();
        let id = inner.lah.push(fasttime::unix_timestamp(), Item { key: Arc::clone(&key), entry: e, size });
        inner.m.insert(key, id);
        shared.size_bytes.fetch_add(size, Ordering::Relaxed);
        let max_size_bytes = (shared.get_max_size_bytes)();
        while self.size_bytes() > max_size_bytes {
            let Some((id, _)) = inner.lah.peek() else {
                break;
            };
            shared.remove_least_recently_accessed(&mut inner, id);
        }
    }

    /// Removes the entries which weren't accessed for the last 3 minutes.
    #[cfg(test)]
    fn clean_by_timeout(&self) {
        self.shared.clean_by_timeout();
    }

    /// Returns the number of entries.
    pub fn len(&self) -> usize {
        self.shared.inner.lock().m.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns an approximate size of all the entries in bytes.
    pub fn size_bytes(&self) -> u64 {
        self.shared.size_bytes.load(Ordering::Relaxed)
    }

    /// Returns the maximum allowed size in bytes.
    pub fn size_max_bytes(&self) -> u64 {
        (self.shared.get_max_size_bytes)()
    }

    pub fn requests(&self) -> u64 {
        self.shared.requests.load(Ordering::Relaxed)
    }

    pub fn misses(&self) -> u64 {
        self.shared.misses.load(Ordering::Relaxed)
    }

    pub fn resets(&self) -> u64 {
        self.shared.resets.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestEntry;

    impl Entry for TestEntry {
        fn size_bytes(&self) -> u64 {
            42
        }
    }

    fn is(got: Option<Arc<TestEntry>>, want: &Arc<TestEntry>) -> bool {
        got.is_some_and(|got| Arc::ptr_eq(&got, want))
    }

    #[test]
    fn cache() {
        // Multiplied by the square of the available CPUs, as in Go.
        let cpus = crate::available_cpus() as u64;
        let size_max_bytes = 64 * 1024 * cpus * cpus;
        let c = Cache::new(move || size_max_bytes);
        assert_eq!(c.size_bytes(), 0);
        assert_eq!(c.size_max_bytes(), size_max_bytes);
        assert_eq!(c.resets(), 0);
        let k = "foobar";
        let e = Arc::new(TestEntry);
        let key_entry_size = k.len() as u64 + e.size_bytes();
        // Put a single entry into cache
        c.put_entry(k, Arc::clone(&e));
        assert_eq!(c.len(), 1);
        assert_eq!(c.size_bytes(), key_entry_size);
        assert_eq!((c.requests(), c.misses(), c.resets()), (0, 0, 0));
        // Obtain this entry from the cache
        assert!(is(c.get_entry(k), &e));
        assert_eq!((c.requests(), c.misses(), c.resets()), (1, 0, 0));
        // Obtain non-existing entry from the cache
        assert!(c.get_entry("non-existing-key").is_none());
        assert_eq!((c.requests(), c.misses(), c.resets()), (2, 1, 0));
        // Store the entry again.
        c.put_entry(k, Arc::clone(&e));
        assert_eq!(c.size_bytes(), key_entry_size);
        assert!(is(c.get_entry(k), &e));
        assert_eq!((c.requests(), c.misses(), c.resets()), (3, 1, 0));

        // The entry shouldn't be deleted, because it was recently accessed.
        c.clean_by_timeout();
        assert_eq!(c.size_bytes(), key_entry_size);

        // Reset cache.
        c.reset();
        assert_eq!(c.size_max_bytes(), size_max_bytes);
        assert_eq!(c.size_bytes(), 0);
        assert_eq!((c.requests(), c.misses(), c.resets()), (3, 1, 1));
    }

    #[test]
    fn cache_concurrent_access() {
        let c = Cache::new(|| 16 * 1024 * 1024);
        std::thread::scope(|s| {
            for worker in 0..5 {
                let c = &c;
                s.spawn(move || {
                    for i in 0..1000 {
                        let e = Arc::new(TestEntry);
                        let k = format!("key_{worker}_{i}");
                        c.put_entry(&k, Arc::clone(&e));
                        assert!(is(c.get_entry(&k), &e), "unexpected entry obtained");
                        assert!(c.get_entry("non-existing-key").is_none());
                    }
                });
            }
        });
    }
}
