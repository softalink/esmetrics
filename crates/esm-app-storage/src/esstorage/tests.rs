//! `vmstorage_test.go`. The cluster version of Go skips `TestGetSearchMaxMetrics`, since only the single-node server uses that method.
use std::sync::Arc;

use esm_runtime::clock;
use esm_runtime::querytracer::Tracer;
use esm_storage::storage::metric_name::marshal_metric_name_raw;
use esm_storage::storage::{MetricRow, OpenOptions, SearchQuery, SearchTagFilter, Storage};
use esm_storage::tenant::Tenant;

use super::*;

#[test]
fn calculate_max_metrics_limit_by_resource() {
    let f = |max_concurrent_request: isize, remaining_memory: f64, expect: usize| {
        let got = calculate_max_unique_timeseries(max_concurrent_request, remaining_memory.round() as usize);
        assert_eq!(got, expect, "unexpected max metrics limit");
    };

    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

    // 64-bit architectures support memory sizes > 4GB.
    if usize::BITS == 64 {
        // 8 CPU & 32 GiB
        f(16, 32.0 * GIB * 0.4, 4294967);
        // 4 CPU & 32 GiB
        f(8, 32.0 * GIB * 0.4, 8589934);
    }

    // 2 CPU & 4 GiB
    f(4, 4.0 * GIB * 0.4, 2147483);

    // other edge cases
    f(0, 4.0 * GIB * 0.4, 2_000_000_000);
    f(4, 0.0, 0);
}

#[test]
fn get_max_metrics() {
    let dir = tempfile::tempdir().unwrap();
    let max_concurrent_requests = 2 * esm_runtime::cgroup::available_cpus() as isize;
    // Go sets -search.maxUniqueTimeseries, which can't be changed once read here.
    let f = |search_query_limit: usize, storage_max_unique_timeseries: i64, expect: usize| {
        let s = Storage::must_open(dir.path(), OpenOptions::default());
        let vms = VMStorage::with_max_unique_timeseries(
            s,
            storage_max_unique_timeseries,
            max_concurrent_requests,
            WriteOptions::for_tests(),
        );
        let max_metrics = vms.get_max_metrics(search_query_limit);
        vms.stop();
        assert_eq!(max_metrics, expect, "unexpected max metrics");
    };

    f(0, 1_000_000, 1_000_000);
    f(2_000_000, 0, 2_000_000);
    f(2_000_000, 1_000_000, 1_000_000);
}

#[test]
fn get_search_max_metrics() {
    let dir = tempfile::tempdir().unwrap();
    let s = Storage::must_open(dir.path(), OpenOptions::default());
    let vms = Arc::new(VMStorage::with_max_unique_timeseries(s, 2, 1, WriteOptions::for_tests()));
    let tenant = Tenant::default();
    let timestamp = clock::now_millis();
    let rows: Vec<MetricRow> = ["metric1", "metric2", "metric3"]
        .iter()
        .map(|name| {
            let mut metric_name_raw = Vec::new();
            marshal_metric_name_raw(&mut metric_name_raw, tenant, [(&b"__name__"[..], name.as_bytes())]);
            MetricRow { metric_name_raw, timestamp, value: 1.0 }
        })
        .collect();
    vms.s.add_rows(&rows, 64);
    vms.debug_flush();

    let f = |sq: &SearchQuery, want_count: usize, want_error: bool| {
        let ctx = || Ok(());
        let (count, err) = match vms.get_search(&ctx, &Tracer::new(false, format_args!("")), sq) {
            Ok(sr) => (sr.series_count(), None),
            Err(e) => (0, Some(format!("{e:#}"))),
        };
        if want_error {
            assert!(
                err.as_ref().is_some_and(|e| e.contains("the number of matching timeseries exceeds")),
                "expected series limit error, got {err:?}"
            );
        } else {
            assert_eq!(err, None, "unexpected search error");
        }
        assert_eq!(count, want_count, "unexpected series count");
    };

    // 3 matching series exceed the storage limit.
    let filter = SearchTagFilter { value: b"metric.*".to_vec(), is_regexp: true, ..Default::default() };
    let mut sq = SearchQuery::new(tenant, timestamp - 1000, timestamp + 1000, vec![vec![filter]], 1000);
    f(&sq, 0, true);

    // An unset request limit falls back to the storage limit.
    sq.max_metrics = 0;
    f(&sq, 0, true);

    // 2 matching series are allowed at the storage limit.
    sq.tag_filterss[0][0].value = b"metric[12]".to_vec();
    sq.max_metrics = 1000;
    f(&sq, 2, false);

    // 2 matching series exceed the request limit, which is the lower one.
    sq.max_metrics = 1;
    f(&sq, 0, true);

    // 1 matching series is allowed at the request limit.
    sq.tag_filterss[0][0].value = b"metric1".to_vec();
    f(&sq, 1, false);
    vms.stop();
}
