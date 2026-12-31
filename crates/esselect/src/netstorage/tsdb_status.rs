//! `mergeTSDBStatuses`
use std::collections::HashMap;

use esm_storage::storage::index_db::{TopHeapEntry, TsdbStatus};
use esm_storage::storage::metricnamestats::StatRecord;

type Counts = HashMap<Vec<u8>, u64>;

/// Merges the statuses of the nodes and leaves `top_n` entries in every list.
pub(super) fn merge_tsdb_statuses(statuses: Vec<TsdbStatus>, top_n: usize) -> TsdbStatus {
    let mut total_series = 0u64;
    let mut total_label_value_pairs = 0u64;
    let mut by_metric_name = Counts::new();
    let mut by_label_name = Counts::new();
    let mut by_focus_label_value = Counts::new();
    let mut by_label_value_pair = Counts::new();
    let mut label_values = Counts::new();
    let mut query_stats: HashMap<Vec<u8>, StatRecord> = HashMap::new();
    let add = |counts: &mut Counts, entries: Vec<TopHeapEntry>| {
        for e in entries {
            let count = counts.entry(e.name).or_default();
            *count = count.wrapping_add(e.count);
        }
    };
    for st in statuses {
        total_series = total_series.wrapping_add(st.total_series);
        total_label_value_pairs = total_label_value_pairs.wrapping_add(st.total_label_value_pairs);
        add(&mut by_metric_name, st.series_count_by_metric_name);
        add(&mut by_label_name, st.series_count_by_label_name);
        add(&mut by_focus_label_value, st.series_count_by_focus_label_value);
        add(&mut by_label_value_pair, st.series_count_by_label_value_pair);
        for e in st.label_value_count_by_label_name {
            // The same label values may exist in multiple vmstorage nodes.
            // So select the maximum label values count in order to get the value close to reality.
            let count = label_values.entry(e.name).or_default();
            *count = e.count.max(*count);
        }
        for r in st.series_query_stats_by_metric_name {
            match query_stats.get_mut(&r.metric_name) {
                Some(sum) => {
                    sum.requests_count = sum.requests_count.wrapping_add(r.requests_count);
                    sum.last_request_ts = sum.last_request_ts.max(r.last_request_ts);
                }
                None => {
                    query_stats.insert(r.metric_name.clone(), r);
                }
            }
        }
    }
    let top = |counts: Counts| to_top_heap_entries(counts, top_n);
    TsdbStatus {
        total_series,
        total_label_value_pairs,
        series_count_by_metric_name: top(by_metric_name),
        series_count_by_label_name: top(by_label_name),
        series_count_by_focus_label_value: top(by_focus_label_value),
        series_count_by_label_value_pair: top(by_label_value_pair),
        label_value_count_by_label_name: top(label_values),
        // The limit isn't applied, since the stats are joined with the metric names when the response is written.
        series_query_stats_by_metric_name: query_stats.into_values().collect(),
    }
}

fn to_top_heap_entries(counts: Counts, top_n: usize) -> Vec<TopHeapEntry> {
    let mut entries: Vec<_> = counts.into_iter().map(|(name, count)| TopHeapEntry { name, count }).collect();
    entries.sort_unstable_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));
    entries.truncate(top_n);
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_counts_and_stats() {
        let entry = |name: &str, count| TopHeapEntry { name: name.into(), count };
        let stat = |requests_count, last_request_ts| StatRecord {
            metric_name: b"m".to_vec(),
            requests_count,
            last_request_ts,
        };
        let status = |n: u64| TsdbStatus {
            total_series: n,
            total_label_value_pairs: n.wrapping_mul(2),
            series_count_by_metric_name: vec![entry("a", n), entry("b", 5), entry("c", 1)],
            label_value_count_by_label_name: vec![entry("l", n)],
            series_query_stats_by_metric_name: vec![stat(n, n.wrapping_mul(10))],
            ..TsdbStatus::default()
        };
        let got = merge_tsdb_statuses(vec![status(3), status(u64::MAX)], 2);
        // Sums of broken nodes overflow, as in Go.
        assert_eq!((got.total_series, got.total_label_value_pairs), (2, 4));
        let got = merge_tsdb_statuses(vec![status(3), status(4)], 2);
        assert_eq!((got.total_series, got.total_label_value_pairs), (7, 14));
        assert_eq!(got.series_count_by_metric_name, [entry("b", 10), entry("a", 7)]);
        assert_eq!(got.label_value_count_by_label_name, [entry("l", 4)]);
        assert_eq!(got.series_query_stats_by_metric_name, [stat(7, 40)]);
    }
}
