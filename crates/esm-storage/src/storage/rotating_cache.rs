//! A sharded cache for metric ids, which have been added to the index. Unused entries are evicted by rotation.
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use esm_runtime::clock;
use esm_util::atomicutil::CachePadded;
use esm_util::timeutil::add_jitter_to_duration;
use parking_lot::{Mutex, RwLock};

pub(super) const SHARDS_COUNT: usize = 16;

/// The number of consecutive metric ids stored in a single shard.
///
/// This is the size of the lowest-level bucket of `uint64set`, so the ids end up in one bucket instead of being spread
/// across multiple ones. This reduces the size of the cache and allows for faster access.
const SHARD_BUCKET_SIZE: u64 = 65536;

/// The number of independent locks for concurrent readers of a shard.
const STRIPES: usize = 8;

/// A set of entries.
pub(super) trait Generation: Default + Send + Sync + 'static {
    type Key: Copy;

    fn metric_id(key: Self::Key) -> u64;
    fn has(&self, key: Self::Key) -> bool;
    fn add(&mut self, key: Self::Key);
    /// Registers a request for `key`, which may be missing.
    fn touch(&mut self, _key: Self::Key) {}
    /// Returns true if there were no [`Self::add`] and [`Self::touch`] calls.
    fn is_untouched(&self) -> bool;
    /// Returns the number of entries, which must be copied in order to make `key` available without locks.
    fn sync_cost(&self, key: Self::Key) -> usize;
    /// Adds the entries of the older generation `curr`. It may skip the entries which are unlikely to be needed.
    fn merge(&mut self, curr: &Self);
    fn len(&self) -> usize;
    /// Returns the size of non-empty sets.
    fn size_bytes(&self) -> u64;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub size: u64,
    pub size_bytes: u64,
    pub syncs_count: u64,
    pub rotations_count: u64,
}

/// A rarely updated value, which is read by many threads without contention.
///
/// Every thread reads its own copy of the pointer, so CPU cores don't fight for the cache line with the lock.
struct ReadMostly<T> {
    stripes: [CachePadded<RwLock<Arc<T>>>; STRIPES],
}

impl<T> ReadMostly<T> {
    fn new(v: Arc<T>) -> Self {
        Self { stripes: std::array::from_fn(|_| CachePadded(RwLock::new(Arc::clone(&v)))) }
    }

    #[inline]
    fn read<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        static NEXT_THREAD: AtomicUsize = AtomicUsize::new(0);
        thread_local! {
            static STRIPE: Cell<usize> = Cell::new(NEXT_THREAD.fetch_add(1, Ordering::Relaxed));
        }
        f(&self.stripes[STRIPE.get() % STRIPES].0.read())
    }

    /// Readers may see the old value until the call returns.
    fn store(&self, v: &Arc<T>) {
        for stripe in &self.stripes {
            // Drop the old value outside the lock.
            let _old = std::mem::replace(&mut *stripe.0.write(), Arc::clone(v));
        }
    }
}

pub(super) struct Shard<G> {
    /// A copy of `curr` from `inner` for the fast path.
    published: ReadMostly<G>,
    inner: Mutex<ShardInner<G>>,
}

struct ShardInner<G> {
    curr: Arc<G>,
    /// The entries that used to be current before the rotation. They are dropped by the next rotation.
    prev: Arc<G>,
    /// The entries that either have been added recently or have been migrated from `prev`.
    next: G,
    /// The number of slow accesses to `next`, which is used for deciding when to merge it to `curr`.
    slow_hits: usize,
    syncs_count: u64,
    rotations_count: u64,
}

impl<G: Generation> Shard<G> {
    pub(super) fn new() -> Self {
        let curr = Arc::<G>::default();
        Self {
            published: ReadMostly::new(Arc::clone(&curr)),
            inner: Mutex::new(ShardInner {
                curr,
                prev: Arc::default(),
                next: G::default(),
                slow_hits: 0,
                syncs_count: 0,
                rotations_count: 0,
            }),
        }
    }

    #[inline]
    pub(super) fn has(&self, key: G::Key) -> bool {
        // Fast path. The majority of calls must go here.
        self.published.read(|curr| curr.has(key)) || self.has_slow(key)
    }

    fn has_slow(&self, key: G::Key) -> bool {
        let mut inner = self.inner.lock();
        // The entry may have been moved to curr by the time the lock is acquired.
        if inner.curr.has(key) {
            return true;
        }
        inner.next.touch(key);
        if !inner.next.has(key) {
            if !inner.prev.has(key) {
                return false;
            }
            // The entry is in prev but is still in use. Migrate it to next.
            inner.next.add(key);
        }
        inner.slow_hits += 1;
        if inner.slow_hits > (inner.curr.sync_cost(key) + inner.next.sync_cost(key)) / 2 {
            // It is cheaper to merge next into curr than to pay inter-cpu sync costs when accessing next.
            self.sync_locked(&mut inner);
            inner.slow_hits = 0;
        }
        true
    }

    pub(super) fn set(&self, key: G::Key) {
        self.inner.lock().next.add(key);
    }

    /// Merges `curr` and `next`, so the entries of `next` become available without locks.
    fn sync_locked(&self, inner: &mut ShardInner<G>) {
        if inner.next.is_untouched() {
            return;
        }
        let mut next = std::mem::take(&mut inner.next);
        next.merge(&inner.curr);
        inner.curr = Arc::new(next);
        self.published.store(&inner.curr);
        inner.syncs_count += 1;
    }

    #[cfg(test)]
    pub(super) fn sync(&self) {
        self.sync_locked(&mut self.inner.lock());
    }

    pub(super) fn rotate(&self) {
        let mut inner = self.inner.lock();
        let next = Arc::new(std::mem::take(&mut inner.next));
        inner.prev = std::mem::replace(&mut inner.curr, next);
        self.published.store(&inner.curr);
        inner.rotations_count += 1;
    }

    pub(super) fn stats(&self) -> CacheStats {
        let inner = self.inner.lock();
        let generations = [&*inner.curr, &*inner.prev, &inner.next];
        CacheStats {
            size: generations.iter().map(|g| g.len() as u64).sum(),
            size_bytes: generations.iter().map(|g| g.size_bytes()).sum(),
            syncs_count: inner.syncs_count,
            rotations_count: inner.rotations_count,
        }
    }
}

struct Schedule {
    next_rotation: i64,
    shard_idx: usize,
}

/// The cache. It is rotated by a background thread shared by all the caches until it is dropped.
pub(super) struct RotatingCache<G> {
    shards: [Shard<G>; SHARDS_COUNT],
    /// The interval in nanoseconds between two successive rotations. Every one rotates a single shard,
    /// in order to avoid slow access for all the shards at once.
    rotation_period: i64,
    schedule: Mutex<Schedule>,
}

impl<G: Generation> RotatingCache<G> {
    pub(super) fn new(rotation_period: Duration) -> Arc<Self> {
        let rotation_period = add_jitter_to_duration(rotation_period).as_nanos() as i64;
        let c = Arc::new(Self {
            shards: std::array::from_fn(|_| Shard::new()),
            rotation_period,
            schedule: Mutex::new(Schedule {
                next_rotation: clock::monotonic_nanos().saturating_add(rotation_period),
                shard_idx: 0,
            }),
        });
        register(Arc::downgrade(&c) as Weak<dyn Rotate>);
        c
    }

    #[inline]
    fn shard(&self, key: G::Key) -> &Shard<G> {
        &self.shards[(G::metric_id(key) / SHARD_BUCKET_SIZE) as usize % SHARDS_COUNT]
    }

    #[inline]
    pub(super) fn has(&self, key: G::Key) -> bool {
        self.shard(key).has(key)
    }

    pub(super) fn set(&self, key: G::Key) {
        self.shard(key).set(key);
    }

    pub(super) fn stats(&self) -> CacheStats {
        self.shards.iter().map(Shard::stats).fold(CacheStats::default(), |a, b| CacheStats {
            size: a.size + b.size,
            size_bytes: a.size_bytes + b.size_bytes,
            syncs_count: a.syncs_count + b.syncs_count,
            rotations_count: a.rotations_count + b.rotations_count,
        })
    }

    /// Returns the time it takes to rotate all the shards.
    pub(super) fn full_rotation_period(&self) -> Duration {
        Duration::from_nanos(self.rotation_period as u64) * SHARDS_COUNT as u32
    }
}

pub(super) trait Rotate: Send + Sync {
    /// Performs the rotations which are due, and returns the monotonic time of the next one.
    fn run_due_rotations(&self) -> i64;
}

impl<G: Generation> Rotate for RotatingCache<G> {
    fn run_due_rotations(&self) -> i64 {
        let now = clock::monotonic_nanos();
        let mut schedule = self.schedule.lock();
        while schedule.next_rotation <= now {
            self.shards[schedule.shard_idx].rotate();
            schedule.shard_idx = (schedule.shard_idx + 1) % SHARDS_COUNT;
            schedule.next_rotation += self.rotation_period;
        }
        schedule.next_rotation
    }
}

struct Registry {
    caches: Vec<Weak<dyn Rotate>>,
    is_rotator_running: bool,
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry { caches: Vec::new(), is_rotator_running: false });

/// Starts rotating the cache. There are a few caches per partition and all of them are idle most of the time,
/// so a single thread serves all of them.
fn register(cache: Weak<dyn Rotate>) {
    let mut registry = REGISTRY.lock();
    registry.caches.push(cache);
    if !registry.is_rotator_running {
        registry.is_rotator_running = true;
        std::thread::spawn(run_rotator);
    }
}

fn run_rotator() {
    /// It must be smaller than rotation periods, since new caches are noticed only after the sleep.
    const MAX_SLEEP: Duration = Duration::from_secs(10);
    loop {
        let mut registry = REGISTRY.lock();
        registry.caches.retain(|cache| cache.strong_count() > 0);
        if registry.caches.is_empty() {
            registry.is_rotator_running = false;
            return;
        }
        let caches: Vec<_> = registry.caches.iter().filter_map(Weak::upgrade).collect();
        drop(registry);
        let next = caches.iter().map(|cache| cache.run_due_rotations()).min().unwrap_or(i64::MAX);
        drop(caches);
        let wait = u64::try_from(next.saturating_sub(clock::monotonic_nanos())).unwrap_or(0);
        clock::sleep(Duration::from_nanos(wait).clamp(Duration::from_millis(1), MAX_SLEEP));
    }
}
