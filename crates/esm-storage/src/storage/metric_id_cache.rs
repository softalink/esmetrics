//! The cache for metric ids, which are registered in the global index.
use std::sync::Arc;
use std::time::Duration;

use esm_util::uint64set::Set;

use super::rotating_cache::{CacheStats, Generation, Rotate, RotatingCache};

impl Generation for Set {
    type Key = u64;

    #[inline]
    fn metric_id(metric_id: u64) -> u64 {
        metric_id
    }
    #[inline]
    fn has(&self, metric_id: u64) -> bool {
        self.has(metric_id)
    }
    fn add(&mut self, metric_id: u64) {
        self.add(metric_id);
    }
    fn is_untouched(&self) -> bool {
        self.is_empty()
    }
    fn sync_cost(&self, _metric_id: u64) -> usize {
        self.len()
    }
    fn merge(&mut self, curr: &Self) {
        self.union(curr);
    }
    fn len(&self) -> usize {
        self.len()
    }
    fn size_bytes(&self) -> u64 {
        // An empty set still occupies a few bytes. Ignore them.
        if self.is_empty() { 0 } else { self.size_bytes() }
    }
}

/// Stores metric ids that have been added to the index. It is used during data ingestion to decide
/// whether a new entry needs to be added to the global index.
///
/// The cache avoids synchronization on the read path if possible to reduce contention.
/// Entries, which aren't requested, are eventually removed.
pub struct MetricIdCache(Arc<RotatingCache<Set>>);

impl MetricIdCache {
    #[expect(clippy::new_without_default, reason = "it is registered in the background thread")]
    pub fn new() -> Self {
        Self(RotatingCache::new(Duration::from_secs(60)))
    }

    #[inline]
    pub fn has(&self, metric_id: u64) -> bool {
        self.0.has(metric_id)
    }

    pub fn set(&self, metric_id: u64) {
        self.0.set(metric_id);
    }

    pub fn stats(&self) -> CacheStats {
        self.0.stats()
    }

    #[doc(hidden)]
    pub fn full_rotation_period(&self) -> Duration {
        self.0.full_rotation_period()
    }

    /// Performs the rotations which are due without waiting for the background thread. It is needed in tests.
    #[doc(hidden)]
    pub fn run_due_rotations(&self) {
        self.0.run_due_rotations();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use esm_runtime::clock;

    use super::*;

    #[test]
    fn metric_id_cache_set_has() {
        let c = MetricIdCache::new();
        let metric_id_min = clock::now_nanos() as u64;
        for i in 0..1_000_000 {
            c.set(metric_id_min + i);
        }
        for i in 0..1_000_000 {
            assert!(c.has(metric_id_min + i), "metricID not found: {}", metric_id_min + i);
        }
    }

    #[test]
    fn metric_id_cache_set_has_concurrent() {
        const CONCURRENCY: usize = 1000;
        let c = MetricIdCache::new();
        let (write_tx, write_rx) = crossbeam_channel::bounded::<u64>(CONCURRENCY);
        let (read_tx, read_rx) = crossbeam_channel::bounded::<u64>(CONCURRENCY);
        let missing = Mutex::new(Vec::new());
        std::thread::scope(|s| {
            for _ in 0..CONCURRENCY {
                let (write_rx, read_tx) = (write_rx.clone(), read_tx.clone());
                let (c, read_rx, missing) = (&c, read_rx.clone(), &missing);
                s.spawn(move || {
                    for metric_id in write_rx {
                        c.set(metric_id);
                        read_tx.send(metric_id).unwrap();
                    }
                });
                s.spawn(move || {
                    let ids = read_rx.iter().filter(|&metric_id| !c.has(metric_id));
                    let ids: Vec<_> = ids.collect();
                    missing.lock().unwrap().extend(ids);
                });
            }
            drop(read_tx);
            let metric_id_min = clock::now_nanos() as u64;
            (0..1_000_000).for_each(|i| write_tx.send(metric_id_min + i).unwrap());
            drop(write_tx);
        });
        assert_eq!(missing.into_inner().unwrap(), [0_u64; 0], "metricIDs not found");
    }
}
