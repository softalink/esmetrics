//! The cache for (date, metric id) entries, which are registered in the per-day index.
use std::sync::Arc;
use std::time::Duration;

use esm_util::uint64set::Set;

use super::rotating_cache::{CacheStats, Generation, Rotate, RotatingCache};

/// Metric ids by date. The number of dates is small, so they are stored in a sorted list.
#[derive(Default)]
struct DateMetricIds(Vec<(u64, Arc<Set>)>);

impl DateMetricIds {
    #[inline]
    fn index(&self, date: u64) -> Result<usize, usize> {
        // The most of requests are for the last date.
        match self.0.last() {
            Some(&(last_date, _)) if last_date == date => Ok(self.0.len() - 1),
            _ => self.0.binary_search_by_key(&date, |&(date, _)| date),
        }
    }

    #[inline]
    fn get(&self, date: u64) -> Option<&Set> {
        self.index(date).ok().map(|i| &*self.0[i].1)
    }

    fn get_or_create(&mut self, date: u64) -> &mut Arc<Set> {
        let i = self.index(date).unwrap_or_else(|i| {
            self.0.insert(i, (date, Arc::default()));
            i
        });
        &mut self.0[i].1
    }
}

impl Generation for DateMetricIds {
    /// Date and metric id.
    type Key = (u64, u64);

    #[inline]
    fn metric_id((_, metric_id): (u64, u64)) -> u64 {
        metric_id
    }
    #[inline]
    fn has(&self, (date, metric_id): (u64, u64)) -> bool {
        self.get(date).is_some_and(|metric_ids| metric_ids.has(metric_id))
    }
    fn add(&mut self, (date, metric_id): (u64, u64)) {
        Arc::make_mut(self.get_or_create(date)).add(metric_id);
    }
    fn touch(&mut self, (date, _): (u64, u64)) {
        // The requested dates are kept by merge().
        self.get_or_create(date);
    }
    fn is_untouched(&self) -> bool {
        self.0.is_empty()
    }
    fn sync_cost(&self, (date, _): (u64, u64)) -> usize {
        self.get(date).map_or(0, Set::len)
    }

    /// Keeps only the dates from `self` and the last two dates from `curr`.
    fn merge(&mut self, curr: &Self) {
        const MAX_UNUSED_DATES: usize = 2;
        let first_kept = curr.0.len().saturating_sub(MAX_UNUSED_DATES);
        let is_small = self.0.len() + curr.0.iter().filter(|&&(date, _)| self.index(date).is_err()).count() <= 2;
        for (i, (date, metric_ids)) in curr.0.iter().enumerate() {
            match self.index(*date) {
                Ok(j) => Arc::make_mut(&mut self.0[j].1).union(metric_ids),
                Err(j) if i >= first_kept || is_small => self.0.insert(j, (*date, Arc::clone(metric_ids))),
                Err(_) => {}
            }
        }
    }
    fn len(&self) -> usize {
        self.0.iter().map(|(_, metric_ids)| metric_ids.len()).sum()
    }
    fn size_bytes(&self) -> u64 {
        // Empty sets still occupy a few bytes. Ignore them.
        self.0
            .iter()
            .filter(|(_, metric_ids)| !metric_ids.is_empty())
            .map(|(_, metric_ids)| metric_ids.size_bytes())
            .sum()
    }
}

/// Stores (date, metric id) entries that have been added to the index. It is used during data ingestion
/// to decide whether a new entry needs to be added to the per-day index.
///
/// The cache avoids synchronization on the read path if possible to reduce contention.
/// Entries, which aren't requested, are eventually removed.
pub struct DateMetricIdCache(Arc<RotatingCache<DateMetricIds>>);

impl DateMetricIdCache {
    #[expect(clippy::new_without_default, reason = "it is registered in the background thread")]
    pub fn new() -> Self {
        Self(RotatingCache::new(Duration::from_secs(3600)))
    }

    #[inline]
    pub fn has(&self, date: u64, metric_id: u64) -> bool {
        self.0.has((date, metric_id))
    }

    pub fn set(&self, date: u64, metric_id: u64) {
        self.0.set((date, metric_id));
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
mod tests;
