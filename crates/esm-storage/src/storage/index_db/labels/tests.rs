use super::*;
use crate::storage::index_db::tests::{
    BASE_DATE, DAYS, NO_DEADLINE, TIMESTAMP, TestIndexDb, date_timestamp, get_or_create_tsid, new_test_env, new_tfs,
    no_trace, register_test_series,
};
use crate::storage::metric_name::MetricName;
use crate::storage::time::{MSEC_PER_DAY, MSEC_PER_HOUR};
use crate::testutil::tenant;

fn sorted(set: StringSet) -> Vec<String> {
    let mut items: Vec<_> = set.into_iter().map(|s| String::from_utf8(s).unwrap()).collect();
    items.sort_unstable();
    items
}

fn label_names(db: &IndexDb, tfss: &[Arc<TagFilters>], tr: TimeRange, max: usize, max_metrics: usize) -> Vec<String> {
    sorted(db.search_label_names(NO_DEADLINE, &no_trace(), tenant(), tfss, tr, max, max_metrics).unwrap())
}

#[test]
fn index_db_search_label_names() {
    for disable_per_day_index in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let db = TestIndexDb::open(&dir, TIMESTAMP, new_test_env(disable_per_day_index));
        register_test_series(&db, (0..DAYS).map(|day| BASE_DATE - day), |_| "testMetric".to_owned());
        let assert_label_names = |tfss: &[Arc<TagFilters>], min_timestamp| {
            let tr = TimeRange { min_timestamp, max_timestamp: TIMESTAMP };
            let want = ["UniqueId", "__name__", "constant", "day", "some_unique_id"];
            assert_eq!(label_names(&db, tfss, tr, 10_000, 1_000_000_000), want, "{}, {tr}", Filters(tfss));
        };

        // Check label names with the specified time range.
        assert_label_names(&[], TIMESTAMP - MSEC_PER_DAY);

        // Perform a search within a day.
        let min_timestamp = TIMESTAMP - 2 * MSEC_PER_HOUR - 1;
        // A filter that will match series that occur across multiple days
        assert_label_names(&[new_tfs(&[(b"constant", b"const", false, false)])], min_timestamp);
        // Filters on metric name.
        let filters = [(&b"constant"[..], &b"const"[..], false, false), (b"", b"testMetric", false, false)];
        assert_label_names(&[new_tfs(&filters)], min_timestamp);
        // Filters on composite key.
        assert_label_names(&[new_tfs(&filters[1..])], min_timestamp);
    }
}

#[test]
fn index_db_search_label_names_metrics_without_labels() {
    const NUM_METRICS: usize = 100;
    for disable_per_day_index in [false, true] {
        let min_timestamp = date_timestamp("20261101");
        let tr = TimeRange { min_timestamp, max_timestamp: min_timestamp + MSEC_PER_DAY - 1 };
        let dir = tempfile::tempdir().unwrap();
        let db = TestIndexDb::open(&dir, min_timestamp, new_test_env(disable_per_day_index));
        let mut is = db.index_search(tenant());
        for i in 0..NUM_METRICS {
            let mn = MetricName {
                tenant: tenant(),
                metric_group: format!("metric_{i}").into_bytes(),
                ..MetricName::default()
            };
            get_or_create_tsid(&mut is, &mn, tr.date_range().0);
        }
        drop(is);
        db.debug_flush();

        let assert_label_names = |tfss: &[Arc<TagFilters>], want: &[&str]| {
            let got = label_names(&db, tfss, tr, NUM_METRICS, NUM_METRICS);
            assert_eq!(got, want, "{}", Filters(tfss));
        };
        // Search by empty tag filters (find everything).
        assert_label_names(&[], &["__name__"]);
        // Simple search by single metric name (metric_0).
        // The correct behavior is that the search result contains __name__. Currently it does not and it is a bug
        // in Go. But it is very unlikely to happen because it is very unlikely that a metric does not have labels.
        // See: https://github.com/VictoriaMetrics/VictoriaMetrics/issues/11975.
        assert_label_names(&[new_tfs(&[(b"", b"metric_0", false, false)])], &[]);
        // Simple search by single metric name that does not exist.
        assert_label_names(&[new_tfs(&[(b"", b"does_not_exist", false, false)])], &[]);
        // Search by metric name regex.
        assert_label_names(&[new_tfs(&[(b"", b"metric_.*", false, true)])], &["__name__"]);
        // Search by metric name regex that matches no metrics.
        assert_label_names(&[new_tfs(&[(b"", b"does_not_exist.*", false, true)])], &[]);
    }
}

#[test]
fn index_db_search_label_values() {
    for disable_per_day_index in [false, true] {
        check_search_label_values(disable_per_day_index);
    }
}

fn check_search_label_values(disable_per_day_index: bool) {
    const NUM_DAYS: u64 = 4;
    const METRICS_PER_DAY: u64 = 1000;
    let min_timestamp = date_timestamp("20260101");
    let base_date = min_timestamp as u64 / MSEC_PER_DAY as u64;
    let tr1d = TimeRange { min_timestamp, max_timestamp: min_timestamp + MSEC_PER_DAY - 1 };
    let tr2d = TimeRange { min_timestamp, max_timestamp: min_timestamp + 2 * MSEC_PER_DAY - 1 };

    let dir = tempfile::tempdir().unwrap();
    let mut db = TestIndexDb::open(&dir, min_timestamp, new_test_env(disable_per_day_index));
    let mut is = db.index_search(tenant());
    for (day, metric) in (0..NUM_DAYS).flat_map(|day| (0..METRICS_PER_DAY).map(move |metric| (day, metric))) {
        let mut mn = MetricName {
            tenant: tenant(),
            metric_group: format!("metric_{metric:04}").into_bytes(),
            ..MetricName::default()
        };
        mn.add_tag("day", format!("{day}"));
        mn.add_tag("uniq", format!("{:04}", day * METRICS_PER_DAY + metric));
        mn.sort_tags();
        get_or_create_tsid(&mut is, &mn, base_date + day);
    }
    drop(is);
    db.debug_flush();

    let all_metric_names: Vec<_> = (0..METRICS_PER_DAY).map(|metric| format!("metric_{metric:04}")).collect();
    let uniq = |days: u64| (0..days * METRICS_PER_DAY).map(|n| format!("{n:04}")).collect::<Vec<_>>();
    // Returns values with the given suffixes for the given days.
    let with_suffixes = |suffixes: &[&str], days: u64| {
        (0..days).flat_map(|day| suffixes.iter().map(move |suffix| format!("{day}{suffix}"))).collect::<Vec<_>>()
    };

    let assert_label_values = |db: &IndexDb, label_name: &str, tfss: &[Arc<TagFilters>], tr, want: &[String]| {
        let name = label_name.as_bytes();
        let got =
            db.search_label_values(NO_DEADLINE, &no_trace(), tenant(), name, tfss, tr, 10_000, 1_000_000_000).unwrap();
        assert_eq!(sorted(got), want, "{label_name:?}, {}, {tr}", Filters(tfss));
    };
    // Checks values of the `uniq` label for a day and for two days.
    let assert_uniq = |db: &IndexDb, tfss: &[Arc<TagFilters>], want: &dyn Fn(u64) -> Vec<String>| {
        for (tr, days) in [(tr1d, 1), (tr2d, 2)] {
            let days = if disable_per_day_index { NUM_DAYS } else { days };
            assert_label_values(db, "uniq", tfss, tr, &want(days));
        }
    };

    // Search all metric names. This is equivalent to an HTTP request to /api/v1/label/__name__/values
    for label_name in ["", "__name__"] {
        assert_label_values(&db, label_name, &[], tr1d, &all_metric_names);
        assert_label_values(&db, label_name, &[], tr2d, &all_metric_names);
    }

    // Search all `uniq` label values across all metrics.
    // This is equivalent to an HTTP request to /api/v1/label/uniq/values
    assert_uniq(&db, &[], &uniq);

    // Search `uniq` label values that match `.0*8+` regex across all metrics.
    // This is equivalent to an HTTP request to /api/v1/label/uniq/values?match={uniq=~".0*8+"}
    //
    // Tests optimization introduced in 66630c7960222b0afeaa3c69327225d16f75c502
    let tfs = new_tfs(&[(b"uniq", b".0*8+", false, true)]);
    assert_uniq(&db, &[tfs], &|days| with_suffixes(&["008", "088", "888"], days));

    // Search all `uniq` label values for `metric_0004`.
    // This is equivalent to an HTTP request to /api/v1/label/uniq/values?match=metric_0004
    //
    // Tests optimization introduced in https://github.com/VictoriaMetrics/VictoriaMetrics/pull/9489
    let tfs = new_tfs(&[(b"", b"metric_0004", false, false)]);
    assert_uniq(&db, &[tfs], &|days| with_suffixes(&["004"], days));

    // Search all `uniq` label values for `metric_0*9+`.
    // This is equivalent to an HTTP request to /api/v1/label/uniq/values?match={__name__=~"metric_0*9+"}
    //
    // Tests the optimization introduced in dc929e0d168825d3894fb1fd74fbb94fb37f06da
    // (also see https://github.com/VictoriaMetrics/VictoriaMetrics/issues/2978).
    let tfs = new_tfs(&[(b"", b"metric_0*9+", false, true)]);
    let want = |days| with_suffixes(&["009", "099", "999"], days);
    assert_uniq(&db, &[Arc::clone(&tfs)], &want);

    // Same as above only the metricID search result is bigger than the limit for the direct lookup of labels.
    //
    // This exercises the regular search path: first find metricIDs matching tfss, then scan the index for labelName
    // and intersect each record's metricIDs with those found via tfss.
    let mut env = new_test_env(disable_per_day_index);
    env.max_metric_ids_for_direct_labels_lookup = 1;
    db = db.reopen(env);
    assert_uniq(&db, &[Arc::clone(&tfs)], &want);
    assert_eq!(label_names(&db, &[tfs], tr1d, 100, 1_000_000), ["__name__", "day", "uniq"]);
}

#[test]
fn filter_label_values() {
    let all = || (0..1000).map(|i| format!("value_{i:03}").into_bytes()).collect::<Vec<_>>();
    let f = |re: &str, want: StringSet| {
        let tfs = new_tfs(&[(b"key", re.as_bytes(), false, true)]);
        let mut got = StringSet::from_iter(all());
        super::filter_label_values(tenant(), &mut got, &tfs.tfs[0], b"key");
        assert_eq!(got, want, "{re}");
    };
    f("value_.*", StringSet::from_iter(all()));
    f("value_[0-9]{2}0", all().into_iter().step_by(10).collect());
}

/// Special chars are escaped in the index. They must be unescaped by all the search methods.
#[test]
fn labels_with_special_chars() {
    let dir = tempfile::tempdir().unwrap();
    let mut db = TestIndexDb::open(&dir, TIMESTAMP, new_test_env(false));
    let mut mn = MetricName { tenant: tenant(), metric_group: b"na\x00me\x01.x\x02".to_vec(), ..MetricName::default() };
    let mut want_names = StringSet::from_iter([METRIC_GROUP_TAG_KEY.to_vec()]);
    for (key, value) in [(&b"a\x01"[..], &b"x\x00y"[..]), (b"\xff\x02", b"\x01"), (b"z", b"\xfe\x00\x01\x02")] {
        mn.add_tag(key, value);
        want_names.insert(key.to_vec());
    }
    mn.sort_tags();
    get_or_create_tsid(&mut db.index_search(tenant()), &mn, BASE_DATE);
    db.debug_flush();
    let tr = TimeRange { min_timestamp: TIMESTAMP, max_timestamp: TIMESTAMP };
    let by_name = new_tfs(&[(b"", &mn.metric_group, false, false)]);
    let by_tag = new_tfs(&[(b"z", b"\xfe\x00\x01\x02", false, false)]);
    for max_direct_lookup in [100, 0] {
        let mut env = new_test_env(false);
        env.max_metric_ids_for_direct_labels_lookup = max_direct_lookup;
        db = db.reopen(env);
        for tfss in [&[][..], &[Arc::clone(&by_name)], &[Arc::clone(&by_tag)]] {
            let names = db.search_label_names(NO_DEADLINE, &no_trace(), tenant(), tfss, tr, 100, 100).unwrap();
            assert_eq!(names, want_names, "{}", Filters(tfss));
            let tags = mn.tags.iter().map(|tag| (&tag.key[..], &tag.value));
            for (key, value) in tags.chain([(METRIC_GROUP_TAG_KEY, &mn.metric_group)]) {
                let values =
                    db.search_label_values(NO_DEADLINE, &no_trace(), tenant(), key, tfss, tr, 100, 100).unwrap();
                assert_eq!(values, StringSet::from_iter([value.clone()]), "{key:?}, {}", Filters(tfss));
            }
        }
    }
    let suffixes =
        db.search_tag_value_suffixes(NO_DEADLINE, &no_trace(), tenant(), tr, b"", b"na\x00", b'.', 10).unwrap();
    assert_eq!(suffixes, StringSet::from_iter([b"me\x01.".to_vec()]));
}

#[test]
fn graphite_searches() {
    let dir = tempfile::tempdir().unwrap();
    let db = TestIndexDb::open(&dir, TIMESTAMP, new_test_env(false));
    let mut is = db.index_search(tenant());
    let names = ["a.b.c", "a.b.d", "a.bb.c", "a.x", "b", "a"];
    for (i, name) in names.iter().enumerate() {
        let mn = MetricName { tenant: tenant(), metric_group: name.as_bytes().to_vec(), ..MetricName::default() };
        get_or_create_tsid(&mut is, &mn, BASE_DATE - i as u64 % 2);
    }
    drop(is);
    db.debug_flush();
    let tr = TimeRange { min_timestamp: TIMESTAMP - MSEC_PER_DAY, max_timestamp: TIMESTAMP };
    let suffixes = |prefix: &str| {
        sorted(
            db.search_tag_value_suffixes(NO_DEADLINE, &no_trace(), tenant(), tr, b"", prefix.as_bytes(), b'.', 10)
                .unwrap(),
        )
    };
    assert_eq!(suffixes(""), ["a", "a.", "b"]);
    assert_eq!(suffixes("a."), ["b.", "bb.", "x"]);
    assert_eq!(suffixes("a.b"), [".", "b."]);
    assert_eq!(suffixes("missing"), [""; 0]);

    let search = |query: &str, max_paths| {
        db.search_graphite_paths(NO_DEADLINE, &no_trace(), tenant(), tr, b"", query.as_bytes(), max_paths).map(sorted)
    };
    let paths = |query| search(query, 100).unwrap();
    assert_eq!(paths("*"), ["a", "b"]);
    assert_eq!(paths("a.*"), ["a.x"]);
    assert_eq!(paths("*.*.*"), ["a.b.c", "a.b.d", "a.bb.c"]);
    assert_eq!(paths("a.b*.c"), ["a.b.c", "a.bb.c"]);
    assert_eq!(paths("a.{b,x}.[a-c]"), ["a.b.c"]);
    assert_eq!(paths("a.b.c"), ["a.b.c"]);
    assert_eq!(paths("a.b"), [""; 0]);
    let err = search("a.*", 2).unwrap_err();
    assert_eq!(
        format!("{err:#}"),
        "failed to search graphite paths in indexDB \"test\": more than maxPaths=2 suffixes found"
    );
}
