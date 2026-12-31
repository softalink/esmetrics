//! Results of requests to the tracker.
use std::sync::atomic::Ordering::Relaxed;

use super::StatItem;

/// Statistics for the tracked metrics.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatsResult {
    pub collected_since_ts: u64,
    pub total_records: u64,
    pub max_size_bytes: u64,
    pub current_size_bytes: u64,
    pub records: Vec<StatRecord>,
}

/// Statistics for the given metric name, which may be invalid UTF-8.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatRecord {
    pub metric_name: Vec<u8>,
    pub requests_count: u64,
    pub last_request_ts: u64,
}

impl StatRecord {
    pub(super) fn new(metric_name: &[u8], item: &StatItem) -> Self {
        Self {
            metric_name: metric_name.to_vec(),
            requests_count: item.requests_count.load(Relaxed),
            last_request_ts: item.last_request_ts.load(Relaxed),
        }
    }
}

impl StatsResult {
    pub(super) fn sort_by_metric_name(&mut self) {
        self.records.sort_by(|a, b| a.metric_name.cmp(&b.metric_name));
    }

    /// Merges duplicate records by metric name.
    ///
    /// It is usual case for global tenant request at cluster version.
    pub fn deduplicate_merge_records(&mut self) {
        self.sort_by_metric_name();
        self.records.dedup_by(|next, prev| {
            let is_duplicate = next.metric_name == prev.metric_name;
            if is_duplicate {
                prev.requests_count = prev.requests_count.wrapping_add(next.requests_count);
                prev.last_request_ts = prev.last_request_ts.max(next.last_request_ts);
            }
            is_duplicate
        });
    }

    /// Sorts records by requests count and metric name.
    pub fn sort(&mut self) {
        self.records.sort_by(|a, b| (a.requests_count, &a.metric_name).cmp(&(b.requests_count, &b.metric_name)));
    }

    /// Adds records from `src`. The sums overflow for the values of a broken node, as in Go.
    pub fn merge(&mut self, src: &StatsResult) {
        self.collected_since_ts = self.collected_since_ts.max(src.collected_since_ts);
        self.total_records = self.total_records.wrapping_add(src.total_records);
        self.current_size_bytes = self.current_size_bytes.wrapping_add(src.current_size_bytes);
        self.max_size_bytes = self.max_size_bytes.wrapping_add(src.max_size_bytes);

        let needs_dedup = !self.records.is_empty() && !src.records.is_empty();
        self.records.extend_from_slice(&src.records);
        if needs_dedup {
            self.deduplicate_merge_records();
        }
    }
}
