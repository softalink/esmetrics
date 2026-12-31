//! `lib/workingsetcache`: a cache for working set entries made of two fastcache generations.
//!
//! Entries which aren't accessed during the expire duration are evicted; recently accessed ones
//! survive it. See [`watchers`] for the background tasks.
#[cfg(test)]
mod tests;
mod watchers;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{RecvTimeoutError, Sender};
use esm_util::atomicutil::CachePadded;
use parking_lot::{Mutex, RwLock, RwLockReadGuard};

use crate::fastcache::{self, Stats};
use watchers::Schedule;

esm_runtime::flag!(pub PREV_CACHE_REMOVAL_PERCENT: f64, "prevCacheRemovalPercent", 0.1,
    "Items in the previous caches are removed when the percent of requests it serves becomes lower than this value. Higher values reduce memory usage at the cost of higher CPU usage. See also -cacheExpireDuration");
esm_runtime::flag!(pub CACHE_EXPIRE_DURATION: Duration, "cacheExpireDuration", Duration::from_secs(30 * 60),
    "Items are removed from in-memory caches after they aren't accessed for this duration. Lower values may reduce memory usage at the cost of higher CPU usage. See also -prevCacheRemovalPercent");

/// Both the current and the previous cache are in use.
pub const MODE_SPLIT: u32 = 0;
/// The current cache of doubled size is being populated.
pub const MODE_SWITCHING: u32 = 1;
/// Only the current cache is in use.
pub const MODE_WHOLE: u32 = 2;

/// The minimum miss rate of the current cache for saving the previous one in split mode.
const MIN_CURR_CACHE_SAVE_MISS_RATE: f64 = 0.8;

/// The number of independently locked copies of the generations, so readers on many cores don't
/// contend on a single lock.
const SHARDS: usize = 16;

#[derive(Clone)]
struct Generations {
    curr: Arc<fastcache::Cache>,
    prev: Arc<fastcache::Cache>,
}

/// The state which is modified under a lock.
#[derive(Default)]
struct History {
    cs_history: Stats,
    /// The stats of `prev` at the moment it was rotated from `curr`, for calculating its miss rate
    /// since then.
    prev_stats_at_rotation: Stats,
}

struct Shared {
    /// All the copies are equal. They are only written with `history` locked.
    generations: [CachePadded<RwLock<Generations>>; SHARDS],
    mode: AtomicU32,
    history: Mutex<History>,
    /// The `max_bytes` passed to `new` or `load`.
    max_bytes: usize,
    schedule: Mutex<Schedule>,
}

fn new_cache(max_bytes: usize) -> Arc<fastcache::Cache> {
    Arc::new(fastcache::Cache::new(max_bytes))
}

fn stats_of(c: &fastcache::Cache) -> Stats {
    let mut s = Stats::default();
    c.update_stats(&mut s);
    s
}

impl Shared {
    fn mode(&self) -> u32 {
        self.mode.load(Ordering::Acquire)
    }

    fn set_mode(&self, mode: u32) {
        self.mode.store(mode, Ordering::Release);
    }

    /// The generations for the key with hash `h`.
    #[inline]
    fn read(&self, h: u64) -> RwLockReadGuard<'_, Generations> {
        self.generations[(h >> 32) as usize % SHARDS].read()
    }

    fn snapshot(&self) -> Generations {
        self.generations[0].read().clone()
    }

    /// Atomically changes the generations. `history` must be locked.
    fn modify(&self, f: impl FnOnce(&mut Generations)) {
        let mut guards: Vec<_> = self.generations.iter().map(|g| g.write()).collect();
        let mut new = guards[0].clone();
        f(&mut new);
        for g in &mut guards {
            **g = new.clone();
        }
    }

    /// Updates the stats history before the rotation of `curr` and `prev`.
    fn update_history(&self, h: &mut History, prev: &fastcache::Cache, curr: Option<&fastcache::Cache>) {
        let cs_prev = stats_of(prev);
        let cs_curr = curr.map(stats_of).unwrap_or_default();
        let total = &mut h.cs_history;
        if self.mode() != MODE_WHOLE {
            total.get_calls += cs_curr.get_calls;
            total.set_calls += cs_curr.set_calls;
            total.collisions += cs_curr.collisions;
            total.corruptions += cs_curr.corruptions;
        }
        // `curr` replaces `prev` after the rotation, so subtract its misses: this way they are
        // taken into account only once by `update_stats`.
        total.misses = total.misses.wrapping_add(cs_prev.misses.wrapping_sub(cs_curr.misses));
        // The entries and sizes are calculated from the live caches.
    }

    /// Makes `curr` the previous cache and returns it to split or whole usage with the new `curr`.
    fn reset(&self) {
        let mut h = self.history.lock();
        let Generations { curr, prev } = self.snapshot();
        self.update_history(&mut h, &prev, Some(&curr));
        self.update_history(&mut h, &curr, None);

        // Non-split modes change the sizes of the caches, so restore them.
        if self.mode() != MODE_SPLIT {
            self.modify(|g| {
                g.prev = new_cache(self.max_bytes / 2);
                g.curr = new_cache(self.max_bytes / 2);
            });
            self.set_mode(MODE_SPLIT);
        }

        prev.reset();
        curr.reset();
        h.prev_stats_at_rotation.reset();
    }

    fn select_cache_to_save(&self, h: &History) -> (Arc<fastcache::Cache>, Stats, &'static str) {
        let Generations { curr, prev } = self.snapshot();
        let cs_curr = stats_of(&curr);
        if self.mode() != MODE_SPLIT {
            return (curr, cs_curr, "curr");
        }
        let cs_prev = stats_of(&prev);
        if cs_prev.entries_count == 0 || cs_prev.get_calls == 0 {
            return (curr, cs_curr, "curr");
        }
        let at_rotation = &h.prev_stats_at_rotation;
        let mut prev_miss_rate = 1.0;
        if cs_prev.get_calls > at_rotation.get_calls {
            let get_calls = cs_prev.get_calls - at_rotation.get_calls;
            let misses = cs_prev.misses.saturating_sub(at_rotation.misses);
            if misses < get_calls {
                prev_miss_rate = misses as f64 / get_calls as f64;
            }
        }
        // Prefer saving `prev` when most requests miss `curr`, but `prev` still serves them.
        if cs_curr.get_calls < 10
            || (cs_curr.misses as f64 / cs_curr.get_calls as f64 > MIN_CURR_CACHE_SAVE_MISS_RATE
                && prev_miss_rate < MIN_CURR_CACHE_SAVE_MISS_RATE)
        {
            return (prev, cs_prev, "prev");
        }
        (curr, cs_curr, "curr")
    }
}

/// The working set cache.
pub struct Cache {
    shared: Arc<Shared>,
    watcher: Mutex<Option<(Sender<()>, JoinHandle<()>)>>,
}

impl Cache {
    /// Creates a cache with the given capacity and `-cacheExpireDuration`.
    pub fn new(max_bytes: usize) -> Self {
        let curr = new_cache(max_bytes / 2);
        let prev = new_cache(max_bytes / 2);
        Self::start(Generations { curr, prev }, MODE_SPLIT, max_bytes)
    }

    /// Loads the cache saved at `file_path` and limits its size to `max_bytes`. A new cache is
    /// created if there is none or it is invalid; an invalid one is removed.
    pub fn load(file_path: impl AsRef<Path>, max_bytes: usize) -> Self {
        let file_path = file_path.as_ref();
        let path = file_path.display();
        if !file_path.exists() {
            esm_runtime::infof!("creating new cache at {path} with max size {max_bytes} bytes");
            return Self::new(max_bytes);
        }

        // Try loading the cache in whole mode.
        if let Ok(curr) = fastcache::Cache::load_from_file_max_bytes(file_path, max_bytes) {
            esm_runtime::infof!("loaded cache at {path} in modeWhole with maxSize {max_bytes} bytes");
            let generations = Generations { curr: Arc::new(curr), prev: new_cache(1024) };
            return Self::start(generations, MODE_WHOLE, max_bytes);
        }

        // Fall back to split mode.
        match fastcache::Cache::load_from_file_max_bytes(file_path, max_bytes / 2) {
            Ok(loaded) => {
                esm_runtime::infof!("loaded cache at {path} in modeSplit with maxSize {max_bytes} bytes");
                // Put the loaded cache into `prev`, in order to limit the growth of the cache for
                // the current period of time.
                let generations = Generations { curr: new_cache(max_bytes / 2), prev: Arc::new(loaded) };
                Self::start(generations, MODE_SPLIT, max_bytes)
            }
            Err(err) => {
                let msg = format!("{err:#}");
                if msg.contains("unexpected number of bucket chunks") {
                    esm_runtime::warnf!(
                        "{msg}; the most likely reason: changed the cache size via command-line flags or changed the number of available CPU cores during the last restart"
                    );
                } else {
                    esm_runtime::errorf!("invalid cache at {path}: {msg}");
                }
                remove_invalid_cache(file_path);
                esm_runtime::infof!("creating new cache at {path} with max size {max_bytes} bytes");
                Self::new(max_bytes)
            }
        }
    }

    fn start(generations: Generations, mode: u32, max_bytes: usize) -> Self {
        let history = History { prev_stats_at_rotation: stats_of(&generations.prev), ..History::default() };
        let shared = Arc::new(Shared {
            generations: std::array::from_fn(|_| CachePadded(RwLock::new(generations.clone()))),
            mode: AtomicU32::new(mode),
            history: Mutex::new(history),
            max_bytes,
            schedule: Mutex::new(Schedule::new(*CACHE_EXPIRE_DURATION.get(), *PREV_CACHE_REMOVAL_PERCENT.get())),
        });
        let (stop, stopped) = crossbeam_channel::bounded::<()>(0);
        let watched = Arc::clone(&shared);
        let handle = std::thread::spawn(move || watch(&watched, &stopped));
        Self { shared, watcher: Mutex::new(Some((stop, handle))) }
    }

    /// Saves the cache to `file_path`. Panics if it cannot be saved.
    pub fn must_save(&self, file_path: impl AsRef<Path>) {
        let path = file_path.as_ref().display();
        let start = esm_runtime::clock::now_nanos();
        let history = self.shared.history.lock();
        let (cache, cs, name) = self.shared.select_cache_to_save(&history);
        let concurrency = crate::available_cpus();
        esm_runtime::infof!("saving {name} cache to {path} by using {concurrency} concurrent workers");
        if let Err(err) = cache.save_to_file_concurrent(file_path.as_ref(), concurrency) {
            esm_runtime::panicf!("FATAL: cannot save cache to {path}: {err:#}");
        }
        esm_runtime::infof!(
            "cache has been successfully saved to {path} in {:.3} seconds; entriesCount: {}, sizeBytes: {}",
            (esm_runtime::clock::now_nanos() - start) as f64 / 1e9,
            cs.entries_count,
            cs.bytes_size
        );
    }

    /// Stops the background watcher and resets the cache. The cache cannot be used after it.
    pub fn stop(&self) {
        let Some((stop, handle)) = self.watcher.lock().take() else {
            return;
        };
        drop(stop);
        if handle.join().is_err() {
            esm_runtime::errorf!("BUG: the cache watcher panicked");
        }
        self.reset();
    }

    /// Removes all the entries.
    pub fn reset(&self) {
        self.shared.reset();
    }

    /// Returns the current mode: [`MODE_SPLIT`], [`MODE_SWITCHING`] or [`MODE_WHOLE`].
    pub fn mode(&self) -> u32 {
        self.shared.mode()
    }

    /// Adds the cache stats to `fcs`.
    pub fn update_stats(&self, fcs: &mut Stats) {
        let h = self.shared.history.lock();
        let Generations { curr, prev } = self.shared.snapshot();
        let (cs_prev, cs_curr) = (stats_of(&prev), stats_of(&curr));
        let total = &h.cs_history;

        fcs.get_calls += total.get_calls + cs_curr.get_calls;
        fcs.set_calls += total.set_calls + cs_curr.set_calls;
        fcs.collisions += total.collisions + cs_curr.collisions;
        fcs.corruptions += total.corruptions + cs_curr.corruptions;

        // In non-whole mode every miss of `curr` leads to a get call at `prev`, so only count the
        // misses of `prev`. It isn't used in whole mode.
        let live = if self.mode() == MODE_WHOLE { cs_curr.misses } else { cs_prev.misses };
        fcs.misses = fcs.misses.wrapping_add(total.misses.wrapping_add(live));

        // Both caches occupy memory.
        fcs.entries_count += cs_prev.entries_count + cs_curr.entries_count;
        fcs.bytes_size += cs_prev.bytes_size + cs_curr.bytes_size;
        fcs.max_bytes_size += cs_prev.max_bytes_size + cs_curr.max_bytes_size;
    }

    /// Appends the value of `key` to `dst`. Nothing is appended if it is missing.
    pub fn get(&self, dst: &mut Vec<u8>, key: &[u8]) {
        let start = dst.len();
        let h = fastcache::hash(key);
        let g = self.shared.read(h);
        g.curr.get_hashed(dst, key, h);
        if dst.len() > start || self.mode() == MODE_WHOLE {
            return;
        }
        g.prev.get_hashed(dst, key, h);
        if dst.len() > start {
            // Cache the found entry in the current cache.
            g.curr.set_hashed(key, &dst[start..], h);
        }
    }

    /// Reports whether the cache contains `key`.
    pub fn has(&self, key: &[u8]) -> bool {
        let h = fastcache::hash(key);
        let g = self.shared.read(h);
        if g.curr.has_hashed(key, h) {
            return true;
        }
        if self.mode() == MODE_WHOLE || !g.prev.has_hashed(key, h) {
            return false;
        }
        // Cache the found entry in the current cache.
        let mut value = Vec::new();
        g.prev.get_hashed(&mut value, key, h);
        g.curr.set_hashed(key, &value, h);
        true
    }

    /// Stores `(key, value)`.
    pub fn set(&self, key: &[u8], value: &[u8]) {
        let h = fastcache::hash(key);
        self.shared.read(h).curr.set_hashed(key, value, h);
    }

    /// Like [`Cache::get`] for values stored via [`Cache::set_big`].
    pub fn get_big(&self, dst: &mut Vec<u8>, key: &[u8]) {
        let start = dst.len();
        let h = fastcache::hash(key);
        let g = self.shared.read(h);
        g.curr.get_big_hashed(dst, key, h);
        if dst.len() > start || self.mode() == MODE_WHOLE {
            return;
        }
        g.prev.get_big_hashed(dst, key, h);
        if dst.len() > start {
            g.curr.set_big_hashed(key, &dst[start..], h);
        }
    }

    /// Stores `(key, value)` where the value may exceed 64KiB.
    pub fn set_big(&self, key: &[u8], value: &[u8]) {
        let h = fastcache::hash(key);
        self.shared.read(h).curr.set_big_hashed(key, value, h);
    }

    /// The current and the previous generation, for tests.
    #[doc(hidden)]
    pub fn generations(&self) -> (Arc<fastcache::Cache>, Arc<fastcache::Cache>) {
        let Generations { curr, prev } = self.shared.snapshot();
        (curr, prev)
    }

    /// Runs the background tasks which are due and waits for the ones being run. It lets tests
    /// with a fake clock observe the results deterministically.
    #[doc(hidden)]
    pub fn run_due_tasks(&self) {
        self.shared.run_due_tasks();
    }
}

impl Drop for Cache {
    fn drop(&mut self) {
        self.stop();
    }
}

fn remove_invalid_cache(path: &Path) {
    let res = if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
    if let Err(err) = res {
        esm_runtime::panicf!("FATAL: cannot remove {}: {err}", path.display());
    }
}

fn watch(shared: &Shared, stopped: &crossbeam_channel::Receiver<()>) {
    loop {
        let next = shared.run_due_tasks();
        let wait = u64::try_from(next - esm_runtime::clock::now_nanos()).unwrap_or(0);
        let wait = Duration::from_nanos(wait).clamp(Duration::from_millis(10), Duration::from_secs(2));
        if stopped.recv_timeout(wait) != Err(RecvTimeoutError::Timeout) {
            return;
        }
    }
}
