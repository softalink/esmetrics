//! `lib/atomicutil`: helpers protected from false sharing.
use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use parking_lot::RwLock;

/// The size of a CPU cache line, including the adjacent-line prefetch.
pub const CACHE_LINE_SIZE: usize = 128;

/// A value padded to its own cache lines.
#[derive(Debug, Default)]
#[repr(align(128))]
pub struct CachePadded<T>(pub T);

impl<T> Deref for CachePadded<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T> DerefMut for CachePadded<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

/// An `AtomicU64` protected from false sharing.
pub type Uint64 = CachePadded<AtomicU64>;

type Init<T> = Box<dyn Fn(&mut T) + Send + Sync>;

/// Thread-safe access to per-worker items with automatic growth.
///
/// A replacement for `[T; workers]` when the number of workers isn't known beforehand.
pub struct Slice<T> {
    init: Option<Init<T>>,
    items: RwLock<Vec<Arc<CachePadded<T>>>>,
}

impl<T: Default> Default for Slice<T> {
    fn default() -> Self {
        Self { init: None, items: RwLock::new(Vec::new()) }
    }
}

impl<T: Default> Slice<T> {
    /// Creates a slice which calls `init` for every created item.
    pub fn with_init(init: impl Fn(&mut T) + Send + Sync + 'static) -> Self {
        Self { init: Some(Box::new(init)), items: RwLock::new(Vec::new()) }
    }

    /// Returns the item for `worker_id`, creating it (and all the preceding ones) on first access.
    ///
    /// Workers should keep the returned handle instead of calling `get` per processed item.
    pub fn get(&self, worker_id: usize) -> Arc<CachePadded<T>> {
        if let Some(item) = self.items.read().get(worker_id) {
            return Arc::clone(item);
        }
        let mut items = self.items.write();
        while items.len() <= worker_id {
            let mut x = T::default();
            if let Some(init) = &self.init {
                init(&mut x);
            }
            items.push(Arc::new(CachePadded(x)));
        }
        Arc::clone(&items[worker_id])
    }

    /// Returns all the items; the length equals `max(worker_id) + 1` passed to [`Slice::get`].
    pub fn all(&self) -> Vec<Arc<CachePadded<T>>> {
        self.items.read().clone()
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;

    use parking_lot::Mutex;

    use super::Slice;

    const WORKERS: usize = 10;
    const LOOPS: usize = 100;

    fn run(s: &Slice<Mutex<String>>, prefix: &str) {
        assert_eq!(s.all().len(), 0);
        std::thread::scope(|scope| {
            for worker_id in 0..WORKERS {
                scope.spawn(move || {
                    for i in 0..LOOPS {
                        let bb = s.get(worker_id);
                        writeln!(bb.lock(), "item {i} at worker {worker_id}").unwrap();
                    }
                });
            }
        });
        let bbs = s.all();
        assert_eq!(bbs.len(), WORKERS);
        for (worker_id, bb) in bbs.iter().enumerate() {
            let mut expected = prefix.to_owned();
            for i in 0..LOOPS {
                writeln!(expected, "item {i} at worker {worker_id}").unwrap();
            }
            assert_eq!(*bb.lock(), expected, "worker {worker_id}");
        }
    }

    #[test]
    fn slice_no_init() {
        run(&Slice::default(), "");
    }

    #[test]
    fn slice_init() {
        const PREFIX: &str = "foobar_prefix: ";
        run(&Slice::with_init(|bb: &mut Mutex<String>| bb.get_mut().push_str(PREFIX)), PREFIX);
    }
}
