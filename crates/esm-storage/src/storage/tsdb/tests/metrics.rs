use super::*;
use crate::storage::index_db::IndexDbMetrics;
use crate::storage::partition::PartitionIndex;

#[test]
fn storage_metric_tracker() {
    const NUM_ROWS: usize = 1000;
    let now = esm_runtime::clock::now_millis();
    let tr = time_range(now, now + 1000);
    let mrs = generate_metric_rows(&mut Rand::new(1), NUM_ROWS, "metric", tr);
    let dir = tempfile::tempdir().unwrap();
    let opts = OpenOptions { track_metric_names_stats: true, ..OpenOptions::default() };
    let s = Storage::must_open(dir.path(), opts.clone());
    s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
    s.debug_flush();
    metrics(&s);
    let records_count = |s: &Storage, le| s.get_metric_names_stats(None, 10_000, Some(le), "").records.len();

    // check stats for metrics with 0 requests count
    assert_eq!(records_count(&s, 0), NUM_ROWS);

    // search query for all ingested metrics
    let tfss = name_filter("metric_.+");
    let mut sr = crate::storage::Search::new(NO_DEADLINE, &no_trace(), &s, &tfss, tr, 100_000).unwrap();
    while sr.next_metric_block(NO_DEADLINE).unwrap() {}
    drop(sr);
    assert_eq!(records_count(&s, 0), 0);
    assert_eq!(records_count(&s, 1), NUM_ROWS);

    // The state survives restart. Its reset also resets the cache, so names are registered again.
    s.must_close();
    let s = Storage::must_open(dir.path(), opts);
    assert_eq!((records_count(&s, 0), records_count(&s, 1)), (0, NUM_ROWS));
    s.reset_metric_names_stats();
    assert_eq!(records_count(&s, 1), 0);
    s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
    assert_eq!(records_count(&s, 0), NUM_ROWS);
    s.must_close();
}

/// Metrics of block caches in the index must be collected only once even though there can be more than one index,
/// because the caches are shared between all the indexes.
#[test]
fn storage_metrics_index_db_block_caches() {
    let check = |s: &Storage| {
        let ptw = s.table().must_get_partition(esm_runtime::clock::now_millis());
        // Block cache metrics are the same for every index, thus use the metrics from the index for the current month.
        // The caches are also used by concurrently running tests, so repeat until nothing changes in between.
        for _ in 0..1000 {
            let get = |m: &IndexDbMetrics| {
                let m = &m.table_metrics;
                [
                    m.data_blocks_cache_size,
                    m.data_blocks_cache_size_bytes,
                    m.data_blocks_cache_size_max_bytes,
                    m.data_blocks_cache_requests,
                    m.data_blocks_cache_misses,
                    m.data_blocks_sparse_cache_size,
                    m.data_blocks_sparse_cache_size_bytes,
                    m.data_blocks_sparse_cache_size_max_bytes,
                    m.data_blocks_sparse_cache_requests,
                    m.data_blocks_sparse_cache_misses,
                    m.index_blocks_cache_size,
                    m.index_blocks_cache_size_bytes,
                    m.index_blocks_cache_size_max_bytes,
                    m.index_blocks_cache_requests,
                    m.index_blocks_cache_misses,
                ]
            };
            let idb_metrics = || {
                let mut m = IndexDbMetrics::default();
                ptw.idb().update_metrics(&mut m);
                get(&m)
            };
            let before = idb_metrics();
            let got = get(&metrics(s).table_metrics.total.index_db_metrics);
            if before == idb_metrics() {
                assert_eq!(got, before);
                return;
            }
        }
        panic!("metrics constantly change");
    };

    let tr = time_range(date(2025, 1, 1), esm_runtime::clock::now_millis());
    let mrs = generate_metric_rows(&mut Rand::new(1), 1000, "metric", tr);
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path());
    // Check metrics right after the storage was opened.
    check(&s);
    // Check metrics right after the data was ingested.
    s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
    s.debug_flush();
    check(&s);
    // Check metrics right after the data was read
    search_metric_groups(&s, ".*", tr);
    check(&s);
    s.must_close();
}
