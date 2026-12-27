use super::*;
use crate::storage::MetricRow;
use crate::storage::metric_name::MetricName;
use crate::storage::time::{MSEC_PER_DAY, TimeRange};
use crate::testutil::tenant;

const DAYS: i64 = 4;
const ROWS: i64 = 10;

/// Rows for every day with the expected results of the search.
struct SearchWithoutIndex<T> {
    days: Vec<(TimeRange, Vec<MetricRow>, T)>,
    want_all: T,
    want_empty: T,
    /// If true, then the results for separate days are expected even if the per-day index is disabled.
    always_per_time_range: bool,
}

impl<T: PartialEq + std::fmt::Debug> SearchWithoutIndex<T> {
    fn new(new_row: impl Fn(i64, i64, i64) -> MetricRow, want: impl Fn(i64) -> T, want_all: T, want_empty: T) -> Self {
        let mut rng = Rand::new(1);
        let new_day = |day| {
            // In Go the last argument of time.Date is in nanoseconds, so days end at 23:59:59.000.
            let tr = time_range(date(2024, 1, day), date(2024, 1, day + 1) - 1000);
            let mut timestamp = || rng.int63n(tr.max_timestamp - tr.min_timestamp) + tr.min_timestamp;
            let rows = (0..ROWS).map(|row| new_row(day, row, timestamp())).collect();
            (tr, rows, want(day))
        };
        Self { days: (1..=DAYS).map(new_day).collect(), want_all, want_empty, always_per_time_range: false }
    }

    /// Tests how the search behaves when the per-day index is disabled.
    fn check(&self, search: impl Fn(&Storage, TimeRange) -> T) {
        let mrs: Vec<_> = self.days.iter().flat_map(|(_, mrs, _)| mrs.clone()).collect();
        let open = |dir: &Path, disable_per_day_index| {
            Storage::must_open(dir, OpenOptions { disable_per_day_index, ..OpenOptions::default() })
        };
        for (is_add_global, is_search_global) in [(false, false), (true, true), (false, true), (true, false)] {
            let dir = tempfile::tempdir().unwrap();
            let mut s = open(dir.path(), is_add_global);
            s.add_rows(&mrs, DEFAULT_PRECISION_BITS);
            s.debug_flush();
            if is_add_global != is_search_global {
                s.must_close();
                s = open(dir.path(), is_search_global);
            }
            for (tr, _, want) in &self.days {
                let want = if is_add_global != is_search_global {
                    &self.want_empty
                } else if is_search_global && !self.always_per_time_range {
                    &self.want_all
                } else {
                    want
                };
                let got = search(&s, *tr);
                assert_eq!(&got, want, "{tr}: add global: {is_add_global}; search global: {is_search_global}");
            }
            s.must_close();
        }
    }
}

/// Returns names for the given day, or for all the days if it is zero.
fn names(prefix: &str, day: i64, extra: &[&str]) -> Vec<String> {
    let first = if day == 0 { ROWS } else { ROWS * day };
    let last = if day == 0 { ROWS * (DAYS + 1) } else { ROWS * (day + 1) };
    let names = (first..last).map(|i| format!("{prefix}{i}"));
    sorted(names.chain(extra.iter().map(|&s| s.to_owned())).collect())
}

#[test]
fn storage_get_tsdb_status_without_index() {
    let new_row = |day, row, timestamp| metric_row(&format!("metric_{}", ROWS * day + row), &[], timestamp, 1.0);
    SearchWithoutIndex::new(new_row, |_| ROWS as u64, (DAYS * ROWS) as u64, 0).check(|s, tr| {
        let date = (tr.min_timestamp / MSEC_PER_DAY) as u64;
        s.get_tsdb_status(NO_DEADLINE, &no_trace(), tenant(), &[], date, b"", 10, 1_000_000).unwrap().total_series
    });
}

#[test]
fn storage_search_metric_names_without_index() {
    let new_row = |day, row, timestamp| metric_row(&format!("metric_{}", ROWS * day + row), &[], timestamp, 1.0);
    let want = |day| names("metric_", day, &[]);
    SearchWithoutIndex::new(new_row, want, want(0), Vec::new()).check(|s, tr| search_metric_groups(s, ".*", tr));
}

#[test]
fn storage_search_label_names_without_index() {
    let new_row = |day, row, timestamp| {
        metric_row("metric", &[(&format!("job_{}", ROWS * day + row), "webservice")], timestamp, 1.0)
    };
    let want = |day| names("job_", day, &["__name__"]);
    SearchWithoutIndex::new(new_row, want, want(0), Vec::new()).check(|s, tr| search_label_names(s, &[], tr));
}

#[test]
fn storage_search_label_values_without_index() {
    let new_row = |day, row, timestamp| {
        metric_row("metric", &[("job", &format!("webservice_{}", ROWS * day + row))], timestamp, 1.0)
    };
    let want = |day| names("webservice_", day, &[]);
    SearchWithoutIndex::new(new_row, want, want(0), Vec::new()).check(|s, tr| search_label_values(s, "job", &[], tr));
}

#[test]
fn storage_search_tag_value_suffixes_without_index() {
    let new_row = |day, row, timestamp| metric_row(&format!("metric.day{day}.row{row}"), &[], timestamp, 1.0);
    let want_all = (1..=DAYS).map(|day| format!("day{day}.")).collect();
    SearchWithoutIndex::new(new_row, |day| vec![format!("day{day}.")], want_all, Vec::new())
        .check(|s, tr| search_tag_value_suffixes(s, "metric.", tr));
}

#[test]
fn storage_search_graphite_paths_without_index() {
    let new_row = |day, row, timestamp| metric_row(&format!("day{day}.row{row}"), &[], timestamp, 1.0);
    let want = |day| (0..ROWS).map(|row| format!("day{day}.row{row}")).collect::<Vec<_>>();
    let want_all = (1..=DAYS).flat_map(want).collect();
    SearchWithoutIndex::new(new_row, want, want_all, Vec::new()).check(|s, tr| search_graphite_paths(s, "*.*", tr));
}

#[test]
fn storage_query_without_index() {
    let new_row = |day, row, timestamp| {
        let n = ROWS * day + row;
        metric_row(&format!("metric_{n}"), &[], timestamp, n as f64)
    };
    let mut opts = SearchWithoutIndex::new(new_row, |_| Vec::new(), Vec::new(), Vec::new());
    for (_, mrs, want) in &mut opts.days {
        want.clone_from(mrs);
    }
    opts.always_per_time_range = true;
    opts.check(|s, tr| search_rows(s, tr, &name_filter(r"metric_\d*")).unwrap());
}

#[test]
fn storage_switching_between_global_and_per_day_indexes() {
    let now = vm_runtime::clock::now_millis();
    let tr = time_range(now - 3600 * 1000, now);
    let mut rng = Rand::new(1);
    let mut new_rows = |prefix: &str| {
        let new_row = |i| {
            let (label_name, label_value) = (format!("label_{i:04}"), format!("value_{i:04}"));
            let mut mn: MetricName =
                metric_name(&format!("{prefix}_{i:04}"), &[(&label_name, "value"), ("label", &label_value)]);
            let timestamp = tr.min_timestamp + rng.int63n(tr.max_timestamp - tr.min_timestamp);
            let mr = MetricRow { metric_name_raw: marshal_raw(&mn), timestamp, value: f64::from(i) };
            mn.sort_tags();
            let mut name = Vec::new();
            mn.marshal(&mut name);
            (mr, name)
        };
        (0..100).map(new_row).unzip::<_, _, Vec<_>, Vec<_>>()
    };

    let dir = tempfile::tempdir().unwrap();
    // Metric names registered in the global index and in per-day indexes.
    let mut names = [Vec::new(), Vec::new()];
    for (prefix, disable_per_day_index) in [("m1", false), ("m2", true), ("m3", false), ("m4", true)] {
        let s = Storage::must_open(dir.path(), OpenOptions { disable_per_day_index, ..OpenOptions::default() });
        let (mrs, new_names) = new_rows(prefix);
        s.add_rows(&mrs, 64);
        s.debug_flush();
        let want = &mut names[usize::from(disable_per_day_index)];
        want.extend(new_names);
        want.sort();
        let tfss = [tag_filters(&[("__name__", ".*", false, true)])];
        let mut got = s.search_metric_names(NO_DEADLINE, &no_trace(), &tfss, tr, NO_LIMIT).unwrap();
        got.sort();
        assert_eq!(&got, want, "{prefix}");
        s.must_close();
    }
}
