//! Search when the index data is located in both partition and legacy indexes.
use super::*;
use crate::testutil::tenant;

const NUM_METRICS: i64 = 1000;

fn tr1() -> TimeRange {
    days((2023, 6, 1), (2024, 5, 31))
}

fn tr2() -> TimeRange {
    days((2024, 6, 1), (2024, 6, 30))
}

/// Rows created by `new_row` for (name, timestamp, value) and their names.
fn new_data(
    rng: &mut Rand,
    prefix: &str,
    kind: &str,
    tr: TimeRange,
    new_row: &dyn Fn(&str, i64, f64) -> MetricRow,
) -> (Vec<MetricRow>, Vec<String>) {
    let new_item = |i| {
        let name = format!("{prefix}_{kind}_{i:03}");
        let timestamp = rng.int63n(tr.max_timestamp - tr.min_timestamp) + tr.min_timestamp;
        (new_row(&name, timestamp, i as f64), name)
    };
    (0..NUM_METRICS).map(new_item).unzip()
}

fn check_search_op(
    legacy_data: &[MetricRow],
    new_data: &[MetricRow],
    check_legacy_data: impl Fn(&Storage),
    check_new_data: impl Fn(&Storage),
) {
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path());
    add_rows(&s, legacy_data);
    check_legacy_data(&s);

    let s = convert_to_legacy(s, false);
    check_legacy_data(&s);

    add_rows(&s, new_data);
    check_new_data(&s);
    s.must_close();
}

/// Checks that `search` returns names of the added rows. `extra` is always present in the results.
fn check_names(
    kind: &str,
    extra: &[&str],
    new_row: impl Fn(&str, i64, f64) -> MetricRow,
    search: impl Fn(&Storage, TimeRange) -> Vec<String>,
) {
    let mut rng = Rand::new(1);
    let (legacy_data, legacy_names) = new_data(&mut rng, "legacy", kind, tr1(), &new_row);
    let (new1_data, new1_names) = new_data(&mut rng, "new1", kind, tr1(), &new_row);
    let (new2_data, new2_names) = new_data(&mut rng, "new2", kind, tr2(), &new_row);
    let want = |names: &[&Vec<String>]| {
        let extra = extra.iter().map(|&s| s.to_owned());
        sorted(names.iter().copied().flatten().cloned().chain(extra).collect())
    };
    check_search_op(
        &legacy_data,
        &[new1_data, new2_data].concat(),
        |s| assert_eq!(search(s, tr1()), want(&[&legacy_names])),
        |s| {
            assert_eq!(search(s, tr1()), want(&[&legacy_names, &new1_names]));
            assert_eq!(search(s, tr2()), want(&[&new2_names]));
        },
    );
}

#[test]
fn legacy_storage_search_metric_names() {
    let new_row = |name: &str, timestamp, value| metric_row(name, &[], timestamp, value);
    check_names("metric", &[], new_row, |s, tr| search_metric_groups(s, ".*", tr));
}

#[test]
fn legacy_storage_search_label_names() {
    let new_row = |name: &str, timestamp, value| metric_row("metric", &[(name, "value")], timestamp, value);
    check_names("label", &["__name__"], new_row, |s, tr| search_label_names(s, &[], tr));
}

#[test]
fn legacy_storage_search_label_values() {
    let new_row = |name: &str, timestamp, value| metric_row("metric", &[("label", name)], timestamp, value);
    check_names("value", &[], new_row, |s, tr| search_label_values(s, "label", &[], tr));
}

#[test]
fn legacy_storage_search_tag_value_suffixes() {
    let new_row = |name: &str, timestamp, value| metric_row(&format!("prefix.{name}"), &[], timestamp, value);
    check_names("metric", &[], new_row, |s, tr| search_tag_value_suffixes(s, "prefix.", tr));
}

#[test]
fn legacy_storage_search_graphite_paths() {
    let new_row = |name: &str, timestamp, value| metric_row(&format!("prefix.{name}"), &[], timestamp, value);
    check_names("metric", &[], new_row, |s, tr| {
        let paths = search_graphite_paths(s, "*.*", tr);
        paths.iter().map(|path| path.strip_prefix("prefix.").unwrap().to_owned()).collect()
    });
}

#[test]
fn legacy_storage_search_data() {
    let mut rng = Rand::new(1);
    let new_row = |name: &str, timestamp, value| metric_row(name, &[], timestamp, value);
    let mut rows = |prefix, tr| new_data(&mut rng, prefix, "metric", tr, &new_row).0;
    let (legacy_data, new1_data, new2_data) = (rows("legacy", tr1()), rows("new1", tr1()), rows("new2", tr2()));
    let check = |s: &Storage, tr, want: &[MetricRow]| check_search_result(s, tr, &name_filter(".*"), want).unwrap();
    check_search_op(
        &legacy_data,
        &[&new1_data[..], &new2_data].concat(),
        |s| check(s, tr1(), &legacy_data),
        |s| {
            check(s, tr1(), &[&legacy_data[..], &new1_data].concat());
            check(s, tr2(), &new2_data);
        },
    );
}

#[test]
fn legacy_storage_get_series_count() {
    let mut rng = Rand::new(1);
    let legacy_data = generate_metric_rows(&mut rng, 1000, "legacy", tr1());
    let new_data = generate_metric_rows(&mut rng, 1000, "new", tr1());
    let count = |s: &Storage| s.get_series_count(NO_DEADLINE, tenant()).unwrap();
    check_search_op(&legacy_data, &new_data, |s| assert_eq!(count(s), 1000), |s| assert_eq!(count(s), 2000));
}

#[test]
fn legacy_storage_delete_series() {
    let mut rng = Rand::new(1);
    let legacy_data = generate_metric_rows(&mut rng, 1000, "legacy", tr1());
    let new_data = generate_metric_rows(&mut rng, 1000, "new", tr1());
    let count = |s: &Storage| count_all_metric_names(s, tr1());
    check_search_op(
        &legacy_data,
        &new_data,
        |s| assert_eq!(count(s), 1000),
        |s| {
            assert_eq!(count(s), 2000);
            assert_eq!(delete_series(s, &name_filter(".*")), 2000);
            assert_eq!(count(s), 0);
        },
    );
}
