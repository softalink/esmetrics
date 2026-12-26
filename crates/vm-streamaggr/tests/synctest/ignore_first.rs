// Generated from Go's tests by a script; the rows are unchanged.
use super::IgnoreFirstCase;

pub fn cases(f: &mut IgnoreFirstCase) {
    // The aggregator starts at 00:01:00, so the flushes happen at 00:02:00, 00:03:00, 00:04:00, etc.
    let push_times: &[&str] = &["00:01:30", "00:02:30", "00:03:30", "00:04:30"];

    // The flushes at 00:02:00 and 00:03:00 must be dropped, while the next ones must be pushed.
    f(
        r#"
- interval: 1m
  ignore_first_intervals: 2
  without: [i]
  outputs: [count_samples]
"#,
        push_times,
        "00:04:40",
        &[("00:04:00", 1.0)],
    );

    // With flush_on_shutdown, the stop at 00:04:40 must flush the latest incomplete interval
    // once the ignored intervals have passed. Since flushes are aligned to the interval,
    // its timestamp is 00:05:00, the end of that interval.
    f(
        r#"
- interval: 1m
  ignore_first_intervals: 2
  flush_on_shutdown: true
  without: [i]
  outputs: [count_samples]
"#,
        push_times,
        "00:04:40",
        &[("00:04:00", 1.0), ("00:05:00", 1.0)],
    );

    // The flush on shutdown must be dropped while ignored intervals remain, even with flush_on_shutdown.
    f(
        r#"
- interval: 1m
  ignore_first_intervals: 5
  flush_on_shutdown: true
  without: [i]
  outputs: [count_samples]
"#,
        push_times,
        "00:04:40",
        &[],
    );

    // ignore_first_intervals counts the flushes at 00:02:00 and 00:03:00, not the dedup flushes every 30s.
    f(
        r#"
- interval: 1m
  dedup_interval: 30s
  ignore_first_intervals: 2
  without: [i]
  outputs: [count_samples]
"#,
        push_times,
        "00:04:40",
        &[("00:04:00", 1.0)],
    );
}
