use std::sync::atomic::AtomicBool;

use super::*;
use crate::storage::index_db::filters;
use crate::storage::index_db::tests::{
    BASE_DATE, Filter, METRICS_PER_DAY, NO_DEADLINE, TIMESTAMP, TestIndexDb, get_or_create_tsid, new_test_env, new_tfs,
    no_trace, register_test_series,
};
use crate::storage::metric_name::MetricName;
use crate::storage::time::MSEC_PER_HOUR;
use crate::testutil::{HAS_TENANTS, tenant, tenant_with_ids};

fn open(dir: &tempfile::TempDir) -> TestIndexDb {
    TestIndexDb::open(dir, TIMESTAMP, new_test_env(false))
}

#[test]
fn tag_filters_to_metric_ids_cache() {
    let f = |want: &[u64]| {
        let dir = tempfile::tempdir().unwrap();
        let db = open(&dir);
        let key = b"key";
        let mut want_set = Set::default();
        want_set.add_multi(want);
        db.put_metric_ids_to_tag_filters_cache(&no_trace(), Arc::new(want_set), key);
        let got_set = db.get_metric_ids_from_tag_filters_cache(&no_trace(), key).expect("missing metricIDs in cache");
        let mut got = Vec::new();
        got_set.append_to(&mut got);
        let mut want = want.to_vec();
        want.sort_unstable();
        assert_eq!(got, want);
    };
    f(&[0]);
    f(&[1]);
    f(&[1234, 678_932_943, 843_289_893_843]);
    f(&[1, 2, 3, 4, 5, 6, 8_989_898, 823_849_234, u64::MAX, (1 << 32) - 1, 0]);
}

#[test]
fn tag_filters_to_metric_ids_cache_empty_metric_id_list() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    db.put_metric_ids_to_tag_filters_cache(&no_trace(), Arc::default(), b"key");
    let got = db.get_metric_ids_from_tag_filters_cache(&no_trace(), b"key").expect("missing metricIDs in cache");
    assert!(got.is_empty());
}

/// The separator of groups is also the byte which escapes tag keys.
#[test]
fn tag_filters_keys_of_different_groupings_differ() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    let key = |tfss: &[&[Filter<'_>]]| {
        let tfss: Vec<_> = tfss.iter().map(|filters| new_tfs(filters)).collect();
        db.marshal_tag_filters_key(tenant(), &tfss, BASE_DATE)
    };
    for (escape, unescaped) in [("0", "\0"), ("1", "\x01"), ("2", "\x02")] {
        let (or, and) = (format!("{escape}x"), format!("{unescaped}x"));
        let a = (&b"a"[..], &b"b"[..], false, false);
        let (or, and) = ((or.as_bytes(), &b"v"[..], false, false), (and.as_bytes(), &b"v"[..], false, false));
        assert_ne!(key(&[&[a], &[or]]), key(&[&[a, and]]), "{escape}");
    }
}

#[test]
fn is_single_metric_name_filter() {
    let f = |tfss: &[&[Filter<'_>]], want: bool| {
        let tfss: Vec<_> = tfss.iter().map(|filters| new_tfs(filters)).collect();
        assert_eq!(filters::is_single_metric_name_filter(&tfss), want, "{}", Filters(&tfss));
    };
    // Go also checks nil filters, which are impossible in Rust.
    f(&[], false);
    f(&[&[]], false);
    f(&[&[(b"", b"", false, false)]], false);
    f(&[&[(b"", b"metric", false, false)]], true);
    f(&[&[(b"", b"metric", true, false)]], false);
    f(&[&[(b"", b"metric.*", false, true)]], false);
    f(&[&[(b"", b"metric.*", true, true)]], false);
    f(&[&[(b"label", b"value", false, false), (b"", b"metric", false, false)]], false);
    f(&[&[(b"label", b"value", false, false)], &[(b"", b"metric", false, false)]], false);
}

/// A series flushed before the search starts must be returned by this search when other threads search
/// for the same tag filters during the flush.
///
/// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/11916>
#[test]
fn index_db_search_tsids_concurrent_flush() {
    const SEARCHERS: usize = 4;
    const SERIES: usize = 200;
    let tr = TimeRange { min_timestamp: TIMESTAMP - MSEC_PER_HOUR, max_timestamp: TIMESTAMP };
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);

    // Use many distinct tag filters matching all the series, so concurrent searches
    // mostly miss the cache and search the index during the flush.
    let tfss: Vec<_> = (0..256)
        .map(|i| {
            let value = format!("{i}");
            [new_tfs(&[(b"", b"testMetric", false, false), (b"filter", value.as_bytes(), true, false)])]
        })
        .collect();
    let search = |i: usize| db.search_tsids(NO_DEADLINE, &no_trace(), &tfss[i % tfss.len()], tr, 100_000).unwrap();

    struct StopOnDrop<'a>(&'a AtomicBool);
    impl Drop for StopOnDrop<'_> {
        fn drop(&mut self) {
            self.0.store(true, Relaxed);
        }
    }
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        let _stop_on_drop = StopOnDrop(&stop);
        for i in 0..SEARCHERS {
            let (stop, search) = (&stop, &search);
            s.spawn(move || (i..).take_while(|_| !stop.load(Relaxed)).for_each(|j| _ = search(j)));
        }
        for i in 0..SERIES {
            let mut mn = MetricName { tenant: tenant(), metric_group: b"testMetric".to_vec(), ..MetricName::default() };
            mn.add_tag("series", format!("{i}"));
            let tsid = get_or_create_tsid(&mut db.index_search(tenant()), &mn, BASE_DATE);
            db.debug_flush();
            for j in 0..tfss.len() {
                let tsids = search(j);
                assert!(
                    tsids.contains(&tsid),
                    "series {i} is missing in the search results for tag filters {j} after the flush; got {} tsids; want {}",
                    tsids.len(),
                    i + 1
                );
            }
        }
    });
}

/// The results mustn't depend on the way the filters are applied, which depends on statistics from previous searches.
#[test]
fn filters_give_the_same_results_with_any_loops_stats() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    register_test_series(&db, (BASE_DATE - 4..=BASE_DATE).rev(), |metric| format!("metric_{}", metric % 10));
    let cases: &[(&[Filter<'_>], u64)] = &[
        (&[(b"", b"metric_1", false, false)], METRICS_PER_DAY / 10),
        (&[(b"", b"metric_1", false, false), (b"UniqueId", b"1.*", false, true)], 12),
        (&[(b"constant", b"const", false, false), (b"UniqueId", b"1.*", true, true)], METRICS_PER_DAY - 111),
        (&[(b"UniqueId", b"1|2|3", false, true), (b"UniqueId", b"2", true, false)], 2),
        (&[(b"UniqueId", b"1.*", false, true), (b"", b"metric_1|metric_2", false, true)], 23),
        (&[(b"UniqueId", b"1.+", false, true), (b"missing", b"foo|", false, true)], 110),
        (&[(b"missing", b"foo", true, false)], METRICS_PER_DAY),
        (&[(b"constant", b"const|", false, true), (b"", b"metric_[12]", false, true)], METRICS_PER_DAY / 5),
        (&[(b"constant", b"", false, false)], 0),
        (&[(b"UniqueId", b"1.*", false, true), (b"day", b"0", false, false), (b"constant", b"c.*", false, true)], 111),
        (&[(b"UniqueId", b"1.*", false, true), (b"constant", b"x|c", false, true)], 0),
    ];
    for &(filters, want) in cases {
        let tfs = new_tfs(filters);
        let tfss = [Arc::clone(&tfs)];
        let count = |max_metrics| {
            let found =
                db.search_metric_ids_by_date_and_filters_slow(NO_DEADLINE, &no_trace(), BASE_DATE, &tfss, max_metrics);
            found.map(|metric_ids| metric_ids.len() as u64)
        };
        assert_eq!(count(100_000).unwrap(), want, "{tfs}");
        // The second search uses the collected statistics.
        assert_eq!(count(100_000).unwrap(), want, "{tfs}");
        // Pretend that every filter is expensive in turn.
        for expensive in &tfs.tfs {
            for heavy in [1, HEAVY_FILTER_LOOPS + 1, i64::MAX] {
                let mut is = db.index_search(tenant());
                for tfs in convert_to_composite_tag_filterss(&tfss).iter().chain(&tfss) {
                    for tf in &tfs.tfs {
                        let loops = if tf.value == expensive.value { heavy } else { 1 };
                        is.store_loops_stats(BASE_DATE, tf, loops, loops);
                    }
                }
                drop(is);
                assert_eq!(count(100_000).unwrap(), want, "{tfs}, heavy={heavy}, expensive={expensive}");
            }
        }
        if want > 1 {
            let err = count(want as usize - 1).unwrap_err().to_string();
            assert!(err.starts_with("the number of matching timeseries exceeds "), "{err}");
        }
    }
}

#[test]
fn canceled_search_fails() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    register_test_series(&db, (BASE_DATE - 4..=BASE_DATE).rev(), |_| "testMetric".to_owned());
    let ctx: CancelCheck<'_> = &|| anyhow::bail!("context canceled");
    let tfss = [new_tfs(&[(b"constant", b"c.*", false, true)])];
    for days in [0, 3] {
        let tr = TimeRange { min_timestamp: TIMESTAMP - days * MSEC_PER_DAY, max_timestamp: TIMESTAMP };
        let err = db.search_tsids(ctx, &no_trace(), &tfss, tr, 100_000).unwrap_err();
        let err = format!("{err:#}");
        assert!(err.starts_with("failed to search TSIDs in indexDB \"test\": "), "{err}");
        assert!(err.contains("context canceled"), "{err}");
    }
}

#[test]
fn trace_messages() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    register_test_series(&db, (BASE_DATE - 4..=BASE_DATE).rev(), |_| "testMetric".to_owned());
    let qt = Tracer::new(true, format_args!("test"));
    let tr = TimeRange { min_timestamp: TIMESTAMP - MSEC_PER_DAY, max_timestamp: TIMESTAMP };
    let tfss = [new_tfs(&[(b"", b"testMetric", false, false), (b"UniqueId", b"1", true, false)])];
    db.search_tsids(NO_DEADLINE, &qt, &tfss, tr, 100_000).unwrap();
    qt.done();
    let trace = qt.to_string();
    let prefix = tenant().filters_prefix();
    for want in [
        &format!(
            r#"search TSIDs: filters=[{{{prefix}__name__="testMetric",UniqueId!="1"}}], timeRange=[2019-10-14T05:01:00Z..2019-10-15T05:01:00Z], maxMetrics=100000"#
        ),
        &format!(
            r#"parallel search TSIDs in per-day index on 2 days: filters=[{{{prefix}__name__="testMetric",UniqueId!="1"}}], timeRange="#
        ),
        &format!(
            r#"search TSIDs in per-day index on 1 day: filters=[{{{prefix}__name__="testMetric",UniqueId!="1"}}], date=2019-10-15, maxMetrics=100000"#
        ),
        r#"search metricIDs: filter={UniqueId!="1"}, date=2019-10-15, maxMetrics="#,
        r#"found 1 metric ids for filter={UniqueId="1"} using exact search; spent 1 loops"#,
        "merge 1998 TSID(s)",
        "found 1998 unique TSID(s)",
    ] {
        assert!(trace.contains(want), "missing {want:?} in\n{trace}");
    }
    assert!(!trace.contains("missing Tracer.Done()"), "{trace}");
}

/// The statistics of a filter depends on the number of series, so it differs between tenants.
#[test]
fn loops_stats_are_separate_for_tenants() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir);
    let tfs = new_tfs(&[(b"a", b"b", false, false)]);
    db.index_search(tenant()).store_loops_stats(BASE_DATE, &tfs.tfs[0], 5, 6);
    for (tenant, is_other) in
        [(tenant(), false), (tenant_with_ids(12, 35), HAS_TENANTS), (tenant_with_ids(13, 34), HAS_TENANTS)]
    {
        let stats = db.index_search(tenant).get_loops_stats(BASE_DATE, &tfs.tfs[0]);
        assert_eq!((stats.loops, stats.filter_loops), if is_other { (0, 0) } else { (5, 6) });
    }
}
