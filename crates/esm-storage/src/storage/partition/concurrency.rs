//! Limits on the number of concurrent merges over all the partitions.
use std::sync::LazyLock;

use esm_runtime::cgroup;
use parking_lot::{Condvar, Mutex};

pub(super) struct Semaphore {
    pub(super) capacity: usize,
    free: Mutex<usize>,
    released: Condvar,
}

pub(super) struct Permit<'a>(&'a Semaphore);

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        *self.0.free.lock() += 1;
        self.0.released.notify_one();
    }
}

impl Semaphore {
    fn new(capacity: usize) -> Self {
        Self { capacity, free: Mutex::new(capacity), released: Condvar::new() }
    }

    pub(super) fn acquire(&self) -> Permit<'_> {
        let mut free = self.free.lock();
        while *free == 0 {
            self.released.wait(&mut free);
        }
        *free -= 1;
        Permit(self)
    }
}

/// The concurrency for processing in-memory parts equals to the number of CPU cores,
/// since these operations are CPU-bound.
pub(super) static INMEMORY_PARTS: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(cgroup::available_cpus()));

/// Allow at least 4 concurrent workers for file-based parts on systems with less than 4 CPU cores
/// in order to be able to make smaller part merges when bigger part merges are in progress.
pub(super) static SMALL_PARTS: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(cgroup::available_cpus().max(4)));

/// See [`SMALL_PARTS`].
pub(super) static BIG_PARTS: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(cgroup::available_cpus().max(4)));

/// Calls `f` for every item in parallel within the limits of `semaphore`. The order of results is arbitrary.
pub(super) fn run_concurrently<T: Send, R: Send>(
    mut items: Vec<T>,
    semaphore: &Semaphore,
    f: impl Fn(T) -> R + Sync,
) -> Vec<R> {
    let Some(last) = items.pop() else {
        return Vec::new();
    };
    let results = Mutex::new(Vec::with_capacity(items.len() + 1));
    let run = |item, permit: Permit<'_>| {
        let result = f(item);
        drop(permit);
        results.lock().push(result);
    };
    let run = &run;
    std::thread::scope(|s| {
        for item in items {
            let permit = semaphore.acquire();
            s.spawn(move || run(item, permit));
        }
        // There is no need in a separate thread for the last item.
        run(last, semaphore.acquire());
    });
    results.into_inner()
}
