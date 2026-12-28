use super::*;
use crate::storage::index_db::tests::{
    BASE_DATE, DAYS, Filter, METRICS_PER_DAY, NO_DEADLINE, TIMESTAMP, TestIndexDb, new_test_env, new_tfs, no_trace,
    register_test_series,
};
use crate::testutil::tenant;

type Entries<'a> = &'a [(&'a str, u64)];

struct Want<'a> {
    total_series: u64,
    by_metric_name: Entries<'a>,
    by_label_name: Entries<'a>,
    by_focus_label_value: Entries<'a>,
    by_label_value_pair: Entries<'a>,
    values_by_label_name: Entries<'a>,
}

fn check(db: &IndexDb, filters: Option<&[Filter<'_>]>, focus_label: &str, want: &Want<'_>) {
    let tfss: Vec<_> = filters.map(new_tfs).into_iter().collect();
    let status = db
        .get_tsdb_status(NO_DEADLINE, &no_trace(), tenant(), &tfss, BASE_DATE, focus_label.as_bytes(), 5, 1_000_000)
        .unwrap();
    assert!(status.has_entries());
    assert_eq!(status.total_series, want.total_series);
    assert_eq!(status.total_label_value_pairs, 5 * want.total_series);
    assert_eq!(status.series_query_stats_by_metric_name, []);
    for (got, want) in [
        (&status.series_count_by_metric_name, want.by_metric_name),
        (&status.series_count_by_label_name, want.by_label_name),
        (&status.series_count_by_focus_label_value, want.by_focus_label_value),
        (&status.series_count_by_label_value_pair, want.by_label_value_pair),
        (&status.label_value_count_by_label_name, want.values_by_label_name),
    ] {
        let got: Vec<_> = got.iter().map(|e| (std::str::from_utf8(&e.name).unwrap(), e.count)).collect();
        assert_eq!(got, want, "{}, focusLabel={focus_label:?}", Filters(&tfss));
    }
}

#[test]
fn index_db_get_tsdb_status() {
    for disable_per_day_index in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let db = TestIndexDb::open(&dir, TIMESTAMP, new_test_env(disable_per_day_index));
        register_test_series(&db, (0..DAYS).map(|day| BASE_DATE - day), |_| "testMetric".to_owned());

        const PER_DAY: u64 = METRICS_PER_DAY;
        const ALL: u64 = DAYS * METRICS_PER_DAY;
        let want_day = Want {
            total_series: PER_DAY,
            by_metric_name: &[("testMetric", PER_DAY)],
            by_label_name: &[
                ("UniqueId", PER_DAY),
                ("__name__", PER_DAY),
                ("constant", PER_DAY),
                ("day", PER_DAY),
                ("some_unique_id", PER_DAY),
            ],
            by_focus_label_value: &[("0", PER_DAY)],
            by_label_value_pair: &[
                ("__name__=testMetric", PER_DAY),
                ("constant=const", PER_DAY),
                ("day=0", PER_DAY),
                ("some_unique_id=0", PER_DAY),
                ("UniqueId=1", 1),
            ],
            values_by_label_name: &[
                ("UniqueId", PER_DAY),
                ("__name__", 1),
                ("constant", 1),
                ("day", 1),
                ("some_unique_id", 1),
            ],
        };
        let want_all = Want {
            total_series: ALL,
            by_metric_name: &[("testMetric", ALL)],
            by_label_name: &[
                ("UniqueId", ALL),
                ("__name__", ALL),
                ("constant", ALL),
                ("day", ALL),
                ("some_unique_id", ALL),
            ],
            by_focus_label_value: &[("0", PER_DAY), ("1", PER_DAY), ("2", PER_DAY), ("3", PER_DAY), ("4", PER_DAY)],
            by_label_value_pair: &[
                ("__name__=testMetric", ALL),
                ("constant=const", ALL),
                ("day=0", PER_DAY),
                ("day=1", PER_DAY),
                ("day=2", PER_DAY),
            ],
            values_by_label_name: &[
                ("UniqueId", PER_DAY),
                ("day", DAYS),
                ("some_unique_id", DAYS),
                ("__name__", 1),
                ("constant", 1),
            ],
        };

        // Get TSDB status with nil filters.
        let want = if disable_per_day_index { want_all } else { want_day };
        check(&db, None, "day", &want);

        // Get TSDB status with non-nil filter which matches all series. The result must be the same
        // as with no filters (see above) except that the entries for the focus label must be empty.
        check(&db, Some(&[(b"constant", b"const", false, false)]), "", &Want { by_focus_label_value: &[], ..want });

        // Get TSDB status with non-nil filter that matches all the series on a given day.
        let want_day = Want {
            total_series: PER_DAY,
            by_metric_name: &[("testMetric", PER_DAY)],
            by_label_name: &[
                ("UniqueId", PER_DAY),
                ("__name__", PER_DAY),
                ("constant", PER_DAY),
                ("day", PER_DAY),
                ("some_unique_id", PER_DAY),
            ],
            by_focus_label_value: &[],
            by_label_value_pair: &[
                ("__name__=testMetric", PER_DAY),
                ("constant=const", PER_DAY),
                ("day=0", PER_DAY),
                ("some_unique_id=0", PER_DAY),
                ("UniqueId=1", 1),
            ],
            values_by_label_name: &[
                ("UniqueId", PER_DAY),
                ("__name__", 1),
                ("constant", 1),
                ("day", 1),
                ("some_unique_id", 1),
            ],
        };
        check(&db, Some(&[(b"day", b"0", false, false)]), "", &want_day);

        // Get TSDB status with non-nil filter that matches only 3 series.
        const N: u64 = DAYS * 3;
        let want = if disable_per_day_index {
            Want {
                total_series: N,
                by_metric_name: &[("testMetric", N)],
                by_label_name: &[("UniqueId", N), ("__name__", N), ("constant", N), ("day", N), ("some_unique_id", N)],
                by_focus_label_value: &[],
                by_label_value_pair: &[
                    ("__name__=testMetric", N),
                    ("constant=const", N),
                    ("UniqueId=0", DAYS),
                    ("UniqueId=1", DAYS),
                    ("UniqueId=3", DAYS),
                ],
                values_by_label_name: &[
                    ("day", DAYS),
                    ("some_unique_id", DAYS),
                    ("UniqueId", 3),
                    ("__name__", 1),
                    ("constant", 1),
                ],
            }
        } else {
            Want {
                total_series: 3,
                by_metric_name: &[("testMetric", 3)],
                by_label_name: &[("UniqueId", 3), ("__name__", 3), ("constant", 3), ("day", 3), ("some_unique_id", 3)],
                by_focus_label_value: &[],
                by_label_value_pair: &[
                    ("__name__=testMetric", 3),
                    ("constant=const", 3),
                    ("day=0", 3),
                    ("some_unique_id=0", 3),
                    ("UniqueId=1", 1),
                ],
                values_by_label_name: &[
                    ("UniqueId", 3),
                    ("__name__", 1),
                    ("constant", 1),
                    ("day", 1),
                    ("some_unique_id", 1),
                ],
            }
        };
        check(&db, Some(&[(b"UniqueId", b"0|1|3", false, true)]), "", &want);
    }
}
