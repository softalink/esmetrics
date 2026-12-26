// Generated from Go's tests by a script; the rows are unchanged.
use super::{S, SlowCase, sprintf};

pub fn cases(
    f: &mut SlowCase,
    config: &str,
    dedup_config: &str,
    same_series_config: &str,
    same_series_dedup_config: &str,
) {
    // The aggregator with aligned flushes starts at 00:01:00, so the flushes happen at 00:02:00, 00:03:00, 00:04:00, etc.

    // The first flush at 00:02:00 takes 1.5 intervals, so the flush at 00:03:00 must be skipped.
    // The output timestamps must stay on the flush interval grid,
    // and the samples of the skipped interval must be flushed at 00:04:00.
    f(
        config,
        true,
        90 * S,
        &["00:01:30", "00:02:30", "00:03:36", "00:04:30", "00:05:30"],
        "00:06:30",
        &[("00:02:00", 1.0), ("00:04:00", 2.0), ("00:05:00", 1.0), ("00:06:00", 1.0)],
        1,
    );

    // The first flush at 00:02:00 takes 2.5 intervals, so the flushes at 00:03:00 and 00:04:00 must be skipped.
    f(
        config,
        true,
        150 * S,
        &["00:01:30", "00:03:00", "00:04:00", "00:04:40", "00:05:30"],
        "00:06:30",
        &[("00:02:00", 1.0), ("00:05:00", 3.0), ("00:06:00", 1.0)],
        2,
    );

    // The first flush at 00:02:00 takes 100s with dedup_interval=30s,
    // so the flush at 00:03:00 and the dedup flushes at 00:02:30, 00:03:00 and 00:03:30 must be skipped.
    // The samples pushed meanwhile must be flushed at 00:04:00 instead of being dropped as stale.
    // The samples are pushed between dedup ticks, so the result doesn't depend on the order of simultaneous events.
    f(
        dedup_config,
        true,
        100 * S,
        &["00:01:40", "00:02:20", "00:03:36", "00:04:20", "00:05:20"],
        "00:06:20",
        &[("00:02:00", 1.0), ("00:04:00", 2.0), ("00:05:00", 1.0), ("00:06:00", 1.0)],
        4,
    );

    // The same series is pushed every 30s while the first flush at 00:02:00 takes 100s.
    // Without dedup_interval, all the samples of the skipped interval must be aggregated at 00:04:00.
    let same_series_push_times: &[&str] =
        &["00:01:40", "00:02:10", "00:02:40", "00:03:10", "00:03:36", "00:04:20", "00:05:20"];
    f(
        same_series_config,
        true,
        100 * S,
        same_series_push_times,
        "00:06:20",
        &[("00:02:00", 1.0), ("00:04:00", 4.0), ("00:05:00", 1.0), ("00:06:00", 1.0)],
        1,
    );

    // With dedup_interval, the samples of the skipped dedup intervals must be deduplicated together,
    // so only the last sample of the series must be aggregated at 00:04:00.
    f(
        &sprintf(same_series_dedup_config, "count_samples"),
        true,
        100 * S,
        same_series_push_times,
        "00:06:20",
        &[("00:02:00", 1.0), ("00:04:00", 1.0), ("00:05:00", 1.0), ("00:06:00", 1.0)],
        4,
    );
    f(
        &sprintf(same_series_dedup_config, "last"),
        true,
        100 * S,
        same_series_push_times,
        "00:06:20",
        &[("00:02:00", 1.0), ("00:04:00", 5.0), ("00:05:00", 6.0), ("00:06:00", 7.0)],
        4,
    );

    // The aggregator with non-aligned flushes starts at 00:00:10, so the flushes happen at 00:01:10, 00:02:10, 00:03:10, etc.
    // The cases are the same as above, shifted to the non-aligned flush times.

    f(
        config,
        false,
        90 * S,
        &["00:00:40", "00:01:40", "00:02:46", "00:03:40", "00:04:40"],
        "00:05:40",
        &[("00:01:10", 1.0), ("00:03:10", 2.0), ("00:04:10", 1.0), ("00:05:10", 1.0)],
        1,
    );

    f(
        config,
        false,
        150 * S,
        &["00:00:40", "00:02:10", "00:03:10", "00:03:50", "00:04:40"],
        "00:05:40",
        &[("00:01:10", 1.0), ("00:04:10", 3.0), ("00:05:10", 1.0)],
        2,
    );

    f(
        dedup_config,
        false,
        100 * S,
        &["00:00:50", "00:01:30", "00:02:46", "00:03:30", "00:04:30"],
        "00:05:30",
        &[("00:01:10", 1.0), ("00:03:10", 2.0), ("00:04:10", 1.0), ("00:05:10", 1.0)],
        4,
    );

    let same_series_push_times: &[&str] =
        &["00:00:50", "00:01:20", "00:01:50", "00:02:20", "00:02:46", "00:03:30", "00:04:30"];
    f(
        same_series_config,
        false,
        100 * S,
        same_series_push_times,
        "00:05:30",
        &[("00:01:10", 1.0), ("00:03:10", 4.0), ("00:04:10", 1.0), ("00:05:10", 1.0)],
        1,
    );

    f(
        &sprintf(same_series_dedup_config, "count_samples"),
        false,
        100 * S,
        same_series_push_times,
        "00:05:30",
        &[("00:01:10", 1.0), ("00:03:10", 1.0), ("00:04:10", 1.0), ("00:05:10", 1.0)],
        4,
    );
    f(
        &sprintf(same_series_dedup_config, "last"),
        false,
        100 * S,
        same_series_push_times,
        "00:05:30",
        &[("00:01:10", 1.0), ("00:03:10", 5.0), ("00:04:10", 6.0), ("00:05:10", 7.0)],
        4,
    );
}
