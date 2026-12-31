use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{RecvTimeoutError, Sender};
use parking_lot::RwLock;

use super::filter::Filter;

struct Window {
    current_items: AtomicU64,
    f: Filter,
}

impl Window {
    fn new(max_items: usize) -> Arc<Self> {
        Arc::new(Self { current_items: AtomicU64::new(0), f: Filter::new(max_items) })
    }

    fn add(&self, h: u64) -> bool {
        if self.current_items.load(Ordering::Relaxed) >= self.f.max_items as u64 {
            return self.f.has(h);
        }
        if self.f.add(h) {
            self.current_items.fetch_add(1, Ordering::Relaxed);
        }
        true
    }
}

/// Limits the number of unique items added during a refresh interval.
pub struct Limiter {
    max_items: usize,
    v: Arc<RwLock<Arc<Window>>>,
    refresher: Option<(Sender<()>, JoinHandle<()>)>,
}

impl Limiter {
    /// Creates a limiter for up to `max_items` unique items per `refresh_interval`.
    pub fn new(max_items: usize, refresh_interval: Duration) -> Self {
        let v = Arc::new(RwLock::new(Window::new(max_items)));
        let (stop, stopped) = crossbeam_channel::bounded::<()>(0);
        let v_refresh = Arc::clone(&v);
        let handle = std::thread::spawn(move || {
            while stopped.recv_timeout(refresh_interval) == Err(RecvTimeoutError::Timeout) {
                let window = Window::new(max_items);
                *v_refresh.write() = window;
            }
        });
        Self { max_items, v, refresher: Some((stop, handle)) }
    }

    /// Stops the limiter. It is also done on drop.
    pub fn must_stop(self) {}

    pub fn max_items(&self) -> usize {
        self.max_items
    }

    /// Returns the current number of items registered in the limiter.
    pub fn current_items(&self) -> usize {
        self.v.read().current_items.load(Ordering::Relaxed) as usize
    }

    /// Returns true if `h` is added or already exists, false if the limiter is full.
    pub fn add(&self, h: u64) -> bool {
        self.v.read().add(h)
    }
}

impl Drop for Limiter {
    fn drop(&mut self) {
        if let Some((stop, handle)) = self.refresher.take() {
            drop(stop);
            if handle.join().is_err() {
                esm_runtime::errorf!("BUG: the limiter refresher panicked");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::time::{Duration, Instant};

    use super::Limiter;
    use crate::go_rand::GoRand;

    fn check_limiter(max_items: usize) {
        let mut r = GoRand::new(0);
        let l = Limiter::new(max_items, Duration::from_secs(3600));
        assert_eq!(l.max_items(), max_items);
        let mut items = HashSet::with_capacity(max_items);

        // Populate the l with new items.
        for i in 0..max_items {
            let h = r.uint64();
            assert!(l.add(h), "cannot add item {h} on iteration {i} out of {max_items}");
            items.insert(h);
        }

        // Verify that already registered items can be added.
        for &h in &items {
            assert!(l.add(h), "cannot add already existing item {h} out of {max_items}");
        }

        // Verify that new items are rejected with high probability.
        let mut false_additions = 0;
        for _ in 0..max_items {
            if l.add(r.uint64()) {
                false_additions += 1;
            }
        }
        let p = f64::from(false_additions) / max_items as f64;
        assert!(p <= 0.003, "too big false additions share={p:.5}: {false_additions} out of {max_items}");
    }

    #[test]
    fn limiter() {
        for max_items in [1, 10, 100, 1000, 10_000, 100_000, 1_000_000] {
            check_limiter(max_items);
        }
    }

    #[test]
    fn limiter_concurrent() {
        let max_items = 10000;
        let l = Limiter::new(max_items, Duration::from_secs(3600));
        let start = Instant::now();
        std::thread::scope(|s| {
            for _ in 0..3 {
                s.spawn(|| {
                    assert_eq!(l.max_items(), max_items);
                    let mut r = GoRand::new(0);
                    for _ in 0..max_items {
                        // Less than max_items may be added due to the (expected) race in Filter::add.
                        l.add(r.uint64());
                    }
                    let mut false_additions = 0;
                    for _ in 0..max_items {
                        if l.add(r.uint64()) {
                            false_additions += 1;
                        }
                    }
                    let p = f64::from(false_additions) / max_items as f64;
                    assert!(p <= 0.0035, "too big false additions share={p:.5}: {false_additions} out of {max_items}");
                });
            }
        });
        assert!(start.elapsed() < Duration::from_secs(5), "timeout!");
    }
}
